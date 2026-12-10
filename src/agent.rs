//! An agent and its handles (docs/design.md sections 1.4 and 1.5).
//!
//! An agent owns one heap. Code that holds engine values does so through
//! handles the collector knows:
//!
//! - a [`Scope`] owns a frame of the agent's handle stack, and a
//!   [`Local`] is an index into it, `Copy`, valid while its scope lives
//!   (the borrow checker ties the two), scanned by every collection;
//! - a [`Global`] is a strong entry of the agent's root table, held by
//!   Rust structures across scopes, and a [`Weak`] the same without
//!   keeping its target. Both carry the cell's generation and the
//!   agent's id, and check both on every use, in release builds too: a
//!   stale or foreign handle panics rather than read the wrong cell.
//!
//! Anything that may collect takes the scope by `&mut`, and values are
//! read out of it only as handles or plain data, so no unrooted value
//! survives a collection.
//!
//! The scope's operations on objects are the standard's internal methods
//! ([`crate::object`]); `[[Get]]` and `[[Set]]` hand an accessor back to
//! the caller to call rather than run script themselves.

use std::marker::PhantomData;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::heap::{Heap, HeapStats, ObjectCell, StringCell, SymbolCell};
use crate::object::{Descriptor, Got, ObjectKind, OwnProperty, SetOutcome, same_value};
use crate::string::PropertyKey;
use crate::value::{RefKind, Value};

static NEXT_AGENT: AtomicU32 = AtomicU32::new(1);

/// How an agent is set up.
#[derive(Debug, Clone, Copy)]
pub struct AgentOptions {
    /// The bytes the heap may hold; an allocation past it collects first,
    /// and fails with [`OutOfMemory`] if that does not make room.
    pub heap_limit: usize,
    /// Whether its realms' global objects have `SharedArrayBuffer`, as a
    /// cross-origin isolated page's has; off, as on any other page.
    pub shared_memory: bool,
    /// For a browser's agent (J5.2b): the web platform's `DOMException`,
    /// `atob` and `btoa` on its realms' global objects, their messages
    /// naming this interface (`Window`, a worker's global scope's). Off
    /// (`None`): ECMAScript's globals alone.
    pub web_platform: Option<&'static str>,
}

impl Default for AgentOptions {
    fn default() -> AgentOptions {
        AgentOptions {
            heap_limit: 256 << 20,
            shared_memory: false,
            web_platform: None,
        }
    }
}

/// The local time zone `Date` works in, as the embedder gives it (see
/// [`Agent::set_time_zone`]); without one, UTC.
pub trait TimeZone {
    /// The offset of local time from UTC at the time value `t`
    /// (milliseconds since 1970 began, UTC), in milliseconds: -14,400,000
    /// for New York in summer.
    fn offset(&self, t: f64) -> f64;
    /// The zone's name at `t`, as `Date`'s `toString` writes it:
    /// "Eastern Daylight Time".
    fn name(&self, t: f64) -> String;
}

/// The heap limit was reached (script sees a `RangeError`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfMemory;

impl std::fmt::Display for OutOfMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RangeError: Out of memory")
    }
}

impl std::error::Error for OutOfMemory {}

/// The heap grows by this factor between collections.
const GROWTH: f64 = 1.5;
/// No collection before the heap reaches this.
const FIRST_COLLECTION: usize = 1 << 20;

struct RootEntry {
    value: Value,
    strong: bool,
}

/// An agent: one heap, one thread.
pub struct Agent {
    id: u32,
    pub(crate) heap: Heap,
    handles: Vec<Value>,
    roots: Vec<Option<RootEntry>>,
    free_roots: Vec<u32>,
    limit: usize,
    next_collection: usize,
    /// While collections are held ([`Scope::holding_collection`]): the
    /// heap's size past which one runs anyway.
    pub(crate) held_until: Option<usize>,
    /// Collect at every `stress`-th allocation (0: by the heap's growth
    /// alone; 1, every allocation: the `gc-stress` feature, or a test).
    stress: u32,
    /// The allocations since the last stress collection.
    stress_count: u32,
    /// The interpreter's state: its frames, registers and realm.
    pub(crate) vm: crate::interp::Vm,
    /// [`AgentOptions::shared_memory`].
    pub(crate) shared_memory: bool,
    /// [`AgentOptions::web_platform`].
    pub(crate) web_platform: Option<&'static str>,
    /// The bytes of the thread's stack its runs may use
    /// ([`Agent::set_stack_limit`]); none: the re-entry count alone.
    stack_limit: Option<usize>,
    /// Where the embedder last entered the agent ([`Agent::scope`]): the
    /// stack's address the limit is measured from (0: not yet).
    stack_base: usize,
    /// The exception last thrown and where (its unit, function and pc):
    /// the embedder's report of an uncaught one places it as the
    /// reference browser does, at its `throw` (J5.2h). `HOLE` for none.
    pub(crate) thrown: (Value, u32, u32, u32),
}

