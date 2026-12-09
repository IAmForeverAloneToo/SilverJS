//! The interpreter (docs/design.md section 1.2): register bytecode run
//! on the agent's own stack.
//!
//! - A call pushes a [`Frame`] and its registers onto the agent's
//!   register file and goes on in the same loop: script calling script
//!   never recurses in Rust. Depth is a count the engine chooses
//!   ([`MAX_FRAMES`], then a `RangeError`), not the thread's stack.
//! - Native code calling script (a getter, `valueOf`, a native's
//!   callback) runs a nested loop, bounded by a re-entry count
//!   ([`MAX_REENTRY`]).
//! - An exception unwinds frame by frame through each function's handler
//!   table, the environment restored from the register the handler
//!   names; termination unwinds past every handler.
//! - The step budget is charged at backward jumps and calls; every
//!   [`STEPS_PER_CHECK`] steps (or as many as the embedder set) its
//!   interrupt hook is asked, and its `true` terminates the run.
//!
//! Everything a frame holds is in the agent's roots: the registers, each
//! frame's closure, receiver, new target and environments, the
//! accumulator, the exception being thrown, the realm, and the installed
//! units' strings.

mod asyncfn;
mod class;
mod eval;
pub(crate) mod generator;
pub(crate) mod ic;
mod iter;
pub(crate) mod modules;
mod units;

use iter::SpreadCall;
pub(crate) mod messages;
pub(crate) mod ops;
pub(crate) mod realm;

use std::rc::Rc;

pub(crate) use messages::ErrorType;
pub(crate) use realm::Realm;
pub(crate) use units::{installed, live};

use crate::agent::Agent;
use crate::compiler::{CompiledUnit, Constant, FunctionKind, GlobalDecl, Op};
use crate::heap::{InternalCell, ObjectCell};
use crate::internal::Env;
use crate::object::{Callable, Descriptor, ObjectKind};
use crate::string::PropertyKey;
use crate::value::{RefKind, Value};

/// The most frames the register file holds: past it, a `RangeError`
/// ("Maximum call stack size exceeded"), as the reference browser
/// throws at about this depth.
pub(crate) const MAX_FRAMES: usize = 10_000;
/// The most registers the frames on the stack hold in all (8 MB of
/// values, eight times the reference browser's whole stack): past it a
/// call throws as a recursion too deep does, whatever the unit says its
/// functions need (J5.7b: a unit read from bytes may say anything the
/// validator lets through, which bounds each function by this too). It
/// bounds a collection's work as well, which marks from every register.
pub(crate) const MAX_STACK_SLOTS: usize = 1 << 20;
/// The registers a frame's start fills for one step charged.
pub(crate) const REGISTERS_PER_STEP: u32 = 64;
/// The most nested runs native code may start (a getter calling a
/// getter...), each of which uses the Rust stack.
pub(crate) const MAX_REENTRY: u32 = 256;
/// The steps between two calls of the interrupt hook.
pub(crate) const STEPS_PER_CHECK: u32 = 10_000;

/// How a run ended other than normally. A thrown value is in
/// `vm.exception`, rooted while it unwinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Abrupt {
    Throw,
    /// The interrupt hook stopped the run: no `catch` or `finally` runs.
    Terminate,
}

pub(crate) type Res<T> = Result<T, Abrupt>;

/// A compiled unit installed in the agent: its string constants made
/// strings of the heap, and the property keys they name, once.
pub(crate) struct Installed {
    /// Shared: a unit compiled once may be installed in many agents,
    /// on any thread ([`crate::Compiled`], J5.7a).
    pub code: std::sync::Arc<CompiledUnit>,
    pub strings: Vec<Vec<Value>>,
    pub keys: Vec<Vec<Option<PropertyKey>>>,
    /// Each function's `name`, made as its first closure is (J5.7c), the
    /// one string every closure of it holds: this agent's, as its strings
    /// are, never the shared code's.
    pub names: Vec<Value>,
    /// Each function's inline caches' feedback (J6b), made at the first
    /// write to one: this agent's, never the shared code's.
    pub feedback: Vec<Box<[ic::Ic]>>,
    /// Its polymorphic sites' entries (J6b2), each site's [`ic::Ic::Poly`]
    /// naming one.
    pub poly: Vec<[ic::Ic; ic::POLY]>,
    /// Where its source came from, for its stack frames.
    pub origin: Origin,
    /// The realm it was installed in, its functions' realm.
    pub realm: RealmIndex,
    /// The UTF-8 offsets its lines begin at, made when a frame of it is
    /// first shown.
    pub lines: std::cell::OnceCell<Vec<u32>>,
    /// Its slot's generation, in its id's high bits: bumped when the
    /// slot's unit is dropped, so an id kept past that is refused.
    pub generation: u32,
}

/// What a call needs of the function it pushes a frame of.
#[derive(Clone, Copy)]
struct Callee {
    kind: FunctionKind,
    strict: bool,
    param_count: u32,
    register_count: u32,
}

/// Where a unit's source came from (its stack frames' locations).
#[derive(Debug, Clone)]
pub(crate) enum Origin {
    /// A script, by its URL (empty: none, shown `<anonymous>`).
    Script(Rc<str>),
    /// Code from a string: `eval`'s (`function` false) or the `Function`
    /// constructor's, made where `caller` (a unit, a function and a pc)
    /// was, in a function named `caller_name`.
    Eval {
        caller: Option<(u32, u32, u32)>,
        caller_name: Rc<str>,
        function: bool,
    },
}

/// An interrupt hook: given the stack to read, whether to stop the run.
pub type Interrupt = Box<dyn for<'s> FnMut(&crate::embed::Stack<'s>) -> bool>;

/// A native's activation, kept beside the frames for the stack: it sits
/// above the first `below` frames.
#[derive(Debug, Clone, Copy)]
pub(crate) struct NativeFrame {
    pub below: u32,
    pub callee: Value,
    pub this: Value,
    pub construct: bool,
}

/// The index of a realm of the agent's.
pub(crate) type RealmIndex = u32;

/// A function's activation.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Frame {
    pub unit: u32,
    pub func: u32,
    /// The instruction under way while the frame waits on a call (where
    /// a handler is looked for).
    pub pc: u32,
    /// Where it goes on after that call returns.
    pub resume: u32,
    /// The register file's index of its first argument; its registers
    /// begin at `base`.
    pub args: u32,
    pub base: u32,
    pub closure: Value,
    pub this: Value,
    pub new_target: Value,
    /// The environment its code runs in now, and its function's own (a
    /// handler with no register names that).
    pub context: Value,
    pub fn_context: Value,
    /// Made by `new`: a non-object return value gives `this`.
    pub construct: bool,
    /// Pushed by Rust (a native's call): its return ends a nested run.
    pub entry: bool,
    /// Called as a getter or setter (its stack frame names no type).
    pub accessor: bool,
    /// The realm current when it was pushed, made current again when
    /// it is popped.
    pub caller_realm: RealmIndex,
    /// The generator whose frame this is (resumed), else undefined.
    pub generator: Value,
}

/// The interpreter's state, which the agent owns.
pub(crate) struct Vm {
    /// The installed units' slots, read only through [`Vm::unit`] and
    /// [`Vm::unit_mut`], which check an id's generation.
    pub unit_slots: Vec<Installed>,
    /// Units installed and not yet run (no frame or function refers to
    /// them), which a collection keeps.
    pub pinned_units: Vec<u32>,
    /// The slots of dropped units, reused by the next installs.
    pub free_units: Vec<u32>,
    /// A dropped unit's code, shared by every free slot.
    pub dead_code: std::sync::Arc<CompiledUnit>,
    /// Units installed since the last collection.
    pub installs: usize,
    /// The most units held at once ([`units::MAX_UNITS`]; lower in a
    /// test).
    pub unit_cap: usize,
    /// Modules that began to wait so far ([[AsyncEvaluation]]'s order).
    pub module_async_count: u64,
    pub stack: Vec<Value>,
    pub frames: Vec<Frame>,
    pub acc: Value,
    pub exception: Value,
    /// The agent's realms; the first is made on first use.
    pub realms: Vec<Realm>,
    /// The running execution context's realm.
    pub current: RealmIndex,
    pub steps: u32,
    /// The steps between two calls of the interrupt hook
    /// ([`STEPS_PER_CHECK`] unless the embedder asked otherwise).
    pub steps_per_check: u32,
    /// The embedder's interrupt hook, given the stack to read.
    pub interrupt: Option<Interrupt>,
    /// When a run is stopped whatever the hook says
    /// ([`Agent::set_deadline`]).
    pub deadline: Option<std::time::Instant>,
    /// The compiled regexps, each source and flags once (boxed: inline,
    /// its 72 bytes moved the fields after it, and an A/B had the
    /// closures bench about 12% slower).
    pub regexps: Box<crate::builtins::regexp::Cache>,
    /// The embedder's clock: the time value now (`Date.now`).
    pub clock: Option<Box<dyn FnMut() -> f64>>,
    /// The embedder's local time zone (UTC without one).
    pub time_zone: Option<Box<dyn crate::agent::TimeZone>>,
    pub reentry: u32,
    /// Values Rust holds across an allocation (a new object being
    /// filled), rooted while it does.
    pub temps: Vec<Value>,
    /// The well-known symbols, by [`crate::builtins::Wk`], shared by the
    /// agent's realms.
    pub well_known: Vec<Value>,
    /// `Symbol.for`'s registry, the agent's.
    pub registry: std::collections::HashMap<Vec<u16>, Value>,
    /// `Math.random`'s state.
    pub random: (u64, u64),
    /// The instruction the top frame is running, while it runs.
    pub pc: u32,
    /// The natives running, for the stack.
    pub natives: Vec<NativeFrame>,
    /// The next frame pushed is a getter's or setter's.
    pub accessor_call: bool,
    /// Whether the inline caches are on (J6b).
    pub ics: bool,
    /// Lookups the inline caches answered, and those they did not.
    pub ic_hits: u64,
    pub ic_misses: u64,
    /// The megamorphic tables (J6b2), reads' then writes', made at the
    /// first fill: one pointer here, the loop's state kept small.
    pub mega: Option<Box<[ic::MegaEntry]>>,
    /// The symbol errors keep their captured stacks under, which no
    /// script holds and own-key listings leave out.
    pub stack_symbol: Value,
    /// The arrays `join` is joining, for its cycle check.
    pub joining: Vec<Value>,
    /// What `WeakRef`s keep alive until the job ends (section 9.10's
    /// [[KeptAlive]]).
    pub kept_alive: Vec<Value>,
    /// The embedder's natives.
    pub(crate) hosts: Vec<crate::embed::Host>,
    /// The agent's jobs, run when the embedder asks and after each
    /// script.
    pub(crate) jobs: crate::builtins::promise::Jobs,
    /// `Atomics.waitAsync`'s waiters, first come first.
    pub(crate) waiters: Vec<crate::builtins::atomics::Waiter>,
    /// The modules' host side: every module record by its unit, the
    /// dynamic imports waiting on the embedder, its hooks (boxed, last:
    /// a field before the hot ones moves them).
    pub(crate) module_host: Box<modules::ModuleHost>,
}

impl Default for Vm {
    fn default() -> Vm {
        Vm {
            unit_slots: Vec::new(),
            pinned_units: Vec::new(),
            free_units: Vec::new(),
            dead_code: std::sync::Arc::new(CompiledUnit {
                functions: Vec::new(),
                scopes: Vec::new(),
                globals: Vec::new(),
                source: Box::default(),
                eval: false,
                stand_ins: None,
                module: None,
                native_text: false,
            }),
            installs: 0,
            unit_cap: units::MAX_UNITS,
            module_async_count: 0,
            stack: Vec::new(),
            frames: Vec::new(),
            acc: Value::UNDEFINED,
            exception: Value::UNDEFINED,
            realms: Vec::new(),
            current: 0,
            steps: STEPS_PER_CHECK,
            steps_per_check: STEPS_PER_CHECK,
            interrupt: None,
            deadline: None,
            regexps: Default::default(),
            clock: None,
            time_zone: None,
            reentry: 0,
            temps: Vec::new(),
            well_known: Vec::new(),
            registry: std::collections::HashMap::new(),
            random: (0, 0),
            pc: 0,
            natives: Vec::new(),
            accessor_call: false,
            ics: true,
            ic_hits: 0,
            ic_misses: 0,
            mega: None,
            stack_symbol: Value::UNDEFINED,
            joining: Vec::new(),
            kept_alive: Vec::new(),
            hosts: Vec::new(),
            jobs: crate::builtins::promise::Jobs::new(),
            waiters: Vec::new(),
            module_host: Box::default(),
        }
    }
}