impl Agent {
    pub fn new(options: AgentOptions) -> Agent {
        Agent {
            id: NEXT_AGENT.fetch_add(1, Ordering::Relaxed),
            heap: Heap::new(),
            handles: Vec::new(),
            roots: Vec::new(),
            free_roots: Vec::new(),
            limit: options.heap_limit,
            next_collection: FIRST_COLLECTION,
            held_until: None,
            stress: u32::from(cfg!(feature = "gc-stress")),
            stress_count: 0,
            vm: crate::interp::Vm::default(),
            shared_memory: options.shared_memory,
            web_platform: options.web_platform,
            stack_limit: None,
            stack_base: 0,
            thrown: (Value::HOLE, 0, 0, 0),
        }
    }

    pub(crate) fn handles_len(&self) -> usize {
        self.handles.len()
    }

    pub(crate) fn truncate_handles(&mut self, len: usize) {
        self.handles.truncate(len);
    }

    /// The agent's id, which its long-lived handles carry.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Collects at every allocation from now on (as `gc-stress` builds
    /// always do), so that a rooting bug fails the first test reaching it.
    pub fn set_stress(&mut self, stress: bool) {
        self.set_stress_every(u32::from(stress));
    }

    /// Collects at every `n`-th allocation from now on (0: only as the
    /// heap grows): a stride over 1 keeps most of the stress's reach at a
    /// fraction of its cost (the `silverjs_gc` fuzz target).
    pub fn set_stress_every(&mut self, n: u32) {
        self.stress = n;
        self.stress_count = 0;
    }

    /// Sets the bytes the heap may hold from now on (J5.2g: a
    /// browser's agent grows and shrinks its limit as its realms come and
    /// go). An allocation past it collects first and fails if that does
    /// not make room; what the heap holds already stays.
    pub fn set_heap_limit(&mut self, bytes: usize) {
        self.limit = bytes;
    }

    /// The bytes the heap may hold.
    pub fn heap_limit(&self) -> usize {
        self.limit
    }

    /// Sets how many bytes of the thread's stack the agent's runs may
    /// use, measured from where the embedder entered it
    /// ([`Agent::scope`]): native code starting a nested run (a getter, a
    /// callback, an `eval`) past it throws the `RangeError` a run too deep
    /// throws, "Maximum call stack size exceeded", which the script may
    /// catch. `None`: the nested runs' count alone bounds them. Script
    /// calling script never uses the thread's stack.
    pub fn set_stack_limit(&mut self, bytes: Option<usize>) {
        self.stack_limit = bytes;
    }

    /// Whether native code may start one more nested run: within the
    /// count and the stack limit.
    #[inline]
    pub(crate) fn reentry_refused(&self) -> bool {
        self.vm.reentry >= crate::interp::MAX_REENTRY
            || (self.stack_limit.is_some() && self.stack_spent())
    }

    /// Whether the stack used since the embedder entered is past the
    /// limit.
    #[inline(never)]
    fn stack_spent(&self) -> bool {
        match self.stack_limit {
            Some(limit) if self.stack_base != 0 => {
                stack_address().abs_diff(self.stack_base) > limit
            }
            _ => false,
        }
    }

    /// Seeds `Math.random` (otherwise seeded from the clock at its first
    /// call), so that a run can be repeated.
    pub fn set_random_seed(&mut self, seed: u64) {
        self.vm.random = crate::builtins::random_state(seed);
    }