impl Vm {
    /// Asks the interrupt hook, if one is set, the stack given it to
    /// read: whether to stop the run.
    pub(crate) fn ask_interrupt(&mut self) -> bool {
        // Past the deadline the run stops, and the hook is not asked: a
        // budget the hook counts in calls stays exact.
        if self.past_deadline() {
            return true;
        }
        let Some(hook) = self.interrupt.as_mut() else {
            return false;
        };
        hook(&crate::embed::Stack {
            frames: &self.frames,
            natives: &self.natives,
            units: &self.unit_slots,
        })
    }

    /// Whether the deadline has passed.
    pub(crate) fn past_deadline(&self) -> bool {
        self.deadline
            .is_some_and(|at| std::time::Instant::now() >= at)
    }

    /// Every value the interpreter holds that refers to the heap (the
    /// stack's others, most of a large frame's registers, are passed over
    /// here rather than copied for the collector to pass over).
    pub(crate) fn roots(&self) -> Vec<Value> {
        let mut out = Vec::with_capacity(self.frames.len() * 6 + 64);
        out.extend(
            self.stack
                .iter()
                .copied()
                .filter(|v| v.as_reference().is_some()),
        );
        for job in &self.jobs {
            out.extend(job.values());
        }
        for w in &self.waiters {
            out.extend([w.buffer, w.promise]);
        }
        for f in &self.frames {
            out.extend([
                f.closure,
                f.this,
                f.new_target,
                f.context,
                f.fn_context,
                f.generator,
            ]);
        }
        out.extend([self.acc, self.exception]);
        out.extend_from_slice(&self.temps);
        out.extend_from_slice(&self.well_known);
        out.extend(self.registry.values());
        out.extend_from_slice(&self.joining);
        out.extend_from_slice(&self.kept_alive);
        self.module_host.trace(&mut out);
        out.push(self.stack_symbol);
        for n in &self.natives {
            out.extend([n.callee, n.this]);
        }
        for realm in &self.realms {
            realm.trace(&mut out);
        }
        for u in &self.unit_slots {
            for s in &u.strings {
                out.extend_from_slice(s);
            }
            out.extend_from_slice(&u.names);
        }
        out
    }
}

/// How a script ended, for the embedder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Completion {
    Normal(Value),
    Threw(Value),
    Terminated,
}

/// The operands of the instruction under way, read in order.
struct Reader<'c> {
    code: &'c [u8],
    pc: usize,
    scale: usize,
}

impl Reader<'_> {
    #[inline]
    fn byte(&self, at: usize) -> u32 {
        u32::from(self.code.get(at).copied().unwrap_or(0))
    }

    #[inline]
    fn u(&mut self) -> usize {
        let at = self.pc;
        let v = match self.scale {
            1 => self.byte(at),
            2 => self.byte(at) | self.byte(at + 1) << 8,
            _ => {
                self.byte(at)
                    | self.byte(at + 1) << 8
                    | self.byte(at + 2) << 16
                    | self.byte(at + 3) << 24
            }
        };
        self.pc += self.scale;
        v as usize
    }

    #[inline]
    fn i(&mut self) -> i32 {
        let at = self.pc;
        let v = match self.scale {
            1 => i32::from(self.byte(at) as u8 as i8),
            2 => i32::from((self.byte(at) | self.byte(at + 1) << 8) as u16 as i16),
            _ => {
                (self.byte(at)
                    | self.byte(at + 1) << 8
                    | self.byte(at + 2) << 16
                    | self.byte(at + 3) << 24) as i32
            }
        };
        self.pc += self.scale;
        v
    }

    #[inline]
    fn j(&mut self) -> i32 {
        let at = self.pc;
        let v = (self.byte(at)
            | self.byte(at + 1) << 8
            | self.byte(at + 2) << 16
            | self.byte(at + 3) << 24) as i32;
        self.pc += 4;
        v
    }
}

fn target(start: usize, offset: i32) -> usize {
    usize::try_from(start as i64 + i64::from(offset)).unwrap_or(usize::MAX)
}

impl Agent {
    /// Sets the hook asked every [`STEPS_PER_CHECK`] steps of a run (or
    /// as [`Agent::set_interrupt_every`] says): its `true` terminates the
    /// run (no `catch` or `finally` runs).
    pub fn set_interrupt(&mut self, hook: Option<Box<dyn FnMut() -> bool>>) {
        self.vm.interrupt = hook.map(|mut h| -> Interrupt { Box::new(move |_| h()) });
    }

    /// Asks the interrupt hook every `steps` steps (at least one) from
    /// now on, instead of every [`STEPS_PER_CHECK`]: where a step may cost
    /// much (the fuzz targets' builds, which verify the heap at every
    /// collection), a hook that stops a run by the clock acts sooner. A
    /// budget of steps stays exact at any interval: the hook is asked
    /// after each `steps` steps, counted as before.
    pub fn set_interrupt_every(&mut self, steps: u32) {
        let steps = steps.max(1);
        self.vm.steps_per_check = steps;
        self.vm.steps = steps;
    }

    /// Stops every run from `at` on, whatever the interrupt hook says,
    /// until it is set again (`None`: no deadline). It is checked where the
    /// hook is asked, before the hook, which a run stopped by it does not
    /// ask (a budget the hook counts stays exact), and after every
    /// collection, where a run's time may go between two of the hook's
    /// calls (a collection at every few allocations, as under stress, of
    /// a heap verified at each, took 13 s a 1,000 steps): a collection past
    /// it stops the run at the next step. A run it stops ends as one the
    /// hook stops does, terminated. Where the clock is not to be had
    /// (`std::time::Instant` on `wasm32-unknown-unknown`), set none.
    pub fn set_deadline(&mut self, at: Option<std::time::Instant>) {
        self.vm.deadline = at;
    }

    /// Sets the interrupt hook as [`Agent::set_interrupt`] does, the hook
    /// given the stack as it stands to read (a sampler's: whose script
    /// runs).
    pub fn set_interrupt_reading_stack(&mut self, hook: Option<Interrupt>) {
        self.vm.interrupt = hook;
    }

    /// Sets the clock `Date` reads the time from: the time value now
    /// (milliseconds since 1970 began, UTC). Without one, the system's.
    pub fn set_clock(&mut self, clock: Option<Box<dyn FnMut() -> f64>>) {
        self.vm.clock = clock;
    }

    /// Sets the local time zone `Date` works in. Without one, UTC.
    pub fn set_time_zone(&mut self, zone: Option<Box<dyn crate::agent::TimeZone>>) {
        self.vm.time_zone = zone;
    }

    pub(crate) fn realm(&self) -> &Realm {
        // Made before any code runs (`ensure_realm`).
        match self.vm.realms.get(self.vm.current as usize) {
            Some(r) => r,
            None => unreachable_realm(),
        }
    }

    pub(crate) fn realm_mut(&mut self) -> Option<&mut Realm> {
        self.vm.realms.get_mut(self.vm.current as usize)
    }

    /// Makes `r` the current realm; gives back the one that was.
    pub(crate) fn enter_realm(&mut self, r: RealmIndex) -> RealmIndex {
        std::mem::replace(&mut self.vm.current, r)
    }

    /// A value of the current realm's, read out of line: the
    /// interpreter's loop reads the realm in a few arms only, and inlined
    /// there its address was worked out at every instruction (J4.9).
    #[inline(never)]
    pub(crate) fn realm_value(&self, f: impl Fn(&Realm) -> Value) -> Value {
        f(self.realm())
    }

    /// GetFunctionRealm (section 7.3.24): the realm a function was made
    /// in (a bound function's or a proxy's target's); anything else, the
    /// current. A revoked proxy's is a TypeError (step 4.a).
    pub(crate) fn function_realm(&mut self, f: Value) -> Res<RealmIndex> {
        let mut at = f;
        // A chain of bound functions, each made over a function already.
        loop {
            match self.callable(at) {
                Some(Callable::Code { unit, .. }) => {
                    return Ok(self.vm.unit(unit).map_or(self.vm.current, |u| u.realm));
                }
                Some(Callable::Native { realm, .. }) => return Ok(realm),
                Some(Callable::Proxy) => {
                    let target = at
                        .as_object()
                        .and_then(|o| self.heap.objects.get(o))
                        .and_then(|c| c.internal().first().copied())
                        .unwrap_or(Value::NULL);
                    if target.is_null() {
                        return Err(self.throw_error(
                            ErrorType::TypeError,
                            "Cannot perform 'GetFunctionRealm' on a proxy that has been revoked",
                        ));
                    }
                    at = target;
                }
                Some(Callable::Bound) => {
                    at = at
                        .as_object()
                        .and_then(|o| self.heap.objects.get(o))
                        .and_then(|c| c.internal().first().copied())
                        .unwrap_or(Value::UNDEFINED);
                }
                None => return Ok(self.vm.current),
            }
        }
    }

    /// The installed unit `u`'s code.
    fn unit_code(&self, u: u32) -> Option<std::sync::Arc<CompiledUnit>> {
        self.vm.unit(u).map(|i| std::sync::Arc::clone(&i.code))
    }

    /// Installs a compiled unit: its strings made, its names interned.
    /// It is pinned until the caller pushes its frame or gives up
    /// ([`Agent::unpin_unit`]): until then nothing else refers to it.
    pub(crate) fn install(
        &mut self,
        unit: impl Into<std::sync::Arc<CompiledUnit>>,
        origin: Origin,
    ) -> Res<u32> {
        // Units are not on the heap: enough of them ask for a collection,
        // which drops those nothing refers to.
        // So does a full table, before it is given up on.
        if self.vm.installs >= units::INSTALLS_PER_COLLECTION
            || (self.vm.free_units.is_empty() && self.vm.unit_slots.len() >= self.vm.unit_cap)
        {
            self.collect();
        }
        self.vm.installs += 1;
        let code: std::sync::Arc<CompiledUnit> = unit.into();
        let index = self.unit_slot(Installed {
            code: std::sync::Arc::clone(&code),
            strings: Vec::new(),
            keys: Vec::new(),
            names: Vec::new(),
            feedback: Vec::new(),
            poly: Vec::new(),
            origin,
            lines: std::cell::OnceCell::new(),
            realm: self.vm.current,
            generation: 0,
        })?;
        self.pin_unit(index);
        let filled = self.fill_unit(index, &code);
        if filled.is_err() {
            self.unpin_unit(index);
        }
        filled.map(|()| index)
    }

    /// Unit `index` given a list of strings and of names for each of
    /// its functions, its top level's made now, every other function's
    /// as its first frame is pushed ([`Agent::fill_function`], J5.7c):
    /// most of a large unit's functions are never called in a realm.
    /// Only the making is put off: the unit was checked whole when it was
    /// compiled or read from bytes.
    fn fill_unit(&mut self, index: u32, code: &CompiledUnit) -> Res<()> {
        if let Some(u) = self.vm.unit_mut(index) {
            u.strings = vec![Vec::new(); code.functions.len()];
            u.keys = vec![Vec::new(); code.functions.len()];
            u.names = vec![Value::UNDEFINED; code.functions.len()];
            u.feedback = vec![Box::default(); code.functions.len()];
        }
        self.fill_function(index, 0, &[])
    }