    /// Runs `f` with a scope of its own; its locals are dropped after.
    pub fn scope<R>(&mut self, f: impl FnOnce(&mut Scope<'_>) -> R) -> R {
        self.stack_base = stack_address();
        let base = self.handles.len();
        let mut scope = Scope { agent: self };
        let result = f(&mut scope);
        self.handles.truncate(base);
        result
    }

    /// A collection now: the roots are the handle stack and the strong
    /// entries of the root table. It collects the shapes too.
    pub fn collect(&mut self) {
        self.collect_roots(true);
    }

    /// A collection; `full`: the shapes' too, else as the heap's growth
    /// asks for them (J6a).
    fn collect_roots(&mut self, full: bool) {
        let strong = self
            .roots
            .iter()
            .flatten()
            .filter(|r| r.strong)
            .map(|r| r.value);
        let roots: Vec<Value> = self
            .handles
            .iter()
            .copied()
            .chain(strong)
            .chain(self.vm.roots())
            .chain(std::iter::once(self.thrown.0))
            .collect();
        if full {
            self.heap.collect(roots);
        } else {
            self.heap.collect_grown(roots);
        }
        // The units nothing refers to any more (the cells left are the
        // live ones).
        self.vm.installs = 0;
        self.drop_dead_units();
        self.sweep_feedback();
        // The registries whose targets died: a cleanup job each.
        for i in std::mem::take(&mut self.heap.finalized) {
            let table = Value::reference(crate::value::RefKind::Internal, i);
            self.heap.with_internal(i, |cell| {
                if let crate::internal::InternalCell::Table(t) = cell {
                    t.cleanup_queued = true;
                }
            });
            self.vm
                .jobs
                .push_back(crate::builtins::promise::Job::Cleanup { table });
        }
        self.next_collection = ((self.heap.bytes() as f64 * GROWTH) as usize).max(FIRST_COLLECTION);
        // Past the deadline, the next step asks (Agent::set_deadline).
        if self.vm.past_deadline() {
            self.vm.steps = 1;
        }
    }

    /// The heap's statistics, read in constant time: counts the arenas
    /// keep as cells come and go, never a walk of the heap.
    pub fn heap_stats(&self) -> HeapStats {
        let mut stats = self.heap.stats();
        stats.committed += self.vm.stack.capacity() * 8 + self.handles.capacity() * 8;
        stats
    }

    /// Makes room for `bytes` more: a collection when the heap has grown
    /// enough since the last (or at every n-th allocation, under stress),
    /// and the limit.
    pub(crate) fn reserve(&mut self, bytes: usize) -> Result<(), OutOfMemory> {
        let wanted = self.heap.bytes() + bytes;
        let stressed = self.stress > 0 && {
            self.stress_count += 1;
            self.stress_count >= self.stress
        };
        // Held, the heap's growth collects only past the hold's budget,
        // which ends the hold (J5.7c).
        let past_hold = self.held_until.is_some_and(|until| wanted > until);
        if past_hold {
            self.held_until = None;
        }
        let grown = wanted > self.next_collection && self.held_until.is_none();
        if stressed || grown || wanted > self.limit {
            self.stress_count = 0;
            // Under stress or at the limit, everything; for growth, the
            // shapes as they have grown.
            self.collect_roots(stressed || wanted > self.limit);
            // The next collection waits for growth past this request too:
            // a request over half the live heap must not collect again
            // at every allocation.
            let after = self.heap.bytes() + bytes;
            self.next_collection = self.next_collection.max((after as f64 * GROWTH) as usize);
        }
        if self.heap.bytes() + bytes > self.limit {
            return Err(OutOfMemory);
        }
        Ok(())
    }

    /// The generation of the cell `value` names (0 for non-references).
    fn generation_of(&self, value: Value) -> Option<u32> {
        match value.as_reference() {
            None => Some(0),
            Some((RefKind::Object, i)) => self.heap.objects.generation(i),
            Some((RefKind::String, i)) => self.heap.strings.generation(i),
            Some((RefKind::Symbol, i)) => self.heap.symbols.generation(i),
            Some((RefKind::Internal, i)) => self.heap.internals.generation(i),
            Some(_) => None,
        }
    }

    fn add_root(&mut self, value: Value, strong: bool) -> u32 {
        let entry = Some(RootEntry { value, strong });
        match self.free_roots.pop() {
            Some(slot) => {
                if let Some(e) = self.roots.get_mut(slot as usize) {
                    *e = entry;
                }
                slot
            }
            None => {
                self.roots.push(entry);
                u32::try_from(self.roots.len() - 1).unwrap_or(u32::MAX)
            }
        }
    }

    /// The root entry a long-lived handle names, checked: its agent, and
    /// that the entry is still there. A failure is a bug of the
    /// embedder's (a handle used in the wrong agent, or after its
    /// release), and panics.
    fn root(&self, agent: u32, slot: u32) -> &RootEntry {
        assert_eq!(
            agent, self.id,
            "a handle of agent {agent} used in agent {}",
            self.id
        );
        match self.roots.get(slot as usize) {
            Some(Some(entry)) => entry,
            _ => panic!("a released handle used"),
        }
    }
}

/// How a script run ended.
#[derive(Clone, Copy)]
pub enum Outcome<'s> {
    /// It completed: its completion value.
    Value(Local<'s>),
    /// It threw this value, which nothing caught.
    Threw(Local<'s>),
    /// The interrupt hook stopped it.
    Terminated,
}

/// A frame of the handle stack, and the way into the agent while it
/// lives.
pub struct Scope<'a> {
    agent: &'a mut Agent,
}

/// A handle to a value, valid while its scope lives.
pub struct Local<'s> {
    index: u32,
    _scope: PhantomData<&'s ()>,
}