    /// Function `func` of unit `index`: its strings made and names
    /// interned, if they are not yet, rooted as they are made (an
    /// allocation may collect), as are `held`, the values the caller
    /// holds meanwhile. A fill an error stopped goes on from where it
    /// stopped. Filled when its lists are as long as its constants.
    pub(crate) fn fill_function(&mut self, index: u32, func: u32, held: &[Value]) -> Res<()> {
        let Some(code) = self.unit_code(index) else {
            return Ok(());
        };
        let Some(f) = code.functions.get(func as usize) else {
            return Ok(());
        };
        let done = self
            .vm
            .unit(index)
            .and_then(|u| u.strings.get(func as usize))
            .map_or(0, Vec::len);
        if done >= f.constants.len() {
            return Ok(());
        }
        let base = self.vm.temps.len();
        self.vm.temps.extend_from_slice(held);
        let mut made = Ok(());
        for c in f.constants.iter().skip(done) {
            let (s, key) = match c {
                Constant::String(units) => match self.new_string_units(units) {
                    Ok(s) => (s, Some(self.heap.atoms.key(units))),
                    Err(e) => {
                        made = Err(e);
                        break;
                    }
                },
                _ => (Value::UNDEFINED, None),
            };
            if let Some(u) = self.vm.unit_mut(index)
                && let (Some(strings), Some(keys)) = (
                    u.strings.get_mut(func as usize),
                    u.keys.get_mut(func as usize),
                )
            {
                strings.push(s);
                keys.push(key);
            }
        }
        self.vm.temps.truncate(base);
        made
    }

    /// Runs a compiled script in the agent's realm: its global
    /// declarations, then its code.
    pub(crate) fn run_compiled(
        &mut self,
        unit: impl Into<std::sync::Arc<CompiledUnit>>,
        origin: Origin,
    ) -> Completion {
        let result = self.ensure_realm().and_then(|()| {
            let index = self.install(unit, origin)?;
            let pushed = self
                .global_declarations(index)
                .and_then(|()| self.push_script_frame(index));
            self.unpin_unit(index);
            pushed?;
            self.run_frames()
        });
        match result {
            Ok(v) => Completion::Normal(v),
            Err(Abrupt::Throw) => Completion::Threw(self.vm.exception),
            Err(Abrupt::Terminate) => Completion::Terminated,
        }
    }

    fn push_script_frame(&mut self, unit: u32) -> Res<()> {
        self.fill_function(unit, 0, &[])?;
        let code = self.unit_code(unit).ok_or(Abrupt::Throw)?;
        let regs = code.functions.first().map_or(0, |f| f.register_count);
        let global = self.realm().global;
        let args = u32::try_from(self.vm.stack.len()).unwrap_or(u32::MAX);
        self.grow_stack(regs)?;
        self.vm.frames.push(Frame {
            unit,
            func: 0,
            pc: 0,
            resume: 0,
            args,
            base: args,
            closure: Value::UNDEFINED,
            this: global,
            new_target: Value::UNDEFINED,
            context: Value::UNDEFINED,
            fn_context: Value::UNDEFINED,
            construct: false,
            entry: true,
            accessor: false,
            caller_realm: self.vm.current,
            generator: Value::UNDEFINED,
        });
        Ok(())
    }