impl Clone for Local<'_> {
    fn clone(&self) -> Self {
        *self
    }
}

impl Copy for Local<'_> {}

/// A strong handle held across scopes; released with
/// [`Scope::release`].
pub struct Global {
    agent: u32,
    slot: u32,
    generation: u32,
}

impl Global {
    /// A second handle to the same entry, for testing that a released
    /// one is refused (the API never makes one).
    #[cfg(test)]
    pub(crate) fn clone_for_test(&self) -> Global {
        Global {
            agent: self.agent,
            slot: self.slot,
            generation: self.generation,
        }
    }
}

/// A handle that does not keep its target alive.
pub struct Weak {
    agent: u32,
    slot: u32,
    generation: u32,
}

/// A property as its object holds it, its values as locals.
#[derive(Clone, Copy)]
pub enum Property<'s> {
    Data {
        value: Local<'s>,
        writable: bool,
        enumerable: bool,
        configurable: bool,
    },
    Accessor {
        get: Local<'s>,
        set: Local<'s>,
        enumerable: bool,
        configurable: bool,
    },
}

/// A Property Descriptor for [`Scope::define_property`]: any field may
/// be absent.
#[derive(Clone, Copy, Default)]
pub struct PropertyDescriptor<'l> {
    pub value: Option<Local<'l>>,
    pub get: Option<Local<'l>>,
    pub set: Option<Local<'l>>,
    pub writable: Option<bool>,
    pub enumerable: Option<bool>,
    pub configurable: Option<bool>,
}

impl<'l> PropertyDescriptor<'l> {
    /// A data property writable, enumerable and configurable.
    pub fn data(value: Local<'l>) -> PropertyDescriptor<'l> {
        PropertyDescriptor {
            value: Some(value),
            writable: Some(true),
            enumerable: Some(true),
            configurable: Some(true),
            ..PropertyDescriptor::default()
        }
    }
}

/// What [`Scope::get`] found.
#[derive(Clone, Copy)]
pub enum GetResult<'s> {
    Value(Local<'s>),
    /// An accessor: call this getter (undefined: the result is
    /// undefined) with the object as `this`.
    Getter(Local<'s>),
}

/// What [`Scope::set`] did.
#[derive(Clone, Copy)]
pub enum SetResult<'s> {
    /// Done; false where strict code throws.
    Done(bool),
    /// An accessor: call this setter with the object as `this`.
    Setter(Local<'s>),
}

impl<'a> Scope<'a> {
    /// A scope over `agent` whose locals the caller drops (a native's
    /// call).
    pub(crate) fn over(agent: &'a mut Agent) -> Scope<'a> {
        Scope { agent }
    }

    pub(crate) fn agent_mut(&mut self) -> &mut Agent {
        self.agent
    }

    pub(crate) fn agent_ref(&self) -> &Agent {
        self.agent
    }

    /// A local for a raw value.
    pub(crate) fn local_of(&mut self, value: Value) -> Local<'a> {
        self.local(value)
    }

    /// The raw value of a local.
    pub(crate) fn value_of(&self, local: Local<'_>) -> Value {
        self.value(local)
    }

    /// The agent's id.
    pub fn agent_id(&self) -> u32 {
        self.agent.id
    }

    /// Runs `f` in a scope nested in this one: its locals are dropped
    /// when it returns, and the ones of this scope stay valid in it.
    pub fn nested<R>(&mut self, f: impl FnOnce(&mut Scope<'_>) -> R) -> R {
        let base = self.agent.handles.len();
        let mut inner = Scope {
            agent: &mut *self.agent,
        };
        let result = f(&mut inner);
        self.agent.handles.truncate(base);
        result
    }

    /// The same, keeping the one local `f` returns: it is moved out into
    /// this scope.
    pub fn escape(&mut self, f: impl for<'b> FnOnce(&mut Scope<'b>) -> Local<'b>) -> Local<'a> {
        let base = self.agent.handles.len();
        let mut inner = Scope {
            agent: &mut *self.agent,
        };
        let kept = f(&mut inner);
        let value = inner.value(kept);
        self.agent.handles.truncate(base);
        self.local(value)
    }

    /// A local for `value`, pushed on the handle stack.
    fn local(&mut self, value: Value) -> Local<'a> {
        self.agent.handles.push(value);
        Local {
            index: u32::try_from(self.agent.handles.len() - 1).unwrap_or(u32::MAX),
            _scope: PhantomData,
        }
    }

    /// The value a local holds. Under `gc-stress` the local is checked to
    /// name a live cell, so that a rooting bug fails where it is.
    fn value(&self, local: Local<'_>) -> Value {
        let value = self
            .agent
            .handles
            .get(local.index as usize)
            .copied()
            .unwrap_or(Value::UNDEFINED);
        if cfg!(feature = "gc-stress") {
            assert!(
                self.agent.heap.is_live(value),
                "gc-stress: a local names a dead cell"
            );
        }
        value
    }

    pub fn undefined(&mut self) -> Local<'a> {
        self.local(Value::UNDEFINED)
    }

    pub fn number(&mut self, n: f64) -> Local<'a> {
        self.local(Value::number(n))
    }