    /// ECMA-262 GlobalDeclarationInstantiation (section 16.1.7): the
    /// script's lexical names checked against what is there, then its
    /// functions made and its `var`s and lexical bindings created.
    fn global_declarations(&mut self, unit: u32) -> Res<()> {
        let code = self.unit_code(unit).ok_or(Abrupt::Throw)?;
        let global = self.realm().global;
        let g = global.as_object().unwrap_or(0);
        for decl in &code.globals {
            if let GlobalDecl::Let(name) | GlobalDecl::Const(name) = decl {
                let key = self.heap.atoms.key(name);
                let clash = self.realm().lexical.contains_key(&key)
                    || self
                        .heap
                        .get_own_property(g, key)
                        .is_some_and(|p| !ops::configurable(&p));
                if clash {
                    let text = String::from_utf16_lossy(name);
                    return Err(
                        self.throw_error(ErrorType::SyntaxError, messages::already_declared(&text))
                    );
                }
            }
            if let GlobalDecl::Var(name) | GlobalDecl::Function(name, _) = decl {
                let key = self.heap.atoms.key(name);
                if self.realm().lexical.contains_key(&key) {
                    let text = String::from_utf16_lossy(name);
                    return Err(
                        self.throw_error(ErrorType::SyntaxError, messages::already_declared(&text))
                    );
                }
            }
        }
        for decl in &code.globals {
            match decl {
                GlobalDecl::Var(name) => {
                    let key = self.heap.atoms.key(name);
                    if self.heap.get_own_property(g, key).is_none() {
                        self.heap.define_own_property(
                            g,
                            key,
                            Descriptor {
                                value: Some(Value::UNDEFINED),
                                writable: Some(true),
                                enumerable: Some(true),
                                configurable: Some(false),
                                ..Descriptor::default()
                            },
                        );
                    }
                }
                GlobalDecl::Function(name, func) => {
                    let key = self.heap.atoms.key(name);
                    let f = self.make_closure(unit, *func, Value::UNDEFINED)?;
                    let existing = self.heap.get_own_property(g, key);
                    let desc = if existing.is_none_or(|p| ops::configurable(&p)) {
                        Descriptor {
                            value: Some(f),
                            writable: Some(true),
                            enumerable: Some(true),
                            configurable: Some(false),
                            ..Descriptor::default()
                        }
                    } else {
                        Descriptor {
                            value: Some(f),
                            ..Descriptor::default()
                        }
                    };
                    self.heap.define_own_property(g, key, desc);
                }
                GlobalDecl::Let(name) | GlobalDecl::Const(name) => {
                    let key = self.heap.atoms.key(name);
                    let constant = matches!(decl, GlobalDecl::Const(_));
                    if let Some(realm) = self.realm_mut() {
                        realm.lexical.insert(
                            key,
                            realm::Lexical {
                                value: Value::UNINITIALIZED,
                                constant,
                            },
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// Calls `callee` with `this` and `args` from Rust (a native, an
    /// accessor, a conversion): a nested run, bounded by the re-entry
    /// count.
    pub(crate) fn call_value(&mut self, callee: Value, this: Value, args: &[Value]) -> Res<Value> {
        if self.callable(callee).is_none() {
            let text = self.display(callee);
            return Err(self.throw_error(ErrorType::TypeError, messages::not_a_function(&text)));
        }
        self.call_from_rust(callee, this, args, None)
    }

    /// Construct (section 7.3.15) from Rust: `new callee(...args)` with
    /// `new_target`.
    pub(crate) fn construct_value(
        &mut self,
        callee: Value,
        args: &[Value],
        new_target: Value,
    ) -> Res<Value> {
        if !self.is_constructor_value(callee) {
            let text = self.display(callee);
            return Err(self.throw_error(ErrorType::TypeError, messages::not_a_constructor(&text)));
        }
        self.call_from_rust(callee, Value::UNDEFINED, args, Some(new_target))
    }

    fn call_from_rust(
        &mut self,
        callee: Value,
        this: Value,
        args: &[Value],
        new_target: Option<Value>,
    ) -> Res<Value> {
        if self.reentry_refused() {
            return Err(self.throw_error(ErrorType::RangeError, messages::STACK_OVERFLOW));
        }
        // The calling frame, if it is the one running (not waiting on a
        // native), stopped where it is.
        let pc = self.vm.pc;
        let frames = u32::try_from(self.vm.frames.len()).unwrap_or(u32::MAX);
        if self.vm.natives.last().is_none_or(|n| n.below < frames)
            && let Some(top) = self.vm.frames.last_mut()
        {
            top.pc = pc;
        }
        // The arguments on the register file, where the callee reads
        // them and the collector sees them.
        let start = self.vm.stack.len();
        self.vm.stack.extend_from_slice(args);
        self.vm.reentry += 1;
        let result = match self.begin_call(callee, this, start, args.len(), new_target, true) {
            Ok(Some(v)) => Ok(v),
            Ok(None) => self.run_frames(),
            Err(e) => Err(e),
        };
        self.vm.reentry -= 1;
        self.vm.stack.truncate(start);
        self.vm.pc = pc;
        self.vm.accessor_call = false;
        result
    }

    /// Starts a call (or, with `new_target`, a construction) of the
    /// function `callee`, its arguments the `argc` values from `args` on
    /// the register file: a native runs to its value (`Some`); script
    /// gets a frame, run by the caller's loop (`None`). A bound function
    /// is unwrapped to its target first.
    pub(crate) fn begin_call(
        &mut self,
        callee: Value,
        this: Value,
        args: usize,
        argc: usize,
        new_target: Option<Value>,
        entry: bool,
    ) -> Res<Option<Value>> {
        let (mut callee, mut this, mut new_target) = (callee, this, new_target);
        let (mut args, mut argc) = (args, argc);
        while let Some(Callable::Bound) = self.callable(callee) {
            let internal = callee
                .as_object()
                .and_then(|o| self.heap.objects.get(o))
                .map(|c| c.internal().to_vec())
                .unwrap_or_default();
            let target = internal.first().copied().unwrap_or(Value::UNDEFINED);
            // The bound arguments, then the call's, above everything.
            let copy = self.vm.stack.len();
            self.vm.stack.extend(internal.iter().skip(2).copied());
            for i in 0..argc {
                let v = self
                    .vm
                    .stack
                    .get(args + i)
                    .copied()
                    .unwrap_or(Value::UNDEFINED);
                self.vm.stack.push(v);
            }
            argc = self.vm.stack.len() - copy;
            args = copy;
            if let Some(nt) = new_target {
                new_target = Some(if nt == callee { target } else { nt });
            } else {
                this = internal.get(1).copied().unwrap_or(Value::UNDEFINED);
            }
            callee = target;
        }
        match self.callable(callee) {
            Some(Callable::Code { unit, func, env }) => {
                let (this, nt, construct) = match new_target {
                    Some(nt) => (self.construct_this_for(unit, func, nt)?, nt, true),
                    None => (this, Value::UNDEFINED, false),
                };
                // A copy of the arguments above everything: the callee's
                // own registers.
                let copy = self.vm.stack.len();
                for i in 0..argc {
                    let v = self
                        .vm
                        .stack
                        .get(args + i)
                        .copied()
                        .unwrap_or(Value::UNDEFINED);
                    self.vm.stack.push(v);
                }
                if let Err(e) = self.push_frame(
                    callee, unit, func, env, this, copy, argc, nt, construct, entry,
                ) {
                    self.vm.stack.truncate(copy);
                    return Err(e);
                }
                Ok(None)
            }
            Some(Callable::Native { id, realm }) => {
                if let Some(how) = crate::builtins::generator_resume(id) {
                    let sent = if argc > 0 {
                        self.vm.stack.get(args).copied().unwrap_or(Value::UNDEFINED)
                    } else {
                        Value::UNDEFINED
                    };
                    // Its errors are its realm's; the frame it pushes
                    // returns to the caller's.
                    let outer = self.enter_realm(realm);
                    let resumed = self.resume_generator(this, how, sent, entry, callee);
                    match resumed {
                        Ok(None) => {
                            if let Some(top) = self.vm.frames.last_mut() {
                                top.caller_realm = outer;
                            }
                        }
                        _ => self.vm.current = outer,
                    }
                    return resumed;
                }
                self.tick()?;
                self.vm.accessor_call = false;
                let call = crate::builtins::Call {
                    this,
                    args,
                    argc,
                    new_target: new_target.unwrap_or(Value::UNDEFINED),
                    callee,
                };
                self.vm.natives.push(NativeFrame {
                    below: u32::try_from(self.vm.frames.len()).unwrap_or(u32::MAX),
                    callee,
                    this,
                    construct: new_target.is_some(),
                });
                let caller = self.enter_realm(realm);
                let r = crate::builtins::call_native(self, id, call);
                self.vm.current = caller;
                self.vm.natives.pop();
                r.map(Some)
            }
            Some(Callable::Proxy) => {
                let argv: Vec<Value> = (0..argc)
                    .map(|i| {
                        self.vm
                            .stack
                            .get(args + i)
                            .copied()
                            .unwrap_or(Value::UNDEFINED)
                    })
                    .collect();
                self.proxy_invoke(callee, this, &argv, new_target).map(Some)
            }
            Some(Callable::Bound) | None => {
                let text = self.display(callee);
                Err(self.throw_error(ErrorType::TypeError, messages::not_a_function(&text)))
            }
        }
    }

    /// A callable proxy's `[[Call]]`, or `[[Construct]]` with
    /// `new_target`.
    fn proxy_invoke(
        &mut self,
        callee: Value,
        this: Value,
        args: &[Value],
        new_target: Option<Value>,
    ) -> Res<Value> {
        let o = callee.as_object().unwrap_or(0);
        match new_target {
            Some(nt) => self.proxy_construct(o, args, nt),
            None => self.proxy_call(o, this, args),
        }
    }

    /// [`Agent::begin_call`] with arguments the call takes: those from
    /// `args` to the top of the register file, which a script callee
    /// keeps as its own (its return drops them) and a native's call drops
    /// after (a spread call's, made for it).
    pub(crate) fn begin_call_owned(
        &mut self,
        callee: Value,
        this: Value,
        args: usize,
        new_target: Option<Value>,
    ) -> Res<Option<Value>> {
        let (mut callee, mut this, mut new_target) = (callee, this, new_target);
        // A bound function: its target, its arguments put before the
        // call's, in place.
        while let Some(Callable::Bound) = self.callable(callee) {
            let internal = callee
                .as_object()
                .and_then(|o| self.heap.objects.get(o))
                .map(|c| c.internal().to_vec())
                .unwrap_or_default();
            let target = internal.first().copied().unwrap_or(Value::UNDEFINED);
            let tail: Vec<Value> = self.vm.stack.split_off(args.min(self.vm.stack.len()));
            self.vm.stack.extend(internal.iter().skip(2).copied());
            self.vm.stack.extend(tail);
            if let Some(nt) = new_target {
                new_target = Some(if nt == callee { target } else { nt });
            } else {
                this = internal.get(1).copied().unwrap_or(Value::UNDEFINED);
            }
            callee = target;
        }
        let argc = self.vm.stack.len().saturating_sub(args);
        match self.callable(callee) {
            Some(Callable::Code { unit, func, env }) => {
                let (this, nt, construct) = match new_target {
                    Some(nt) => match self.construct_this_for(unit, func, nt) {
                        Ok(t) => (t, nt, true),
                        Err(e) => {
                            self.vm.stack.truncate(args);
                            return Err(e);
                        }
                    },
                    None => (this, Value::UNDEFINED, false),
                };
                if let Err(e) = self.push_frame(
                    callee, unit, func, env, this, args, argc, nt, construct, false,
                ) {
                    self.vm.stack.truncate(args);
                    return Err(e);
                }
                Ok(None)
            }
            Some(Callable::Native { .. }) => {
                let r = self.begin_call(callee, this, args, argc, new_target, false);
                // (A generator's frame pushed above them keeps them, to be
                // dropped with the caller's registers.)
                if !matches!(r, Ok(None)) {
                    self.vm.stack.truncate(args);
                }
                r
            }
            Some(Callable::Proxy) => {
                let argv: Vec<Value> = self.vm.stack.get(args..).unwrap_or(&[]).to_vec();
                self.vm.stack.truncate(args);
                self.proxy_invoke(callee, this, &argv, new_target).map(Some)
            }
            Some(Callable::Bound) | None => {
                self.vm.stack.truncate(args);
                let text = self.display(callee);
                Err(self.throw_error(ErrorType::TypeError, messages::not_a_function(&text)))
            }
        }
    }

    /// What calling `v` runs, if it is a function.
    pub(crate) fn callable(&self, v: Value) -> Option<Callable> {
        self.heap.objects.get(v.as_object()?)?.callable()
    }

    /// Pushes a frame for function `func` of unit `unit`, its arguments
    /// the `argc` values from `args` on the register file.
    #[allow(clippy::too_many_arguments)]
    fn push_frame(
        &mut self,
        closure: Value,
        unit: u32,
        func: u32,
        env: Value,
        this: Value,
        args: usize,
        argc: usize,
        new_target: Value,
        construct: bool,
        entry: bool,
    ) -> Res<()> {
        if self.vm.frames.len() >= MAX_FRAMES {
            return Err(self.throw_error(ErrorType::RangeError, messages::STACK_OVERFLOW));
        }
        // What the call needs of its function, copied out: no count of
        // the shared code is taken on a call (J5.7a).
        let Some((f, realm, filled)) = self.vm.unit(unit).and_then(|u| {
            let f = u.code.functions.get(func as usize)?;
            let filled = u
                .strings
                .get(func as usize)
                .is_some_and(|s| s.len() >= f.constants.len());
            Some((
                Callee {
                    kind: f.kind,
                    strict: f.strict,
                    param_count: f.param_count,
                    register_count: f.register_count,
                },
                u.realm,
                filled,
            ))
        }) else {
            return Err(Abrupt::Throw);
        };
        // Its strings and names, at its first frame (J5.7c).
        if !filled {
            self.fill_function(unit, func, &[closure, env, this, new_target])?;
        }
        if !construct
            && matches!(
                f.kind,
                FunctionKind::ClassConstructor | FunctionKind::DerivedConstructor
            )
        {
            return Err(self.class_call_error(closure));
        }
        let base = self.vm.stack.len();
        self.grow_stack(f.register_count)?;
        let caller_realm = self.enter_realm(realm);
        let params = (f.param_count as usize).min(argc);
        for i in 0..params {
            let v = self
                .vm
                .stack
                .get(args + i)
                .copied()
                .unwrap_or(Value::UNDEFINED);
            if let Some(slot) = self.vm.stack.get_mut(base + i) {
                *slot = v;
            }
        }
        // OrdinaryCallBindThis (section 10.2.1.2): sloppy code gets the
        // global object for nothing, a wrapper for a primitive.
        let this = match f.kind {
            FunctionKind::Arrow => Value::UNDEFINED,
            _ if !f.strict && this.is_nullish() => self.realm().global,
            _ if !f.strict && this.as_object().is_none() => match self.wrap(this, None) {
                Ok(w) => w,
                Err(e) => {
                    self.vm.stack.truncate(base);
                    self.vm.current = caller_realm;
                    return Err(e);
                }
            },
            _ => this,
        };
        let args = u32::try_from(args).unwrap_or(u32::MAX);
        self.vm.frames.push(Frame {
            unit,
            func,
            pc: 0,
            resume: 0,
            args,
            base: u32::try_from(base).unwrap_or(u32::MAX),
            closure,
            this,
            new_target,
            context: env,
            fn_context: env,
            construct,
            entry,
            accessor: std::mem::take(&mut self.vm.accessor_call),
            caller_realm,
            generator: Value::UNDEFINED,
        });
        self.tick()
    }

    /// The stack grown by a frame's `regs` registers, undefined; a
    /// `RangeError` instead if the frames would hold more than
    /// [`MAX_STACK_SLOTS`].
    pub(crate) fn grow_stack(&mut self, regs: u32) -> Res<()> {
        let need = self.vm.stack.len().saturating_add(regs as usize);
        if need > MAX_STACK_SLOTS {
            return Err(self.throw_error(ErrorType::RangeError, messages::STACK_OVERFLOW));
        }
        // A frame's registers are filled as it starts: a step's work for
        // every 64 of them, so that a frame of a unit read from bytes,
        // as large as the validator lets it be, called again and again,
        // asks the interrupt hook as a loop of steps would (J5.7b). A
        // function the compiler writes rarely has as many.
        self.charge(regs / REGISTERS_PER_STEP)?;
        self.vm.stack.resize(need, Value::UNDEFINED);
        Ok(())
    }

    /// Charges a step; asks the interrupt hook every so many.
    #[inline]
    pub(crate) fn tick(&mut self) -> Res<()> {
        self.vm.steps -= 1;
        if self.vm.steps == 0 {
            return self.interrupt_check();
        }
        Ok(())
    }

    /// Charges `n` steps at once: the interrupt hook asked if they reach
    /// the next check (once, however far past it they go).
    #[inline]
    pub(crate) fn charge(&mut self, n: u32) -> Res<()> {
        if n < self.vm.steps {
            self.vm.steps -= n;
            return Ok(());
        }
        self.interrupt_check()
    }

    /// The interrupt hook asked, the steps counted afresh.
    #[cold]
    #[inline(never)]
    fn interrupt_check(&mut self) -> Res<()> {
        self.vm.steps = self.vm.steps_per_check;
        if self.vm.ask_interrupt() {
            return Err(Abrupt::Terminate);
        }
        Ok(())
    }

    /// Unwinds from the top frame, which threw at its `pc`: to the first
    /// handler found, or, past the run's entry frame, back to Rust. A
    /// throw out of an async function rejects its promise instead, which
    /// its caller gets (`Some`: the run's value, its entry frame gone).
    fn unwind(&mut self, abrupt: Abrupt) -> Res<Option<Value>> {
        // Where an exception is first thrown, as the reference browser
        // reports an uncaught one (J5.2h): the frame it starts from; the
        // same exception unwinding on through a native's caller keeps it.
        if abrupt == Abrupt::Throw
            && self.thrown.0 != self.vm.exception
            && let Some(f) = self.vm.frames.last()
        {
            self.thrown = (self.vm.exception, f.unit, f.func, f.pc);
        }
        loop {
            let Some(frame) = self.vm.frames.last().copied() else {
                return Err(abrupt);
            };
            if abrupt == Abrupt::Throw
                && let Some(code) = self.unit_code(frame.unit)
                && let Some(f) = code.functions.get(frame.func as usize)
                && let Some(h) = f
                    .handlers
                    .iter()
                    .find(|h| h.start <= frame.pc && frame.pc < h.end)
            {
                let context = match h.context {
                    Some(r) => self.reg(frame.base, r as usize),
                    None => frame.fn_context,
                };
                if let Some(top) = self.vm.frames.last_mut() {
                    top.context = context;
                    top.resume = h.target;
                    top.pc = h.target;
                }
                self.vm.acc = self.vm.exception;
                return Ok(None);
            }
            self.vm.frames.pop();
            self.vm.current = frame.caller_realm;
            self.vm.stack.truncate(frame.args as usize);
            if abrupt == Abrupt::Throw && self.is_async_generator(frame.generator) {
                let reason = std::mem::replace(&mut self.vm.exception, Value::UNDEFINED);
                self.async_gen_throw(frame.generator, reason)?;
                self.vm.acc = Value::UNDEFINED;
                return Ok(frame.entry.then_some(Value::UNDEFINED));
            }
            if abrupt == Abrupt::Throw && self.is_async_driver(frame.generator) {
                let reason = std::mem::replace(&mut self.vm.exception, Value::UNDEFINED);
                let promise = self.async_throw(frame.generator, reason)?;
                self.vm.acc = promise;
                return Ok(frame.entry.then_some(promise));
            }
            if frame.generator != Value::UNDEFINED {
                self.set_generator_state(frame.generator, generator::COMPLETED);
                self.pop_resume_frame();
            }
            if frame.entry {
                return Err(abrupt);
            }
        }
    }

    #[inline]
    fn reg(&self, base: u32, r: usize) -> Value {
        self.vm
            .stack
            .get(base as usize + r)
            .copied()
            .unwrap_or(Value::UNDEFINED)
    }

    #[inline]
    fn set_reg(&mut self, base: u32, r: usize, v: Value) {
        if let Some(slot) = self.vm.stack.get_mut(base as usize + r) {
            *slot = v;
        }
    }

    /// The source text the instruction at `pc` evaluates (a callee, for
    /// "o.f is not a function").
    fn text_at(&self, unit: u32, func: u32, pc: u32) -> String {
        let Some(code) = self.vm.unit(unit).map(|u| &u.code) else {
            return String::new();
        };
        let Some(f) = code.functions.get(func as usize) else {
            return String::new();
        };
        let at = f.positions.iter().rev().find(|p| p.pc <= pc);
        at.and_then(|p| code.source.get(p.start as usize..p.end as usize))
            .unwrap_or("")
            .to_owned()
    }

    /// A callee's text, as a call or construction error quotes it: a
    /// function or class written in place is `(intermediate value)`, as
    /// Chrome 157 words it.
    fn callee_text(&self, unit: u32, func: u32, pc: u32) -> String {
        let text = self.text_at(unit, func, pc);
        let inner = text.trim().trim_start_matches('(').trim_start();
        let literal = inner.starts_with("function")
            || inner.starts_with("class")
            || inner.starts_with("async ")
            || inner.starts_with("async(")
            || inner.starts_with("new ")
            || (inner.contains("=>") && text.trim().starts_with('('));
        if literal {
            "(intermediate value)".to_owned()
        } else {
            text
        }
    }

    /// The constant `k` of a function, as a value.
    /// A regexp literal's object from its body's and flags' constants,
    /// out of line so that the dispatch loop stays as small as it was.
    #[inline(never)]
    fn create_regexp(&mut self, unit: u32, func: u32, b: usize, f: usize) -> Res<Value> {
        let body = self.constant(unit, func, b)?;
        self.vm.temps.push(body);
        let flags = self.constant(unit, func, f);
        self.vm.temps.pop();
        self.regexp_literal(body, flags?)
    }

    fn constant(&mut self, unit: u32, func: u32, k: usize) -> Res<Value> {
        let u = self.vm.unit(unit);
        if let Some(s) = u
            .and_then(|u| u.strings.get(func as usize))
            .and_then(|s| s.get(k))
            .copied()
            .filter(|v| !v.is_undefined())
        {
            return Ok(s);
        }
        let c = u
            .and_then(|u| u.code.functions.get(func as usize))
            .and_then(|f| f.constants.get(k))
            .cloned();
        match c {
            Some(Constant::Number(n)) => Ok(Value::number(n)),
            Some(Constant::BigInt { radix, digits }) => {
                let units: Vec<u16> = digits.encode_utf16().collect();
                match self.with_fuel(|f| crate::bigint::BigInt::from_digits(&units, radix, f)) {
                    Ok(Some(b)) => self.alloc_bigint(b),
                    Ok(None) => Ok(Value::UNDEFINED),
                    Err(r) => Err(self.bigint_refused(r)),
                }
            }
            _ => Ok(Value::UNDEFINED),
        }
    }

    /// GetTemplateObject (section 13.2.8.4): the site's template object,
    /// made once per realm: its cooked strings frozen with their `raw`.
    #[inline(never)]
    fn template_object(&mut self, unit: u32, func: u32, k: usize) -> Res<Value> {
        let site = (unit, func, u32::try_from(k).unwrap_or(u32::MAX));
        if let Some(v) = self.realm().templates.get(&site) {
            return Ok(*v);
        }
        let c = self
            .vm
            .unit(unit)
            .and_then(|u| u.code.functions.get(func as usize))
            .and_then(|f| f.constants.get(k))
            .cloned();
        let Some(Constant::Template { cooked, raw }) = c else {
            return Ok(Value::UNDEFINED);
        };
        let at = self.vm.temps.len();
        let made = (|| {
            let mut raws = Vec::with_capacity(raw.len());
            for r in raw.iter() {
                let s = self.new_string_units(r)?;
                self.vm.temps.push(s);
                raws.push(s);
            }
            let mut cooks = Vec::with_capacity(cooked.len());
            for c in cooked.iter() {
                let s = match c {
                    Some(c) => self.new_string_units(c)?,
                    None => Value::UNDEFINED,
                };
                self.vm.temps.push(s);
                cooks.push(s);
            }
            let raw_array = self.array_of(&raws)?;
            self.vm.temps.push(raw_array);
            self.freeze_value(raw_array)?;
            let template = self.array_of(&cooks)?;
            self.vm.temps.push(template);
            let key = self.name_key(crate::builtins::Name::Str("raw"));
            if let Some(o) = template.as_object() {
                self.heap.define_own_property(
                    o,
                    key,
                    crate::object::Descriptor {
                        value: Some(raw_array),
                        writable: Some(false),
                        enumerable: Some(false),
                        configurable: Some(false),
                        ..crate::object::Descriptor::default()
                    },
                );
            }
            self.freeze_value(template)?;
            Ok(template)
        })();
        self.vm.temps.truncate(at);
        let template = made?;
        if let Some(r) = self.realm_mut() {
            r.templates.insert(site, template);
        }
        Ok(template)
    }

    /// The property key the constant `k` names.
    #[inline]
    fn key_constant(&self, unit: u32, func: u32, k: usize) -> PropertyKey {
        debug_assert!(
            self.vm
                .unit(unit)
                .and_then(|u| u.keys.get(func as usize))
                .is_some_and(|keys| keys.len() > k),
            "a name read from a function whose names are not made"
        );
        self.vm
            .unit(unit)
            .and_then(|u| u.keys.get(func as usize))
            .and_then(|k2| k2.get(k))
            .copied()
            .flatten()
            .unwrap_or(PropertyKey::Index(0))
    }

    /// The environment `depth` hops out from `from`.
    fn env_at(&self, from: Value, depth: usize) -> Option<u32> {
        let mut at = from;
        for _ in 0..depth {
            at = match self.heap.internals.get(at.as_reference()?.1)? {
                InternalCell::Env(e) => e.parent,
                _ => return None,
            };
        }
        match at.as_reference()? {
            (RefKind::Internal, i) => Some(i),
            _ => None,
        }
    }

    fn slot(&self, env: Option<u32>, slot: usize) -> Value {
        match env.and_then(|e| self.heap.internals.get(e)) {
            Some(InternalCell::Env(e)) => e.slots.get(slot).copied().unwrap_or(Value::UNDEFINED),
            _ => Value::UNDEFINED,
        }
    }

    fn set_slot(&mut self, env: Option<u32>, slot: usize, v: Value) {
        if let Some(InternalCell::Env(e)) = env.and_then(|e| self.heap.internals.get_mut(e))
            && let Some(s) = e.slots.get_mut(slot)
        {
            *s = v;
        }
    }

    /// A new environment of scope `scope` of unit `unit` inside `parent`.
    fn new_env(&mut self, unit: u32, scope: usize, parent: Value) -> Res<Value> {
        let lexical: Vec<bool> = self
            .vm
            .unit(unit)
            .and_then(|u| u.code.scopes.get(scope))
            .map(|s| s.lexical.clone())
            .unwrap_or_default();
        let slots = lexical
            .iter()
            .map(|&l| {
                if l {
                    Value::UNINITIALIZED
                } else {
                    Value::UNDEFINED
                }
            })
            .collect();
        self.alloc_internal(InternalCell::Env(Env {
            parent,
            slots,
            scope: Some((unit, u32::try_from(scope).unwrap_or(u32::MAX))),
            object: Value::UNDEFINED,
            vars: Value::UNDEFINED,
        }))
    }

    /// Runs the top frame, and the frames it calls, until the run's entry
    /// frame returns: its value, or how it ended.
    pub(crate) fn run_frames(&mut self) -> Res<Value> {
        'frames: loop {
            // Defined inside the loop, whose label they name.
            macro_rules! fail {
                ($e:expr) => {{
                    let e = $e;
                    match self.unwind(e) {
                        Ok(None) => continue 'frames,
                        Ok(Some(v)) => return Ok(v),
                        Err(e) => return Err(e),
                    }
                }};
            }
            let Some(frame) = self.vm.frames.last().copied() else {
                return Ok(self.vm.acc);
            };
            let Some(unit) = self.unit_code(frame.unit) else {
                return Err(Abrupt::Throw);
            };
            let Some(func) = unit.functions.get(frame.func as usize) else {
                return Err(Abrupt::Throw);
            };
            let strict = func.strict;
            let base = frame.base;
            let (u, fi) = (frame.unit, frame.func);
            let mut r = Reader {
                code: &func.code,
                pc: frame.resume as usize,
                scale: 1,
            };
            macro_rules! tri {
                ($e:expr, $start:expr) => {
                    match $e {
                        Ok(v) => v,
                        Err(e) => {
                            if let Some(top) = self.vm.frames.last_mut() {
                                top.pc = $start as u32;
                            }
                            fail!(e)
                        }
                    }
                };
            }
            loop {
                let start = r.pc;
                self.vm.pc = start as u32;
                let mut byte = r.byte(r.pc);
                r.scale = 1;
                if byte == Op::Wide as u32 {
                    r.scale = 2;
                    r.pc += 1;
                    byte = r.byte(r.pc);
                } else if byte == Op::ExtraWide as u32 {
                    r.scale = 4;
                    r.pc += 1;
                    byte = r.byte(r.pc);
                }
                r.pc += 1;
                let Some(op) = Op::from_byte(byte as u8) else {
                    return Err(Abrupt::Throw);
                };
                match op {
                    Op::Wide | Op::ExtraWide => return Err(Abrupt::Throw),
                    Op::LdaUndefined => self.vm.acc = Value::UNDEFINED,
                    Op::LdaNull => self.vm.acc = Value::NULL,
                    Op::LdaTrue => self.vm.acc = Value::TRUE,
                    Op::LdaFalse => self.vm.acc = Value::FALSE,
                    Op::LdaUninitialized => self.vm.acc = Value::UNINITIALIZED,
                    Op::LdaSmi => self.vm.acc = Value::int(r.i()),
                    Op::LdaConst => {
                        let k = r.u();
                        self.vm.acc = tri!(self.constant(u, fi, k), start);
                    }
                    Op::Ldar => {
                        let x = r.u();
                        self.vm.acc = self.reg(base, x);
                    }
                    Op::Star => {
                        let x = r.u();
                        let v = self.vm.acc;
                        self.set_reg(base, x, v);
                    }
                    Op::Mov => {
                        let (a, b) = (r.u(), r.u());
                        let v = self.reg(base, a);
                        self.set_reg(base, b, v);
                    }
                    Op::LdaThis => self.vm.acc = self.top().this,
                    Op::CheckTdz => {
                        let k = r.u();
                        if self.vm.acc == Value::UNINITIALIZED {
                            let name = self.name_text(u, fi, k);
                            let e = if name == "this" {
                                self.this_before_super()
                            } else {
                                self.throw_error(
                                    ErrorType::ReferenceError,
                                    messages::before_initialization(&name),
                                )
                            };
                            tri!(Err::<(), Abrupt>(e), start);
                        }
                    }
                    Op::CheckTdzRegister => {
                        let (x, k) = (r.u(), r.u());
                        if self.reg(base, x) == Value::UNINITIALIZED {
                            let name = self.name_text(u, fi, k);
                            tri!(
                                Err::<(), Abrupt>(self.throw_error(
                                    ErrorType::ReferenceError,
                                    messages::before_initialization(&name)
                                )),
                                start
                            );
                        }
                    }
                    Op::CheckTdzSlot => {
                        let (d, s, k) = (r.u(), r.u(), r.u());
                        let env = self.env_at(self.top().context, d);
                        if self.slot(env, s) == Value::UNINITIALIZED {
                            let name = self.name_text(u, fi, k);
                            tri!(
                                Err::<(), Abrupt>(self.throw_error(
                                    ErrorType::ReferenceError,
                                    messages::before_initialization(&name)
                                )),
                                start
                            );
                        }
                    }
                    Op::LdaSlot => {
                        let (d, s) = (r.u(), r.u());
                        let env = self.env_at(self.top().context, d);
                        self.vm.acc = self.slot(env, s);
                    }
                    Op::StaSlot => {
                        let (d, s) = (r.u(), r.u());
                        let env = self.env_at(self.top().context, d);
                        let v = self.vm.acc;
                        self.set_slot(env, s, v);
                    }
                    Op::LdaGlobal | Op::LdaGlobalTypeof => {
                        let (k, _ic) = (r.u(), r.u());
                        let key = self.key_constant(u, fi, k);
                        self.vm.acc = tri!(self.global_get(key, op == Op::LdaGlobalTypeof), start);
                    }
                    Op::StaGlobal => {
                        let (k, _ic) = (r.u(), r.u());
                        let key = self.key_constant(u, fi, k);
                        let v = self.vm.acc;
                        tri!(self.global_set(key, v, strict), start);
                        // A setter run by the store leaves its own result
                        // here: an assignment's value is what it stored.
                        self.vm.acc = v;
                    }
                    Op::PushContext => {
                        let (x, scope) = (r.u(), r.u());
                        let outer = self.top().context;
                        self.set_reg(base, x, outer);
                        let env = tri!(self.new_env(u, scope, outer), start);
                        if let Some(top) = self.vm.frames.last_mut() {
                            top.context = env;
                        }
                    }
                    Op::PopContext => {
                        let x = r.u();
                        let env = self.reg(base, x);
                        if let Some(top) = self.vm.frames.last_mut() {
                            top.context = env;
                        }
                    }
                    Op::CreateClosure => {
                        let f = r.u();
                        let env = self.top().context;
                        self.vm.acc = tri!(self.make_closure(u, f as u32, env), start);
                    }
                    Op::CreateObject => {
                        let proto = self.realm_value(|r| r.object_prototype);
                        self.vm.acc = tri!(
                            self.alloc_object(ObjectCell::new(proto, ObjectKind::Ordinary)),
                            start
                        );
                    }
                    Op::CreateArray => {
                        let proto = self.realm_value(|r| r.array_prototype);
                        self.vm.acc = tri!(
                            self.alloc_object(ObjectCell::new(proto, ObjectKind::Array)),
                            start
                        );
                    }
                    Op::GetNamed => {
                        let (o, k, ic) = (r.u(), r.u(), r.u());
                        let key = self.key_constant(u, fi, k);
                        let target = self.reg(base, o);
                        self.vm.acc = tri!(self.get_named(u, fi, ic, target, key), start);
                    }
                    Op::GetKeyed => {
                        let (o, _ic) = (r.u(), r.u());
                        let target = self.reg(base, o);
                        let k = self.vm.acc;
                        let v = tri!(self.get_keyed_ic(target, k), start);
                        self.vm.acc = v;
                    }
                    Op::SetNamed => {
                        let (o, k, ic) = (r.u(), r.u(), r.u());
                        let key = self.key_constant(u, fi, k);
                        let target = self.reg(base, o);
                        let v = self.vm.acc;
                        tri!(self.set_named(u, fi, ic, target, key, v, strict), start);
                        // A setter run by the store leaves its own result
                        // here: an assignment's value is what it stored.
                        self.vm.acc = v;
                    }
                    Op::SetKeyed => {
                        let (o, k, _ic) = (r.u(), r.u(), r.u());
                        let target = self.reg(base, o);
                        let kv = self.reg(base, k);
                        let v = self.vm.acc;
                        tri!(self.set_keyed_ic(target, kv, v, strict), start);
                        // A setter run by the store leaves its own result
                        // here: an assignment's value is what it stored.
                        self.vm.acc = v;
                    }
                    Op::DefineField => {
                        let (o, k) = (r.u(), r.u());
                        let key = self.key_constant(u, fi, k);
                        let target = self.reg(base, o);
                        let v = self.vm.acc;
                        tri!(self.define_value(target, key, v), start);
                    }
                    Op::DefineKeyed => {
                        let (o, k) = (r.u(), r.u());
                        let target = self.reg(base, o);
                        let kv = self.reg(base, k);
                        let key = tri!(self.property_key(kv), start);
                        let v = self.vm.acc;
                        tri!(self.define_value(target, key, v), start);
                    }
                    Op::DefineIndex => {
                        let (o, i) = (r.u(), r.u());
                        let target = self.reg(base, o);
                        let v = self.vm.acc;
                        tri!(
                            self.define_value(target, PropertyKey::Index(i as u32), v),
                            start
                        );
                    }
                    Op::SetArrayLength => {
                        let (o, n) = (r.u(), r.u());
                        if let Some(a) = self.reg(base, o).as_object() {
                            let key = self.heap.length_key;
                            self.heap.define_own_property(
                                a,
                                key,
                                Descriptor {
                                    value: Some(Value::number(n as f64)),
                                    ..Descriptor::default()
                                },
                            );
                        }
                    }
                    Op::Add => {
                        let x = r.u();
                        let a = self.reg(base, x);
                        let b = self.vm.acc;
                        self.vm.acc = match (a.as_int(), b.as_int()) {
                            (Some(i), Some(j)) => match i.checked_add(j) {
                                Some(s) => Value::int(s),
                                None => Value::double(f64::from(i) + f64::from(j)),
                            },
                            _ => tri!(self.add(a, b), start),
                        };
                    }
                    Op::Sub
                    | Op::Mul
                    | Op::Div
                    | Op::Mod
                    | Op::Exp
                    | Op::BitOr
                    | Op::BitXor
                    | Op::BitAnd
                    | Op::Shl
                    | Op::Shr
                    | Op::UShr => {
                        let x = r.u();
                        let a = self.reg(base, x);
                        let b = self.vm.acc;
                        self.vm.acc = match (op, a.as_int(), b.as_int()) {
                            (Op::Sub, Some(i), Some(j)) => i.checked_sub(j).map_or_else(
                                || Value::double(f64::from(i) - f64::from(j)),
                                Value::int,
                            ),
                            (Op::BitOr, Some(i), Some(j)) => Value::int(i | j),
                            (Op::BitAnd, Some(i), Some(j)) => Value::int(i & j),
                            (Op::BitXor, Some(i), Some(j)) => Value::int(i ^ j),
                            _ => tri!(self.numeric_binary(op, a, b), start),
                        };
                    }
                    Op::Inc | Op::Dec => {
                        let v = self.vm.acc;
                        let delta = if op == Op::Inc { 1 } else { -1 };
                        self.vm.acc = match v.as_int().and_then(|i| i.checked_add(delta)) {
                            Some(n) => Value::int(n),
                            None => {
                                let v = tri!(self.numeric(v), start);
                                match self.bigint_of(v).cloned() {
                                    Some(b) => {
                                        let one = crate::bigint::BigInt::from_i64(delta.into());
                                        let r = self.with_fuel(|f| b.add(&one, f));
                                        tri!(self.bigint_result(r), start)
                                    }
                                    None => {
                                        let n = tri!(self.number(v), start);
                                        Value::number(n + f64::from(delta))
                                    }
                                }
                            }
                        };
                    }
                    Op::Negate => {
                        let v = tri!(self.numeric(self.vm.acc), start);
                        self.vm.acc = match self.bigint_of(v).map(crate::bigint::BigInt::neg) {
                            Some(b) => tri!(self.alloc_bigint(b), start),
                            None => Value::number(-tri!(self.number(v), start)),
                        };
                    }
                    Op::BitNot => {
                        let v = tri!(self.numeric(self.vm.acc), start);
                        self.vm.acc = match self.bigint_of(v).map(crate::bigint::BigInt::not) {
                            Some(b) => tri!(self.alloc_bigint(b), start),
                            None => Value::int(!ops::to_int32(tri!(self.number(v), start))),
                        };
                    }
                    Op::ToNumber => {
                        let v = self.vm.acc;
                        if !v.is_number() {
                            let n = tri!(self.number(v), start);
                            self.vm.acc = Value::number(n);
                        }
                    }
                    Op::ToNumeric => {
                        let v = self.vm.acc;
                        if !v.is_number() {
                            self.vm.acc = tri!(self.numeric(v), start);
                        }
                    }
                    Op::Not => {
                        let v = self.vm.acc;
                        self.vm.acc = Value::bool(!self.to_boolean(v));
                    }
                    Op::TypeOf => {
                        let v = self.vm.acc;
                        self.vm.acc = self.type_of(v);
                    }
                    Op::TestEq => {
                        let x = r.u();
                        let a = self.reg(base, x);
                        let b = self.vm.acc;
                        self.vm.acc = Value::bool(tri!(self.loose_equals(a, b), start));
                    }
                    Op::TestStrictEq => {
                        let x = r.u();
                        let a = self.reg(base, x);
                        let b = self.vm.acc;
                        self.vm.acc = Value::bool(self.strict_equals(a, b));
                    }
                    Op::TestLt | Op::TestGt | Op::TestLtEq | Op::TestGtEq => {
                        let x = r.u();
                        let a = self.reg(base, x);
                        let b = self.vm.acc;
                        let result = match (a.as_int(), b.as_int()) {
                            (Some(i), Some(j)) => match op {
                                Op::TestLt => i < j,
                                Op::TestGt => i > j,
                                Op::TestLtEq => i <= j,
                                _ => i >= j,
                            },
                            _ => tri!(self.relational(op, a, b), start),
                        };
                        self.vm.acc = Value::bool(result);
                    }
                    Op::Jump => {
                        let off = r.j();
                        r.pc = target(start, off);
                    }
                    Op::JumpLoop => {
                        let off = r.j();
                        r.pc = target(start, off);
                        tri!(self.tick(), start);
                    }
                    Op::JumpIfTrue | Op::JumpIfFalse => {
                        let off = r.j();
                        let v = self.vm.acc;
                        let truthy = match v {
                            Value::TRUE => true,
                            Value::FALSE => false,
                            _ => self.to_boolean(v),
                        };
                        if truthy == (op == Op::JumpIfTrue) {
                            r.pc = target(start, off);
                        }
                    }
                    Op::JumpIfNullish | Op::JumpIfNotNullish => {
                        let off = r.j();
                        if self.vm.acc.is_nullish() == (op == Op::JumpIfNullish) {
                            r.pc = target(start, off);
                        }
                    }
                    Op::JumpIfUndefined | Op::JumpIfNotUndefined => {
                        let off = r.j();
                        if self.vm.acc.is_undefined() == (op == Op::JumpIfUndefined) {
                            r.pc = target(start, off);
                        }
                    }
                    Op::Call | Op::CallUndefined | Op::CallEval | Op::New => {
                        let callee_reg = r.u();
                        let recv = if op == Op::Call {
                            self.reg(base, r.u())
                        } else {
                            Value::UNDEFINED
                        };
                        let (first, argc) = (r.u(), r.u());
                        if op != Op::CallEval {
                            let _ic = r.u();
                        }
                        let callee = self.reg(base, callee_reg);
                        let args = base as usize + first;
                        // A direct eval: `eval` named, the realm's own.
                        if op == Op::CallEval
                            && argc > 0
                            && callee == self.realm_value(|r| r.intrinsics.eval)
                        {
                            let x = self.reg(base, first);
                            if x.as_string().is_none() {
                                self.vm.acc = x;
                                continue;
                            }
                            if let Some(top) = self.vm.frames.last_mut() {
                                top.pc = start as u32;
                                top.resume = r.pc as u32;
                            }
                            match self.begin_direct_eval(x, start as u32) {
                                Ok(()) => continue 'frames,
                                Err(e) => fail!(e),
                            }
                        }
                        // Its pc while the callee runs, and where it goes
                        // on after.
                        if let Some(top) = self.vm.frames.last_mut() {
                            top.pc = start as u32;
                            top.resume = r.pc as u32;
                        }
                        let construct = op == Op::New;
                        let callable_ok = if construct {
                            self.is_constructor_value(callee)
                        } else {
                            self.callable(callee).is_some()
                        };
                        if !callable_ok {
                            let text = self.callee_text(u, fi, start as u32);
                            let message = if construct {
                                messages::not_a_constructor(&text)
                            } else {
                                messages::not_a_function(&text)
                            };
                            fail!(self.throw_error(ErrorType::TypeError, message))
                        }
                        let Some(callable) = self.callable(callee) else {
                            fail!(Abrupt::Throw)
                        };
                        match callable {
                            Callable::Code { unit, func, env } => {
                                let (this, new_target) = if construct {
                                    if !self.is_constructor(callable) {
                                        let text = self.callee_text(u, fi, start as u32);
                                        fail!(self.throw_error(
                                            ErrorType::TypeError,
                                            messages::not_a_constructor(&text)
                                        ))
                                    }
                                    let this = match self.construct_this_for(unit, func, callee) {
                                        Ok(t) => t,
                                        Err(e) => fail!(e),
                                    };
                                    (this, callee)
                                } else {
                                    (recv, Value::UNDEFINED)
                                };
                                // A copy of the arguments above the caller's
                                // registers: the callee's own.
                                let copy = self.vm.stack.len();
                                for i in 0..argc {
                                    let v = self
                                        .vm
                                        .stack
                                        .get(args + i)
                                        .copied()
                                        .unwrap_or(Value::UNDEFINED);
                                    self.vm.stack.push(v);
                                }
                                if let Err(e) = self.push_frame(
                                    callee, unit, func, env, this, copy, argc, new_target,
                                    construct, false,
                                ) {
                                    self.vm.stack.truncate(copy);
                                    fail!(e)
                                }
                                continue 'frames;
                            }
                            Callable::Native { .. } | Callable::Bound | Callable::Proxy => {
                                let nt = construct.then_some(callee);
                                match self.begin_call(callee, recv, args, argc, nt, false) {
                                    Ok(Some(v)) => self.vm.acc = v,
                                    Ok(None) => continue 'frames,
                                    Err(e) => fail!(e),
                                }
                            }
                        }
                    }
                    Op::Return => {
                        // A generator's return completes it; an async
                        // function's resolves its promise, which its
                        // caller gets.
                        if let Some(top) = self.vm.frames.last()
                            && top.generator != Value::UNDEFINED
                        {
                            let (g, v) = (top.generator, self.vm.acc);
                            self.vm.acc = if self.is_async_generator(g) {
                                tri!(self.async_gen_return(g, v), start)
                            } else if self.is_async_driver(g) {
                                tri!(self.async_return(g, v), start)
                            } else {
                                tri!(self.generator_return(g, v), start)
                            };
                        }
                        let mut value = self.vm.acc;
                        let Some(frame) = self.vm.frames.pop() else {
                            return Ok(value);
                        };
                        self.vm.current = frame.caller_realm;
                        self.vm.stack.truncate(frame.args as usize);
                        if frame.construct && value.as_object().is_none() {
                            value = frame.this;
                        }
                        self.vm.acc = value;
                        if frame.entry {
                            return Ok(value);
                        }
                        continue 'frames;
                    }
                    Op::ArrayPush => {
                        let o = r.u();
                        let (a, v) = (self.reg(base, o), self.vm.acc);
                        tri!(self.array_push(a, v), start);
                    }
                    // The rest, out of the loop: its code stays small, the
                    // values the hot arms use kept in registers.
                    _ => match self.cold_op(op, &mut r, base, u, fi, start, strict, &unit) {
                        Ok(Flow::Next) => {}
                        Ok(Flow::Frames) => continue 'frames,
                        Ok(Flow::Return(v)) => return Ok(v),
                        Err(e) => fail!(e),
                    },
                }
            }
        }
    }

    fn top(&self) -> &Frame {
        match self.vm.frames.last() {
            Some(f) => f,
            None => no_frame(),
        }
    }

    fn name_text(&self, unit: u32, func: u32, k: usize) -> String {
        match self
            .vm
            .unit(unit)
            .and_then(|u| u.code.functions.get(func as usize))
            .and_then(|f| f.constants.get(k))
        {
            Some(Constant::String(s)) => String::from_utf16_lossy(s),
            _ => String::new(),
        }
    }

    /// Whether a callable may be called with `new`.
    fn is_constructor(&self, c: Callable) -> bool {
        match c {
            Callable::Code { unit, func, .. } => self
                .vm
                .unit(unit)
                .and_then(|u| u.code.functions.get(func as usize))
                .is_some_and(|f| {
                    matches!(
                        f.kind,
                        FunctionKind::Normal
                            | FunctionKind::ClassConstructor
                            | FunctionKind::DerivedConstructor
                    )
                }),
            Callable::Native { id, .. } => crate::builtins::native_constructs(id),
            // Answered by the target, in `is_constructor_value`.
            Callable::Bound | Callable::Proxy => false,
        }
    }

    /// IsConstructor (section 7.2.4).
    pub(crate) fn is_constructor_value(&self, v: Value) -> bool {
        let mut at = v;
        // A chain of bound functions, each made over a function already.
        loop {
            match self.callable(at) {
                Some(Callable::Bound) => {
                    at = at
                        .as_object()
                        .and_then(|o| self.heap.objects.get(o))
                        .and_then(|c| c.internal().first().copied())
                        .unwrap_or(Value::UNDEFINED);
                }
                Some(Callable::Proxy) => {
                    return at.as_object().is_some_and(|o| self.proxy_constructs(o));
                }
                Some(c) => return self.is_constructor(c),
                None => return false,
            }
        }
    }

    /// The object `new F` makes: its prototype `newTarget.prototype` if
    /// an object, else the realm's `Object.prototype`.
    fn construct_this(&mut self, new_target: Value) -> Res<Value> {
        let proto = self.prototype_from(new_target, |r| r.object_prototype)?;
        self.alloc_object(ObjectCell::new(proto, ObjectKind::Ordinary))
    }

    /// GetPrototypeFromConstructor (section 10.1.14): `ctor.prototype`
    /// if an object, else what `default` picks of `ctor`'s realm.
    pub(crate) fn prototype_from(
        &mut self,
        ctor: Value,
        default: impl Fn(&Realm) -> Value,
    ) -> Res<Value> {
        if ctor.as_object().is_some() {
            let key = self.realm().prototype_key;
            let proto = self.get_value(ctor, key)?;
            if proto.as_object().is_some() {
                return Ok(proto);
            }
        }
        let realm = self.function_realm(ctor)?;
        Ok(self
            .vm
            .realms
            .get(realm as usize)
            .map_or(Value::NULL, &default))
    }
}

/// The realm is made before anything runs; reaching here is a bug of
/// the engine's own.
#[cold]
fn unreachable_realm() -> ! {
    panic!("the interpreter ran before its realm was made")
}

/// A frame is pushed before any instruction runs; reaching here is a
/// bug of the engine's own.
#[cold]
fn no_frame() -> ! {
    panic!("an instruction ran with no frame")
}

/// What an instruction run out of the loop asks of it.
enum Flow {
    /// The next instruction.
    Next,
    /// The top frame changed: start it again from its frame.
    Frames,
    /// The run's entry frame returned this.
    Return(Value),
}

impl Agent {
    /// The instructions run_frames' loop does not run itself (J4.9): rare
    /// ones, so that the loop's own code stays small. An error comes
    /// back with the top frame's place set as the loop would set it.
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn cold_op(
        &mut self,
        op: Op,
        r: &mut Reader<'_>,
        base: u32,
        u: u32,
        fi: u32,
        start: usize,
        strict: bool,
        unit: &CompiledUnit,
    ) -> Res<Flow> {
        macro_rules! cfail {
            ($e:expr) => {{
                return Err($e);
            }};
        }
        macro_rules! ctri {
            ($e:expr, $start:expr) => {
                match $e {
                    Ok(v) => v,
                    Err(e) => {
                        if let Some(top) = self.vm.frames.last_mut() {
                            top.pc = $start as u32;
                        }
                        cfail!(e)
                    }
                }
            };
        }
        let _ = (strict, unit, start);
        match op {
            Op::LdaNewTarget => self.vm.acc = self.top().new_target,
            Op::LdaClosure => self.vm.acc = self.top().closure,
            Op::LdaGlobalThis => self.vm.acc = self.realm().global,
            Op::ThrowConstAssign => {
                let _ = r.u();
                ctri!(
                    Err::<(), Abrupt>(
                        self.throw_error(ErrorType::TypeError, messages::CONST_ASSIGNMENT)
                    ),
                    start
                );
            }
            Op::ThrowInvalidLhs => {
                ctri!(
                    Err::<(), Abrupt>(
                        self.throw_error(ErrorType::ReferenceError, messages::INVALID_ASSIGNMENT)
                    ),
                    start
                );
            }
            Op::LdaImport => {
                let (d, s, k) = (r.u(), r.u(), r.u());
                let env = self.env_at(self.top().context, d);
                let held = self.slot(env, s);
                let name = self.name_text(u, fi, k);
                self.vm.acc = ctri!(self.import_value(held, &name), start);
            }
            Op::InitGlobalLexical => {
                let k = r.u();
                let key = self.key_constant(u, fi, k);
                let v = self.vm.acc;
                if let Some(realm) = self.realm_mut()
                    && let Some(b) = realm.lexical.get_mut(&key)
                {
                    b.value = v;
                }
            }
            Op::LdaDynamic | Op::LdaDynamicTypeof => {
                let k = r.u();
                let key = self.key_constant(u, fi, k);
                let context = self.top().context;
                self.vm.acc = ctri!(
                    self.dynamic_get(context, key, op == Op::LdaDynamicTypeof),
                    start
                );
            }
            Op::StaDynamic => {
                let k = r.u();
                let key = self.key_constant(u, fi, k);
                let context = self.top().context;
                let v = self.vm.acc;
                ctri!(self.dynamic_set(context, key, v, strict), start);
                // A setter run by the store leaves its own result
                // here: an assignment's value is what it stored.
                self.vm.acc = v;
            }
            Op::StaDynamicPast => {
                let (k, out) = (r.u(), r.u());
                let key = self.key_constant(u, fi, k);
                let mut context = self.top().context;
                for _ in 0..out {
                    context = match context.as_reference() {
                        Some((RefKind::Internal, e)) => match self.heap.internals.get(e) {
                            Some(InternalCell::Env(env)) => env.parent,
                            _ => Value::UNDEFINED,
                        },
                        _ => Value::UNDEFINED,
                    };
                }
                let v = self.vm.acc;
                ctri!(self.dynamic_set(context, key, v, strict), start);
                // A setter run by the store leaves its own result
                // here: an assignment's value is what it stored.
                self.vm.acc = v;
            }
            Op::DeleteName => {
                let k = r.u();
                let key = self.key_constant(u, fi, k);
                let context = self.top().context;
                self.vm.acc = Value::bool(ctri!(self.dynamic_delete(context, key), start));
            }
            Op::LdaDynamicCallee => {
                let (k, x) = (r.u(), r.u());
                let key = self.key_constant(u, fi, k);
                let context = self.top().context;
                let (f, this) = ctri!(self.dynamic_callee(context, key), start);
                self.set_reg(base, x, this);
                self.vm.acc = f;
            }
            Op::StoreContext => {
                let x = r.u();
                let env = self.top().context;
                self.set_reg(base, x, env);
            }
            Op::CreateFunctionContext => {
                let scope = r.u();
                let outer = self.top().context;
                let env = ctri!(self.new_env(u, scope, outer), start);
                // A sloppy eval's own scope is not its variable
                // environment: that stays its caller's.
                let sloppy_eval = fi == 0 && unit.eval && !strict;
                if let Some(top) = self.vm.frames.last_mut() {
                    top.context = env;
                    if !sloppy_eval {
                        top.fn_context = env;
                    }
                }
            }
            Op::CopyContext => {
                let current = self.top().context;
                let copy = match current
                    .as_reference()
                    .and_then(|(_, i)| self.heap.internals.get(i))
                {
                    Some(InternalCell::Env(e)) => Some(e.clone()),
                    _ => None,
                };
                if let Some(e) = copy {
                    let env = ctri!(self.alloc_internal(InternalCell::Env(e)), start);
                    if let Some(top) = self.vm.frames.last_mut() {
                        top.context = env;
                    }
                }
            }
            Op::PushWithContext => {
                let x = r.u();
                let object = self.vm.acc;
                if object.is_nullish() {
                    ctri!(
                        Err::<(), Abrupt>(
                            self.throw_error(ErrorType::TypeError, messages::NULLISH_TO_OBJECT)
                        ),
                        start
                    );
                }
                let outer = self.top().context;
                self.set_reg(base, x, outer);
                let env = ctri!(
                    self.alloc_internal(InternalCell::Env(Env {
                        parent: outer,
                        slots: Vec::new(),
                        scope: None,
                        object,
                        vars: Value::UNDEFINED,
                    })),
                    start
                );
                if let Some(top) = self.vm.frames.last_mut() {
                    top.context = env;
                }
            }
            Op::CreateArguments => {
                let mapped = r.u() != 0;
                let frame = *self.top();
                self.vm.acc = ctri!(self.make_arguments(&frame, mapped), start);
            }
            Op::CreateRestParameter => {
                let from = r.u();
                let frame = *self.top();
                let argc = (frame.base - frame.args) as usize;
                let from = from.min(argc);
                self.vm.acc = ctri!(
                    self.make_array_from_stack(frame.args as usize + from, argc - from),
                    start
                );
            }
            Op::CreateRegExp => {
                let (b, f) = (r.u(), r.u());
                self.vm.acc = ctri!(self.create_regexp(u, fi, b, f), start);
            }
            Op::DefineGetter | Op::DefineSetter => {
                let (o, k) = (r.u(), r.u());
                let target = self.reg(base, o);
                let kv = self.reg(base, k);
                let key = ctri!(self.property_key(kv), start);
                let f = self.vm.acc;
                if let Some(t) = target.as_object() {
                    let desc = if op == Op::DefineGetter {
                        Descriptor {
                            get: Some(f),
                            enumerable: Some(true),
                            configurable: Some(true),
                            ..Descriptor::default()
                        }
                    } else {
                        Descriptor {
                            set: Some(f),
                            enumerable: Some(true),
                            configurable: Some(true),
                            ..Descriptor::default()
                        }
                    };
                    self.heap.define_own_property(t, key, desc);
                }
            }
            Op::SetProtoLiteral => {
                let o = r.u();
                let proto = self.vm.acc;
                if (proto.as_object().is_some() || proto.is_null())
                    && let Some(t) = self.reg(base, o).as_object()
                {
                    self.heap.set_prototype_of(t, proto);
                }
            }
            Op::CopyDataProperties => {
                let o = r.u();
                let target = self.reg(base, o);
                let source = self.vm.acc;
                ctri!(self.copy_data_properties(target, source), start);
            }
            Op::SetFunctionName => {
                let (k, prefix) = (r.u(), r.u());
                let kv = self.reg(base, k);
                let f = self.vm.acc;
                ctri!(self.set_function_name(f, kv, prefix), start);
            }
            Op::ToPropertyKey => {
                let v = self.vm.acc;
                self.vm.acc = ctri!(self.property_key_value(v), start);
            }
            Op::DeleteProperty => {
                let o = r.u();
                let target = self.reg(base, o);
                let k = self.vm.acc;
                self.vm.acc = ctri!(self.delete_property(target, k, strict), start);
            }
            Op::ToString => {
                let v = self.vm.acc;
                self.vm.acc = ctri!(self.string_value(v), start);
            }
            Op::TestIn => {
                let x = r.u();
                let key = self.reg(base, x);
                let object = self.vm.acc;
                self.vm.acc = Value::bool(ctri!(self.has_in(key, object), start));
            }
            Op::TestInstanceof => {
                let x = r.u();
                let value = self.reg(base, x);
                let target = self.vm.acc;
                self.vm.acc = Value::bool(ctri!(self.instance_of(value, target), start));
            }
            Op::Throw => {
                self.vm.exception = self.vm.acc;
                // A `throw` is its exception's place, a rethrow's its own.
                self.thrown.0 = Value::HOLE;
                if let Some(top) = self.vm.frames.last_mut() {
                    top.pc = start as u32;
                }
                cfail!(Abrupt::Throw)
            }
            Op::Debugger => {}
            Op::ForInEnumerate => {
                let v = self.vm.acc;
                self.vm.acc = ctri!(self.for_in_start(v), start);
            }
            Op::CreateClass
            | Op::SetHomeObject
            | Op::DefineMethod
            | Op::LdaHomeObject
            | Op::GetSuperBase
            | Op::GetSuper
            | Op::SetSuper
            | Op::CheckSuperOnce
            | Op::CreatePrivateName
            | Op::DefinePrivateMethod
            | Op::AddClassField
            | Op::GetClassField
            | Op::AddPrivateBrand
            | Op::DefineFieldKey
            | Op::GetPrivate
            | Op::SetPrivate
            | Op::HasPrivate
            | Op::ThrowSuperDelete => {
                ctri!(self.class_op(op, r, base, u, fi), start);
            }
            Op::ReturnDerived => {
                // [[Construct]]'s check, past the body (section
                // 10.2.2): no handler of the constructor's own
                // catches what it throws.
                if let Err(e) = self.class_op(op, r, base, u, fi) {
                    if let Some(top) = self.vm.frames.last_mut() {
                        top.pc = u32::MAX;
                    }
                    cfail!(e)
                }
            }
            Op::SuperCall | Op::SuperCallSpread | Op::SuperCallForward => {
                let (fr, ntr) = (r.u(), r.u());
                let args = match op {
                    Op::SuperCall => {
                        let (first, n) = (r.u(), r.u());
                        self.push_registers(base, first, n)
                    }
                    Op::SuperCallSpread => {
                        let a = r.u();
                        let array = self.reg(base, a);
                        ctri!(self.push_array_elements(array), start)
                    }
                    _ => self.push_own_arguments(),
                };
                let (f, nt) = (self.reg(base, fr), self.reg(base, ntr));
                let at = (start as u32, r.pc as u32);
                match ctri!(self.super_call(f, nt, args, at.0, at.1), start) {
                    class::SuperCall::Value(v) => self.vm.acc = v,
                    class::SuperCall::Frame => return Ok(Flow::Frames),
                }
            }
            Op::AsyncStart => {
                ctri!(self.async_start(), start);
            }
            Op::Await => {
                let m = r.u();
                let (v, frame) = ctri!(self.async_await(r.pc as u32, m), start);
                self.vm.acc = v;
                if frame.entry {
                    return Ok(Flow::Return(v));
                }
                return Ok(Flow::Frames);
            }
            Op::IteratorResult => {
                let d = r.u();
                let off = r.j();
                if ctri!(self.op_iterator_result(base, d), start) {
                    r.pc = target(start, off);
                }
            }
            Op::IteratorReturnCall => {
                let (it, d, quiet) = (r.u(), r.u(), r.u());
                let off = r.j();
                if !ctri!(self.op_iterator_return_call(base, it, d, quiet == 1), start) {
                    r.pc = target(start, off);
                }
            }
            Op::CheckIterResult => {
                ctri!(self.check_iter_result(), start);
            }
            Op::DisposeNew => {
                let kind = crate::object::ObjectKind::DisposeCapability;
                let cap = ctri!(self.new_dispose_capability(Value::NULL, kind), start);
                self.vm.acc = cap;
            }
            Op::DisposeAdd => {
                let (c, hint) = (r.u(), r.u());
                let (cap, v) = (self.reg(base, c), self.vm.acc);
                ctri!(self.add_disposable(cap, v, hint == 1), start);
            }
            Op::DisposeThrow => {
                let c = r.u();
                let (cap, e) = (self.reg(base, c), self.vm.acc);
                ctri!(self.dispose_throw(cap, e), start);
            }
            Op::DisposeStep => {
                let (c, w) = (r.u(), r.u());
                let off = r.j();
                let cap = self.reg(base, c);
                match ctri!(self.dispose_step(cap), start) {
                    crate::builtins::Step::Done => r.pc = target(start, off),
                    crate::builtins::Step::Next => self.vm.acc = Value::FALSE,
                    crate::builtins::Step::Await(v) => {
                        self.set_reg(base, w, v);
                        self.vm.acc = Value::TRUE;
                    }
                }
            }
            Op::DisposeEnd => {
                let c = r.u();
                let cap = self.reg(base, c);
                ctri!(self.dispose_end(cap), start);
            }
            Op::AsyncDelegateMethod => {
                let (it, nx, m, o) = (r.u(), r.u(), r.u(), r.u());
                ctri!(self.op_async_delegate_method(base, it, nx, m, o), start);
            }
            Op::AsyncDelegateResult => {
                let (m, o) = (r.u(), r.u());
                ctri!(self.op_async_delegate_result(base, m, o), start);
            }
            Op::ThrowNoThrowMethod => {
                let e = self.throw_error(ErrorType::TypeError, messages::DELEGATE_NO_THROW);
                ctri!(Err::<(), Abrupt>(e), start);
            }
            Op::GetTemplateObject => {
                let k = r.u();
                self.vm.acc = ctri!(self.template_object(u, fi, k), start);
            }
            Op::ImportCall => {
                let (s, o) = (r.u(), r.u());
                let (s, o) = (self.reg(base, s), self.reg(base, o));
                self.vm.acc = ctri!(self.import_call(u, s, o), start);
            }
            Op::ImportMeta => {
                self.vm.acc = ctri!(self.import_meta(u), start);
            }
            Op::AsyncYield => {
                let m = r.u();
                match ctri!(self.async_gen_yield(r.pc as u32, m), start) {
                    None => {}
                    Some((v, frame)) => {
                        self.vm.acc = v;
                        if frame.entry {
                            return Ok(Flow::Return(v));
                        }
                        return Ok(Flow::Frames);
                    }
                }
            }
            Op::GeneratorStart => {
                let (g, frame) = ctri!(self.generator_start(r.pc as u32), start);
                self.vm.acc = g;
                if frame.entry {
                    return Ok(Flow::Return(g));
                }
                return Ok(Flow::Frames);
            }
            Op::Yield | Op::YieldDelegate => {
                let m = r.u();
                let delegate = op == Op::YieldDelegate;
                let (v, frame) = ctri!(self.generator_yield(r.pc as u32, m, delegate), start);
                self.vm.acc = v;
                if frame.entry {
                    return Ok(Flow::Return(v));
                }
                return Ok(Flow::Frames);
            }
            Op::ResumeYield => {
                let m = r.u();
                let off = r.j();
                let how = self.reg(base, m);
                if how == Value::int(generator::Resume::Throw as i32) {
                    self.vm.exception = self.vm.acc;
                    ctri!(Err::<(), Abrupt>(Abrupt::Throw), start);
                } else if how == Value::int(generator::Resume::Return as i32) {
                    r.pc = target(start, off);
                }
            }
            Op::DelegateStep => {
                let (it, nx, m, out) = (r.u(), r.u(), r.u(), r.u());
                let how = self.reg(base, m).as_number().unwrap_or(0.0) as i64;
                let (s, resume) = (start as u32, r.pc as u32);
                match ctri!(self.delegate_step(base, it, nx, how, out, s, resume), start) {
                    generator::DelegateCall::Value(v) => self.vm.acc = v,
                    generator::DelegateCall::Frame => return Ok(Flow::Frames),
                }
            }
            Op::DelegateCheck => {
                let (m, out) = (r.u(), r.u());
                let how = self.reg(base, m).as_number().unwrap_or(0.0) as i64;
                ctri!(self.delegate_check(base, how, out), start);
            }
            Op::GetIterator => {
                let (it, nx, plain) = (r.u(), r.u(), r.u());
                ctri!(
                    self.op_get_iterator(base, it, nx, plain, u, fi, start as u32),
                    start
                );
            }
            Op::IteratorNext => {
                let (it, nx, d) = (r.u(), r.u(), r.u());
                let off = r.j();
                if !ctri!(self.op_iterator_next(base, it, nx, d), start) {
                    r.pc = target(start, off);
                }
            }
            Op::IteratorClose | Op::IteratorCloseQuiet => {
                let (it, d) = (r.u(), r.u());
                let quiet = op == Op::IteratorCloseQuiet;
                ctri!(self.op_iterator_close(base, it, d, quiet), start);
            }
            Op::ArrayPushHole => {
                let o = r.u();
                let a = self.reg(base, o);
                ctri!(self.array_push_hole(a), start);
            }
            Op::SpreadInto => {
                let (o, call) = (r.u(), r.u());
                ctri!(
                    self.op_spread_into(base, o, call == 1, u, fi, start as u32),
                    start
                );
            }
            Op::RequireObjectCoercible => {
                let (n, plain) = (r.u(), r.u());
                if self.vm.acc.is_nullish() {
                    let e = self.destructure_error(n, plain == 1, u, fi, start as u32);
                    ctri!(Err::<(), Abrupt>(e), start);
                }
            }
            Op::CopyRest => {
                let k = r.u();
                let (source, keys) = (self.vm.acc, self.reg(base, k));
                self.vm.acc = ctri!(self.copy_rest(source, keys), start);
            }
            Op::CallSpread | Op::NewSpread => {
                let callee = r.u();
                let recv = (op == Op::CallSpread).then(|| r.u());
                let array = r.u();
                let flags = if op == Op::CallSpread { r.u() } else { 0 };
                let at = (u, fi, start as u32, r.pc as u32);
                match ctri!(
                    self.op_call_spread(op, base, callee, recv, array, flags, at),
                    start
                ) {
                    SpreadCall::Value(v) => self.vm.acc = v,
                    SpreadCall::Frame => return Ok(Flow::Frames),
                }
            }
            Op::ForInNext => {
                let x = r.u();
                let it = self.reg(base, x);
                self.vm.acc = ctri!(self.for_in_next(it), start);
            }
            _ => {}
        }
        Ok(Flow::Next)
    }
}