    /// `true` or `false`.
    pub fn boolean(&mut self, b: bool) -> Local<'a> {
        self.local(if b { Value::TRUE } else { Value::FALSE })
    }

    /// `null`.
    pub fn null(&mut self) -> Local<'a> {
        self.local(Value::NULL)
    }

    /// The boolean a local holds, if it holds one.
    pub fn as_bool(&self, local: Local<'_>) -> Option<bool> {
        self.value(local).as_bool()
    }

    /// Whether a local holds `null`.
    pub fn is_null(&self, local: Local<'_>) -> bool {
        self.value(local).is_null()
    }

    /// Whether a local holds `undefined`.
    pub fn is_undefined(&self, local: Local<'_>) -> bool {
        self.value(local).is_undefined()
    }

    /// ToBoolean (ECMA-262 section 7.1.2), which runs no script.
    pub fn to_boolean(&self, local: Local<'_>) -> bool {
        self.agent.to_boolean(self.value(local))
    }

    /// The number a local holds, if it holds one.
    pub fn as_number(&self, local: Local<'_>) -> Option<f64> {
        self.value(local).as_number()
    }

    /// Whether two locals hold the same value (the same cell, for
    /// references).
    pub fn same(&self, a: Local<'_>, b: Local<'_>) -> bool {
        self.value(a) == self.value(b)
    }

    /// A string of `text`.
    pub fn string(&mut self, text: &str) -> Result<Local<'a>, OutOfMemory> {
        self.alloc_string(StringCell::from_str(text))
    }

    /// A BigInt of `n` (J5.6c: a WebAssembly `i64`'s value).
    pub fn bigint_from_i64(&mut self, n: i64) -> Result<Local<'a>, OutOfMemory> {
        let b = crate::bigint::BigInt::from_i64(n);
        self.agent.reserve(64 + b.bytes())?;
        let (index, _) = self.agent.heap.bigints.alloc(b);
        Ok(self.local(Value::reference(RefKind::BigInt, index)))
    }

    /// The value of a BigInt a local holds, if it is one that fits in 64
    /// signed bits; `None` for any other value.
    pub fn bigint_to_i64(&self, local: Local<'_>) -> Option<i64> {
        self.agent.bigint_of(self.value(local))?.to_i64()
    }

    /// Whether a local holds a BigInt.
    pub fn is_bigint(&self, local: Local<'_>) -> bool {
        self.agent.is_bigint(self.value(local))
    }

    /// A string of UTF-16 `units`, lone surrogates and all.
    pub fn string_from_units(&mut self, units: &[u16]) -> Result<Local<'a>, OutOfMemory> {
        self.alloc_string(StringCell::from_units(units))
    }

    fn alloc_string(&mut self, cell: StringCell) -> Result<Local<'a>, OutOfMemory> {
        self.agent.reserve(cell.owned_bytes() + 48)?;
        let (index, _) = self.agent.heap.strings.alloc(cell);
        Ok(self.local(Value::reference(RefKind::String, index)))
    }

    /// A string's text (a lone surrogate replaced), if the local holds a
    /// string.
    pub fn string_text(&self, local: Local<'_>) -> Option<String> {
        let index = self.value(local).as_string()?;
        Some(self.agent.heap.strings.get(index)?.to_text())
    }

    /// The concatenation of two strings.
    pub fn concat(&mut self, a: Local<'_>, b: Local<'_>) -> Result<Option<Local<'a>>, OutOfMemory> {
        let (Some(x), Some(y)) = (self.value(a).as_string(), self.value(b).as_string()) else {
            return Ok(None);
        };
        let Some((cell, buffer)) = self.agent.heap.concat_cells(x, y) else {
            return Ok(None);
        };
        self.agent.reserve(cell.owned_bytes() + 48)?;
        let (index, _) = self.agent.heap.strings.alloc(cell);
        if let Some(buffer) = buffer {
            self.agent.heap.own_buffer(&buffer, index);
        }
        Ok(Some(self.local(Value::reference(RefKind::String, index))))
    }

    /// SameValue (section 7.2.10): strings by their units, numbers by
    /// value with NaN equal to itself and the zeros apart, the rest by
    /// identity.
    pub fn same_value(&self, a: Local<'_>, b: Local<'_>) -> bool {
        same_value(&self.agent.heap, self.value(a), self.value(b))
    }

    /// A new symbol with `description`.
    pub fn symbol(&mut self, description: Option<&str>) -> Result<Local<'a>, OutOfMemory> {
        let description = match description {
            Some(text) => {
                let s = self.string(text)?;
                self.value(s)
            }
            None => Value::UNDEFINED,
        };
        self.agent.reserve(32)?;
        let (index, _) = self.agent.heap.symbols.alloc(SymbolCell::new(description));
        Ok(self.local(Value::reference(RefKind::Symbol, index)))
    }

    /// The key a name makes: an array index or an atom.
    pub fn key(&mut self, name: &str) -> PropertyKey {
        let units: Vec<u16> = name.encode_utf16().collect();
        self.agent.heap.atoms.key(&units)
    }

    /// The key a string or symbol held by `local` makes (ToPropertyKey
    /// for those; other values need ToString, J2.5's).
    pub fn key_of(&mut self, local: Local<'_>) -> Option<PropertyKey> {
        let value = self.value(local);
        match value.as_reference() {
            Some((RefKind::Symbol, i)) => Some(PropertyKey::Symbol(i)),
            Some((RefKind::String, i)) => {
                let units = self.agent.heap.strings.get(i)?.to_units();
                Some(self.agent.heap.atoms.key(&units))
            }
            _ => None,
        }
    }

    /// A key's text, for a name or an index (`None` for a symbol).
    pub fn key_text(&self, key: PropertyKey) -> Option<String> {
        match key {
            PropertyKey::Index(i) => Some(i.to_string()),
            PropertyKey::Atom(a) => Some(String::from_utf16_lossy(self.agent.heap.atoms.units(a))),
            PropertyKey::Symbol(_) => None,
        }
    }

    /// A plain object with prototype `proto` (`None` for null).
    pub fn object(&mut self, proto: Option<Local<'_>>) -> Result<Local<'a>, OutOfMemory> {
        self.alloc_object(proto, ObjectKind::Ordinary)
    }

    /// An empty array with prototype `proto`.
    pub fn array(&mut self, proto: Option<Local<'_>>) -> Result<Local<'a>, OutOfMemory> {
        self.alloc_object(proto, ObjectKind::Array)
    }

    fn alloc_object(
        &mut self,
        proto: Option<Local<'_>>,
        kind: ObjectKind,
    ) -> Result<Local<'a>, OutOfMemory> {
        let proto = proto.map_or(Value::NULL, |p| self.value(p));
        self.agent.reserve(64)?;
        let (index, _) = self.agent.heap.objects.alloc(ObjectCell::new(proto, kind));
        Ok(self.local(Value::reference(RefKind::Object, index)))
    }

    /// Whether the local holds an object.
    pub fn is_object(&self, local: Local<'_>) -> bool {
        self.value(local).as_object().is_some()
    }

    fn object_index(&self, local: Local<'_>) -> Option<u32> {
        self.value(local).as_object()
    }

    /// `[[GetOwnProperty]]`.
    pub fn get_own_property(
        &mut self,
        object: Local<'_>,
        key: PropertyKey,
    ) -> Option<Property<'a>> {
        let o = self.object_index(object)?;
        let mut p = self.agent.heap.get_own_property(o, key)?;
        // A BigInt element's value, which the heap leaves to the agent.
        if let OwnProperty::Data { value, .. } = &mut p
            && let Some(Some(i)) = self.agent.heap.typed_key(o, key)
            && self.agent.elem_of(o).is_bigint()
        {
            *value = self.agent.element(o, i).ok()?;
        }
        Some(match p {
            OwnProperty::Data {
                value,
                writable,
                enumerable,
                configurable,
            } => Property::Data {
                value: self.local(value),
                writable,
                enumerable,
                configurable,
            },
            OwnProperty::Accessor {
                get,
                set,
                enumerable,
                configurable,
            } => Property::Accessor {
                get: self.local(get),
                set: self.local(set),
                enumerable,
                configurable,
            },
        })
    }

    /// `[[DefineOwnProperty]]`: false where the standard refuses.
    pub fn define_property(
        &mut self,
        object: Local<'_>,
        key: PropertyKey,
        desc: PropertyDescriptor<'_>,
    ) -> bool {
        let Some(o) = self.object_index(object) else {
            return false;
        };
        let desc = Descriptor {
            value: desc.value.map(|l| self.value(l)),
            get: desc.get.map(|l| self.value(l)),
            set: desc.set.map(|l| self.value(l)),
            writable: desc.writable,
            enumerable: desc.enumerable,
            configurable: desc.configurable,
        };
        self.agent.heap.define_own_property(o, key, desc)
    }

    /// `[[Get]]` with the object as receiver: a value, or a getter for the
    /// caller to call.
    pub fn get(&mut self, object: Local<'_>, key: PropertyKey) -> Option<GetResult<'a>> {
        let o = self.object_index(object)?;
        Some(match self.agent.heap.get(o, key) {
            Got::Value(v) => GetResult::Value(self.local(v)),
            Got::Getter(g) => GetResult::Getter(self.local(g)),
            // A proxy's [[Get]] runs script: not an ordinary read (J5).
            Got::Proxy(_) => return None,
            Got::Element(o, i) => {
                let v = self.agent.element(o, i).ok()?;
                GetResult::Value(self.local(v))
            }
        })
    }

    /// `[[Set]]` with the object as receiver: done (false where strict
    /// code throws), or a setter for the caller to call.
    pub fn set(
        &mut self,
        object: Local<'_>,
        key: PropertyKey,
        value: Local<'_>,
    ) -> Option<SetResult<'a>> {
        let o = self.object_index(object)?;
        let receiver = self.value(object);
        let value = self.value(value);
        Some(match self.agent.heap.set(o, key, value, receiver) {
            SetOutcome::Done(done) => SetResult::Done(done),
            SetOutcome::Setter(s) => SetResult::Setter(self.local(s)),
            SetOutcome::Proxy(_) | SetOutcome::Receiver(_) | SetOutcome::Typed(_) => return None,
        })
    }

    /// `[[HasProperty]]`.
    pub fn has_property(&self, object: Local<'_>, key: PropertyKey) -> bool {
        self.object_index(object)
            .is_some_and(|o| self.agent.heap.has_property(o, key))
    }

    /// `[[Delete]]`: false for a non-configurable property.
    pub fn delete(&mut self, object: Local<'_>, key: PropertyKey) -> bool {
        self.object_index(object)
            .is_some_and(|o| self.agent.heap.delete(o, key))
    }

    /// `[[OwnPropertyKeys]]`.
    pub fn own_keys(&self, object: Local<'_>) -> Vec<PropertyKey> {
        self.object_index(object)
            .map(|o| self.agent.heap.own_keys(o))
            .unwrap_or_default()
    }

    /// `[[GetPrototypeOf]]`.
    pub fn proto(&mut self, object: Local<'_>) -> Option<Local<'a>> {
        let o = self.object_index(object)?;
        let proto = self.agent.heap.get_prototype_of(o);
        Some(self.local(proto))
    }

    /// `[[SetPrototypeOf]]` (`None` for null): false where refused.
    pub fn set_proto(&mut self, object: Local<'_>, proto: Option<Local<'_>>) -> bool {
        let proto = proto.map_or(Value::NULL, |p| self.value(p));
        self.object_index(object)
            .is_some_and(|o| self.agent.heap.set_prototype_of(o, proto))
    }

    /// `[[PreventExtensions]]`.
    pub fn prevent_extensions(&mut self, object: Local<'_>) -> bool {
        self.object_index(object)
            .is_some_and(|o| self.agent.heap.prevent_extensions(o))
    }

    /// `[[IsExtensible]]`.
    pub fn is_extensible(&self, object: Local<'_>) -> bool {
        self.object_index(object)
            .is_some_and(|o| self.agent.heap.is_extensible(o))
    }

    /// A strong handle to the local's value, valid across scopes until
    /// released.
    pub fn global(&mut self, local: Local<'_>) -> Global {
        let value = self.value(local);
        let generation = self.agent.generation_of(value).unwrap_or(0);
        let slot = self.agent.add_root(value, true);
        Global {
            agent: self.agent.id,
            slot,
            generation,
        }
    }

    /// The value a global holds, as a local. Panics if the global is of
    /// another agent or its cell is not the one it was made for.
    pub fn get_global(&mut self, global: &Global) -> Local<'a> {
        let value = self.agent.root(global.agent, global.slot).value;
        assert_eq!(
            self.agent.generation_of(value),
            Some(global.generation),
            "a stale handle used"
        );
        self.local(value)
    }

    /// Releases a global: its value may be collected.
    pub fn release(&mut self, global: Global) {
        self.agent.root(global.agent, global.slot);
        if let Some(entry) = self.agent.roots.get_mut(global.slot as usize) {
            *entry = None;
        }
        self.agent.free_roots.push(global.slot);
    }

    /// A weak handle to the local's value.
    pub fn weak(&mut self, local: Local<'_>) -> Weak {
        let value = self.value(local);
        let generation = self.agent.generation_of(value).unwrap_or(0);
        let slot = self.agent.add_root(value, false);
        Weak {
            agent: self.agent.id,
            slot,
            generation,
        }
    }

    /// A weak handle's target if it still lives, as a local; `None` once
    /// it has died. Panics if the handle is of another agent.
    pub fn get_weak(&mut self, weak: &Weak) -> Option<Local<'a>> {
        let value = self.agent.root(weak.agent, weak.slot).value;
        if self.agent.generation_of(value) != Some(weak.generation) {
            return None;
        }
        Some(self.local(value))
    }

    /// Releases a weak handle's entry.
    pub fn release_weak(&mut self, weak: Weak) {
        self.agent.root(weak.agent, weak.slot);
        if let Some(entry) = self.agent.roots.get_mut(weak.slot as usize) {
            *entry = None;
        }
        self.agent.free_roots.push(weak.slot);
    }

    /// A collection now.
    pub fn collect(&mut self) {
        self.agent.collect();
    }

    /// Runs `f` with the heap's collections held (J5.7c): what `f` makes,
    /// a realm's bindings set up, say, is mostly kept, and collecting
    /// while it grows marks it over and over. The hold has a budget, the
    /// lead's condition (2026-12-08): once the heap is `cap` bytes past
    /// its size as the hold began, a collection runs anyway and the rest
    /// of `f` runs at the usual pace, so that no code run in a hold can
    /// grow the heap without bound. The heap's limit is held to as ever.
    /// Holds nest, an inner one within its outer's budget.
    pub fn holding_collection<R>(&mut self, cap: usize, f: impl FnOnce(&mut Scope<'a>) -> R) -> R {
        let outer = self.agent.held_until;
        let until = self.agent.heap.bytes().saturating_add(cap);
        self.agent.held_until = Some(outer.map_or(until, |o| o.min(until)));
        let out = f(self);
        // The outer hold goes on unless its budget is spent.
        let now = self.agent.heap.bytes();
        self.agent.held_until = outer.filter(|&o| now <= o);
        out
    }

    pub fn heap_stats(&self) -> HeapStats {
        self.agent.heap_stats()
    }

    /// What the agent's inline caches did so far (J6b).
    pub fn ic_stats(&self) -> crate::IcStats {
        self.agent.ic_stats()
    }

    /// Compiles `source` as a script and runs it in the agent's realm
    /// (made at the first run): its completion value, the value it threw,
    /// or its termination; or why it did not compile.
    pub fn run_script(
        &mut self,
        source: &str,
    ) -> Result<Outcome<'a>, crate::compiler::CompileError> {
        self.run_script_named(source, "")
    }

    /// The same, the script named by `url` in its stack frames.
    pub fn run_script_named(
        &mut self,
        source: &str,
        url: &str,
    ) -> Result<Outcome<'a>, crate::compiler::CompileError> {
        let unit = crate::compiler::compile(source, crate::parser::Goal::Script)?;
        let origin = crate::interp::Origin::Script(url.into());
        let completion = self.agent.run_compiled(unit, origin);
        // Then the jobs it queued, the script's value kept while they run.
        let completion = self.agent.after_script(completion);
        self.agent.vm.acc = Value::UNDEFINED;
        self.agent.vm.exception = Value::UNDEFINED;
        Ok(match completion {
            crate::interp::Completion::Normal(v) => Outcome::Value(self.local(v)),
            crate::interp::Completion::Threw(v) => Outcome::Threw(self.local(v)),
            crate::interp::Completion::Terminated => Outcome::Terminated,
        })
    }

    /// The value a local holds, for tests.
    #[cfg(test)]
    pub(crate) fn value_for_test(&self, local: Local<'_>) -> Value {
        self.value(local)
    }

    /// The realm's global object (the realm made if it was not).
    pub fn global_object(&mut self) -> Result<Local<'a>, OutOfMemory> {
        if self.agent.ensure_realm().is_err() {
            return Err(OutOfMemory);
        }
        let g = self.agent.realm().global;
        Ok(self.local(g))
    }
}

/// An address on the stack where this is called (the stack grows down
/// on every target this builds for; the difference of two is what is
/// read, either way).
#[inline(never)]
fn stack_address() -> usize {
    let marker = 0u8;
    std::hint::black_box(&marker) as *const u8 as usize
}
