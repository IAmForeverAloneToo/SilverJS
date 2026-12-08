//! The embedding API's running half (docs/design.md section 1.10):
//! natives written in Rust, and the operations that may run script
//! (`[[Get]]` calling a getter, calls, conversions), each giving back
//! what was thrown. SilverJS's own Test262 runner is built on this and
//! nothing private.

use std::rc::Rc;

use crate::agent::{Agent, Local, Scope};
use crate::interp::{Abrupt, ErrorType, Res};
use crate::string::PropertyKey;
use crate::value::Value;

/// How an operation that ran script ended abruptly.
#[derive(Clone, Copy)]
pub enum Thrown<'s> {
    /// It threw this value.
    Value(Local<'s>),
    /// The interrupt hook stopped it.
    Terminated,
}

/// How a classic script [`Scope::run_classic`] ran ended.
#[derive(Clone, Copy)]
pub enum Classic<'s> {
    /// It completed: its completion value.
    Value(Local<'s>),
    /// It threw this value, which nothing caught.
    Threw(Local<'s>),
    /// It did not parse: the `SyntaxError` (its stack its heading alone,
    /// as the reference browser's), and where the error is in the source,
    /// its line and its column in UTF-16 units, each from 1.
    Unparsed {
        error: Local<'s>,
        line: u32,
        column: u32,
    },
    /// The interrupt hook stopped it.
    Terminated,
}

/// A script compiled once, to run in any number of realms of any agents,
/// on any thread (J5.7a): an embedder's bindings, compiled as it starts
/// rather than at each realm it makes. Cloning it shares the code.
#[derive(Clone, Debug)]
pub struct Compiled(pub(crate) std::sync::Arc<crate::compiler::CompiledUnit>);

/// Why a source did not compile: its `SyntaxError`'s message, and where
/// in the source the error is, its line and its column in UTF-16 units,
/// each from 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileFailure {
    pub message: String,
    pub line: u32,
    pub column: u32,
}

impl Compiled {
    /// `source` compiled as a classic script.
    pub fn script(source: &str) -> Result<Compiled, CompileFailure> {
        Compiled::make(source, false)
    }

    /// `source` compiled as a classic script whose functions' text is
    /// native code's, as [`Scope::run_classic_native`] runs one.
    pub fn native(source: &str) -> Result<Compiled, CompileFailure> {
        Compiled::make(source, true)
    }

    fn make(source: &str, native_text: bool) -> Result<Compiled, CompileFailure> {
        match crate::compiler::compile(source, crate::parser::Goal::Script) {
            Ok(mut unit) => {
                unit.native_text = native_text;
                Ok(Compiled(std::sync::Arc::new(unit)))
            }
            Err(e) => {
                let (message, start) = failure_of(e);
                let (line, column) = place_of(source, start as usize);
                Err(CompileFailure {
                    message,
                    line,
                    column,
                })
            }
        }
    }
}

impl Compiled {
    /// Its bytes (J5.7b): what an embedder keeps to run it again without
    /// compiling it, in this build's format.
    pub fn to_bytes(&self) -> Vec<u8> {
        crate::compiler::unit_to_bytes(&self.0)
    }

    /// The script `bytes` hold (J5.7b), or why they are refused. Bytes are
    /// a trust boundary: every field is decoded within them and the whole
    /// unit checked as the interpreter needs it before any of it runs;
    /// bytes of another format are refused.
    pub fn from_bytes(bytes: &[u8]) -> Result<Compiled, String> {
        crate::compiler::unit_from_bytes(bytes).map(|unit| Compiled(std::sync::Arc::new(unit)))
    }
}

/// A compiled script is shared between threads.
const fn shared<T: Send + Sync>() {}
const _: () = shared::<Compiled>();

/// A compile error's message and the byte it is at.
fn failure_of(e: crate::compiler::CompileError) -> (String, u32) {
    match e {
        crate::compiler::CompileError::Syntax(s) => (s.message, s.start),
        other @ crate::compiler::CompileError::Unsupported { start, .. } => {
            (other.to_string(), start)
        }
    }
}

/// The line and column (from 1; the column in UTF-16 units) of byte
/// `at` of `source`, its line terminators ECMAScript's.
fn place_of(source: &str, at: usize) -> (u32, u32) {
    let (mut line, mut column) = (1u32, 1u32);
    let mut chars = source.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if i >= at {
            break;
        }
        match c {
            '\r' => {
                if chars.peek().is_some_and(|&(_, n)| n == '\n') {
                    chars.next();
                }
                line += 1;
                column = 1;
            }
            '\n' | '\u{2028}' | '\u{2029}' => {
                line += 1;
                column = 1;
            }
            c => column += c.len_utf16() as u32,
        }
    }
    (line, column)
}

/// What an operation that may run script gives back.
pub type JsResult<'s, T> = Result<T, Thrown<'s>>;

/// The error constructors an embedder may throw with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Error,
    TypeError,
    RangeError,
    ReferenceError,
    SyntaxError,
    EvalError,
    UriError,
}

impl ErrorKind {
    fn to_type(self) -> ErrorType {
        match self {
            ErrorKind::Error => ErrorType::Error,
            ErrorKind::TypeError => ErrorType::TypeError,
            ErrorKind::RangeError => ErrorType::RangeError,
            ErrorKind::ReferenceError => ErrorType::ReferenceError,
            ErrorKind::SyntaxError => ErrorType::SyntaxError,
            ErrorKind::EvalError => ErrorType::EvalError,
            ErrorKind::UriError => ErrorType::UriError,
        }
    }
}

/// A realm of an agent's, by its index there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RealmId(u32);

/// A native written by the embedder: given the scope of its call, its
/// `this` and its arguments; it returns a value or what it throws.
pub type HostFn =
    dyn for<'s> Fn(&mut Scope<'s>, Local<'s>, &[Local<'s>]) -> JsResult<'s, Local<'s>>;

/// A dynamic import's id, by which the embedder finishes it
/// ([`Scope::finish_import`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ImportId(u64);

/// A dynamic import the embedder is asked to load (`import()`'s
/// HostLoadImportedModule): what asked, and what it asked for.
pub struct ImportRequest<'s> {
    pub id: ImportId,
    /// The module whose code called `import()`; `None` for a script's.
    pub referrer: Option<Local<'s>>,
    /// The URL of the script or module whose code called it (empty for
    /// none).
    pub referrer_url: String,
    pub request: ModuleRequest,
}

/// The embedder's loader for `import()`: given each request, it fetches
/// what it names (now or later) and finishes it with
/// [`Scope::finish_import`]; what it throws rejects the import.
pub type ImportHook = dyn for<'s> Fn(&mut Scope<'s>, ImportRequest<'s>) -> JsResult<'s, ()>;

/// The embedder's filler of `import.meta`: given the module and its new
/// object (no prototype, no properties), it adds what the host gives
/// (a browser's `url` and `resolve`).
pub type ImportMetaHook = dyn for<'s> Fn(&mut Scope<'s>, Local<'s>, Local<'s>) -> JsResult<'s, ()>;

/// What the promise rejection tracker is told (HTML section 8.1.7.2,
/// HostPromiseRejectionTracker's operation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectionOperation {
    /// A promise was rejected with no handler.
    Reject,
    /// A handler was added to a promise rejected with none.
    Handle,
}

/// The embedder's promise rejection tracker (J5.2e): given each promise
/// rejected with no handler, and each that gets one later, for its
/// unhandled-rejection report.
pub type RejectionHook = dyn for<'s> Fn(&mut Scope<'s>, Local<'s>, RejectionOperation);

/// Calls the embedder's rejection tracker for `promise`.
pub(crate) fn call_rejection_hook(agent: &mut Agent, promise: Value, op: RejectionOperation) {
    let Some(hook) = agent.vm.module_host.rejection_hook.clone() else {
        return;
    };
    let base = agent.handles_len();
    {
        let mut scope = Scope::over(agent);
        let p = scope.local_of(promise);
        hook(&mut scope, p, op);
    }
    agent.truncate_handles(base);
}

/// Calls the embedder's import hook with request `id`.
pub(crate) fn call_import_hook(
    agent: &mut Agent,
    hook: &Rc<ImportHook>,
    id: u64,
    referrer: Value,
    referrer_url: String,
    request: ModuleRequest,
) -> Res<()> {
    let hook = Rc::clone(hook);
    let base = agent.handles_len();
    let result = {
        let mut scope = Scope::over(agent);
        let referrer = (!referrer.is_undefined()).then(|| scope.local_of(referrer));
        let r = hook(
            &mut scope,
            ImportRequest {
                id: ImportId(id),
                referrer,
                referrer_url,
                request,
            },
        );
        match r {
            Ok(()) => Ok(()),
            Err(Thrown::Value(e)) => Err((scope.value_of(e), Abrupt::Throw)),
            Err(Thrown::Terminated) => Err((Value::UNDEFINED, Abrupt::Terminate)),
        }
    };
    agent.truncate_handles(base);
    lower(agent, result)
}

/// Calls the embedder's `import.meta` hook for module `m`'s new object.
pub(crate) fn call_meta_hook(
    agent: &mut Agent,
    hook: &Rc<ImportMetaHook>,
    m: Value,
    meta: Value,
) -> Res<()> {
    let hook = Rc::clone(hook);
    let base = agent.handles_len();
    let result = {
        let mut scope = Scope::over(agent);
        let (m, meta) = (scope.local_of(m), scope.local_of(meta));
        match hook(&mut scope, m, meta) {
            Ok(()) => Ok(()),
            Err(Thrown::Value(e)) => Err((scope.value_of(e), Abrupt::Throw)),
            Err(Thrown::Terminated) => Err((Value::UNDEFINED, Abrupt::Terminate)),
        }
    };
    agent.truncate_handles(base);
    lower(agent, result)
}

/// A hook's outcome as the engine's: a thrown value made the exception.
fn lower(agent: &mut Agent, result: Result<(), (Value, Abrupt)>) -> Res<()> {
    match result {
        Ok(()) => Ok(()),
        Err((e, Abrupt::Throw)) => {
            agent.vm.exception = e;
            Err(Abrupt::Throw)
        }
        Err((_, a)) => Err(a),
    }
}

/// The embedder's natives, which the agent keeps: a native's id past
/// [`HOST_BASE`] names one.
pub(crate) struct Host {
    pub name: String,
    pub f: Rc<HostFn>,
}

/// The first id of the embedder's natives (the built-ins' are below).
pub(crate) const HOST_BASE: u32 = 0x4000_0000;

/// Calls the embedder's native `index`.
pub(crate) fn call_host(agent: &mut Agent, index: u32, this: Value, args: &[Value]) -> Res<Value> {
    let Some(f) = agent.vm.hosts.get(index as usize).map(|h| Rc::clone(&h.f)) else {
        return Err(agent.throw_error(ErrorType::TypeError, "Illegal invocation"));
    };
    let base = agent.handles_len();
    let result = {
        let mut scope = Scope::over(agent);
        let this = scope.local_of(this);
        let args: Vec<Local<'_>> = args.iter().map(|&v| scope.local_of(v)).collect();
        match f(&mut scope, this, &args) {
            Ok(v) => Ok(scope.value_of(v)),
            Err(Thrown::Value(e)) => {
                let e = scope.value_of(e);
                Err((e, Abrupt::Throw))
            }
            Err(Thrown::Terminated) => Err((Value::UNDEFINED, Abrupt::Terminate)),
        }
    };
    agent.truncate_handles(base);
    match result {
        Ok(v) => Ok(v),
        Err((e, Abrupt::Throw)) => {
            agent.vm.exception = e;
            Err(Abrupt::Throw)
        }
        Err((_, a)) => Err(a),
    }
}

impl<'a> Scope<'a> {
    /// What an abrupt `Res` comes to, for the embedder: the exception
    /// taken out of the agent into a local.
    fn thrown(&mut self, a: Abrupt) -> Thrown<'a> {
        match a {
            Abrupt::Throw => {
                let e = self.agent_mut().vm.exception;
                self.agent_mut().vm.exception = Value::UNDEFINED;
                Thrown::Value(self.local_of(e))
            }
            Abrupt::Terminate => Thrown::Terminated,
        }
    }

    fn lift<T>(&mut self, r: Res<T>) -> JsResult<'a, T> {
        r.map_err(|a| self.thrown(a))
    }

    /// The realm made if it was not, as every running operation needs.
    fn realm_ready(&mut self) -> JsResult<'a, ()> {
        let r = self.agent_mut().ensure_realm();
        self.lift(r)
    }

    /// A function running `f`, with `name` and `length`.
    pub fn native_function<F>(&mut self, name: &str, length: u32, f: F) -> JsResult<'a, Local<'a>>
    where
        F: for<'s> Fn(&mut Scope<'s>, Local<'s>, &[Local<'s>]) -> JsResult<'s, Local<'s>> + 'static,
    {
        self.realm_ready()?;
        let agent = self.agent_mut();
        let index = u32::try_from(agent.vm.hosts.len()).unwrap_or(u32::MAX);
        agent.vm.hosts.push(Host {
            name: name.to_owned(),
            f: Rc::new(f),
        });
        let made = agent.native_function(HOST_BASE + index, length, name);
        let v = self.lift(made)?;
        Ok(self.local_of(v))
    }

    /// A new error of `kind` with `message`, to throw.
    pub fn new_error(&mut self, kind: ErrorKind, message: &str) -> JsResult<'a, Local<'a>> {
        self.realm_ready()?;
        let made = self.agent_mut().make_error(kind.to_type(), message);
        let v = self.lift(made)?;
        Ok(self.local_of(v))
    }

    /// `[[Get]]` (GetV for a primitive), a getter called.
    pub fn get_property(&mut self, target: Local<'_>, key: PropertyKey) -> JsResult<'a, Local<'a>> {
        self.realm_ready()?;
        let t = self.value_of(target);
        let r = self.agent_mut().get_value(t, key);
        let v = self.lift(r)?;
        Ok(self.local_of(v))
    }

    /// `[[Set]]` as strict code does it, a setter called.
    pub fn set_property(
        &mut self,
        target: Local<'_>,
        key: PropertyKey,
        value: Local<'_>,
    ) -> JsResult<'a, ()> {
        self.realm_ready()?;
        let (t, v) = (self.value_of(target), self.value_of(value));
        let r = self.agent_mut().set_value(t, key, v, true);
        self.lift(r)
    }

    /// Calls `f` with `this` and `args`.
    pub fn call(
        &mut self,
        f: Local<'_>,
        this: Local<'_>,
        args: &[Local<'_>],
    ) -> JsResult<'a, Local<'a>> {
        self.realm_ready()?;
        let f = self.value_of(f);
        let this = self.value_of(this);
        let args: Vec<Value> = args.iter().map(|&a| self.value_of(a)).collect();
        let r = self.agent_mut().call_value(f, this, &args);
        let v = self.lift(r)?;
        Ok(self.local_of(v))
    }

    /// ToString, as Rust text (lone surrogates replaced).
    pub fn to_text(&mut self, v: Local<'_>) -> JsResult<'a, String> {
        self.realm_ready()?;
        let v = self.value_of(v);
        let r = self.agent_mut().text_units(v);
        let units = self.lift(r)?;
        Ok(String::from_utf16_lossy(&units))
    }

    /// A `DOMException` of `name` with `message`, as a native of a
    /// browser's throws one (`Err(Thrown::Value(e))`): its stack where it
    /// was made (J5.2b). The agent's realms have the constructor whether
    /// or not their global objects show it.
    pub fn new_dom_exception(&mut self, name: &str, message: &str) -> JsResult<'a, Local<'a>> {
        self.realm_ready()?;
        let r = self.agent_mut().new_dom_exception(name, message);
        let v = self.lift(r)?;
        Ok(self.local_of(v))
    }

    /// Runs `source` as a classic script named `url` (its stack frames'
    /// and its errors' URL), from Rust or from inside a native, and
    /// leaves the jobs it queues to the caller ([`Scope::run_jobs`]): a
    /// browser's script runs, then the microtask checkpoint follows. A
    /// source that does not parse comes back as its `SyntaxError` and
    /// where in the source the error is (J5.2c).
    pub fn run_classic(&mut self, source: &str, url: &str) -> Classic<'a> {
        self.run_classic_as(source, url, false)
    }

    /// Runs `source` as [`Scope::run_classic`] does, its functions' text
    /// native code's, `function name() { [native code] }` by each one's
    /// own name, its source not shown (J5.2i): an embedder's bindings,
    /// whose functions a page sees as the platform's, as in the reference
    /// browser.
    pub fn run_classic_native(&mut self, source: &str, url: &str) -> Classic<'a> {
        self.run_classic_as(source, url, true)
    }

    fn run_classic_as(&mut self, source: &str, url: &str, native_text: bool) -> Classic<'a> {
        if let Err(t) = self.realm_ready() {
            return match t {
                Thrown::Value(e) => Classic::Threw(e),
                Thrown::Terminated => Classic::Terminated,
            };
        }
        let unit = match crate::compiler::compile(source, crate::parser::Goal::Script) {
            Ok(mut unit) => {
                unit.native_text = native_text;
                unit
            }
            Err(e) => {
                let (message, start) = failure_of(e);
                let (line, column) = place_of(source, start as usize);
                let agent = self.agent_mut();
                let _ = agent.throw_error(ErrorType::SyntaxError, message);
                let e = std::mem::replace(&mut agent.vm.exception, Value::UNDEFINED);
                let error = self.local_of(e);
                return Classic::Unparsed {
                    error,
                    line,
                    column,
                };
            }
        };
        self.run_unit(std::sync::Arc::new(unit), url)
    }

    /// Runs `compiled` as a classic script of the current realm, named
    /// `url`, as [`Scope::run_classic`] runs one (J5.7a): no compiling, the
    /// code shared with every other realm that runs it.
    pub fn run_compiled(&mut self, compiled: &Compiled, url: &str) -> Classic<'a> {
        if let Err(t) = self.realm_ready() {
            return match t {
                Thrown::Value(e) => Classic::Threw(e),
                Thrown::Terminated => Classic::Terminated,
            };
        }
        self.run_unit(std::sync::Arc::clone(&compiled.0), url)
    }

    fn run_unit(
        &mut self,
        unit: std::sync::Arc<crate::compiler::CompiledUnit>,
        url: &str,
    ) -> Classic<'a> {
        let agent = self.agent_mut();
        if agent.reentry_refused() {
            let _ = agent.throw_error(
                ErrorType::RangeError,
                crate::interp::messages::STACK_OVERFLOW,
            );
            let e = std::mem::replace(&mut agent.vm.exception, Value::UNDEFINED);
            return Classic::Threw(self.local_of(e));
        }
        agent.vm.reentry += 1;
        let done = agent.run_compiled(unit, crate::interp::Origin::Script(url.into()));
        agent.vm.reentry -= 1;
        agent.vm.exception = Value::UNDEFINED;
        match done {
            crate::interp::Completion::Normal(v) => Classic::Value(self.local_of(v)),
            crate::interp::Completion::Threw(e) => Classic::Threw(self.local_of(e)),
            crate::interp::Completion::Terminated => Classic::Terminated,
        }
    }

    /// ToNumber (ECMA-262 section 7.1.4): an object's `valueOf` or
    /// `toString` may run, and what it throws comes back.
    pub fn to_number(&mut self, v: Local<'_>) -> JsResult<'a, f64> {
        self.realm_ready()?;
        let v = self.value_of(v);
        let r = self.agent_mut().number(v);
        self.lift(r)
    }

    /// DetachArrayBuffer (ECMA-262 section 25.1.3.5): `buffer`'s bytes
    /// let go and its views out of bounds, as a host detaches a buffer it
    /// transfers; false when `buffer` is no `ArrayBuffer`, or is one over
    /// an embedder's store, which its detach key keeps from a host's
    /// transfer.
    pub fn detach_array_buffer(&mut self, buffer: Local<'_>) -> bool {
        let Some(o) = self.value_of(buffer).as_object() else {
            return false;
        };
        let heap = &mut self.agent_mut().heap;
        let is_buffer = heap
            .objects
            .get(o)
            .is_some_and(|c| c.kind() == crate::object::ObjectKind::ArrayBuffer);
        is_buffer
            && !heap.buffer(o).is_some_and(|b| b.is_external())
            && heap
                .with_buffer(o, |b| {
                    b.detach();
                })
                .is_some()
    }

    /// An `ArrayBuffer` over `bytes`, taken without a copy (J5.2d): a
    /// host's answer of bytes, a wasm memory's store. Its limit is `new
    /// ArrayBuffer`'s: past it, a RangeError is thrown.
    pub fn array_buffer_from(&mut self, bytes: Vec<u8>) -> JsResult<'a, Local<'a>> {
        self.realm_ready()?;
        let r = self.agent_mut().adopt_buffer(bytes);
        let v = self.lift(r)?;
        Ok(self.local_of(v))
    }

    /// An `ArrayBuffer` over the first `len` bytes of an embedder's
    /// `store` (J5.6a), read and written where they are, never copied: a
    /// WebAssembly memory's `buffer`. It is of fixed length, and a script
    /// cannot detach it (its `transfer` throws, as a wasm memory's does);
    /// [`Scope::detach_external_array_buffer`] does, as `grow` must.
    /// Past `new ArrayBuffer`'s limit, a RangeError is thrown.
    pub fn array_buffer_external(
        &mut self,
        store: std::rc::Rc<dyn crate::ExternalStore>,
        len: usize,
    ) -> JsResult<'a, Local<'a>> {
        self.realm_ready()?;
        let r = self.agent_mut().external_buffer(store, len);
        let v = self.lift(r)?;
        Ok(self.local_of(v))
    }

    /// Whether `buffer` is an `ArrayBuffer` over an embedder's store (and
    /// not detached), which a host's transfer must refuse.
    pub fn is_external_array_buffer(&self, buffer: Local<'_>) -> bool {
        let Some(o) = self.value_of(buffer).as_object() else {
            return false;
        };
        self.agent_ref()
            .heap
            .buffer(o)
            .is_some_and(|b| b.is_external() && !b.detached)
    }

    /// Detaches an `ArrayBuffer` over an embedder's store (J5.6a), its
    /// views out of bounds and the store let go, as WebAssembly's `grow`
    /// detaches a memory's old buffer; false for any other value.
    pub fn detach_external_array_buffer(&mut self, buffer: Local<'_>) -> bool {
        let Some(o) = self.value_of(buffer).as_object() else {
            return false;
        };
        let heap = &mut self.agent_mut().heap;
        heap.buffer(o).is_some_and(|b| b.is_external())
            && heap.with_buffer(o, |b| b.detach()).is_some()
    }

    /// `f` given the bytes of `buffer` (an `ArrayBuffer` or a
    /// `SharedArrayBuffer`) in place, to read or write (J5.2d): no script
    /// runs meanwhile. `None` for a detached buffer or anything else.
    pub fn with_array_buffer_bytes<R>(
        &mut self,
        buffer: Local<'_>,
        f: impl FnOnce(&mut [u8]) -> R,
    ) -> Option<R> {
        let o = self.value_of(buffer).as_object()?;
        let heap = &mut self.agent_mut().heap;
        let kind = heap.objects.get(o)?.kind();
        if !matches!(
            kind,
            crate::object::ObjectKind::ArrayBuffer | crate::object::ObjectKind::SharedArrayBuffer
        ) {
            return None;
        }
        heap.with_buffer(o, |b| if b.detached { None } else { b.write(f) })
            .flatten()
    }

    /// Whether `v` is a function.
    pub fn is_function(&self, v: Local<'_>) -> bool {
        let v = self.value_of(v);
        self.agent_ref().callable(v).is_some()
    }

    /// A new realm of the agent's (ECMA-262 section 9.3): its own global
    /// object and built-ins. The current realm stays current.
    pub fn new_realm(&mut self) -> JsResult<'a, RealmId> {
        self.realm_ready()?;
        let r = self.agent_mut().create_realm();
        self.lift(r).map(RealmId)
    }

    /// The running code's realm (the first made if none was).
    pub fn current_realm(&mut self) -> JsResult<'a, RealmId> {
        self.realm_ready()?;
        Ok(RealmId(self.agent_ref().vm.current))
    }

    /// Runs `f` with `realm` current: the scripts it runs, the objects
    /// and natives it makes, are that realm's. A realm of another agent
    /// (no such index here) leaves the current one current.
    pub fn in_realm<R>(&mut self, realm: RealmId, f: impl FnOnce(&mut Scope<'a>) -> R) -> R {
        let known = (realm.0 as usize) < self.agent_ref().vm.realms.len();
        if !known {
            return f(self);
        }
        let caller = self.agent_mut().enter_realm(realm.0);
        let out = f(self);
        self.agent_mut().vm.current = caller;
        out
    }

    /// Runs `source` as a script in the realm from inside a native (an
    /// embedder's `evalScript`): its completion value, or what it threw.
    pub fn eval_script(&mut self, source: &str) -> JsResult<'a, Local<'a>> {
        self.realm_ready()?;
        let origin = crate::interp::Origin::Script("".into());
        let r = self.agent_mut().eval_script(source, origin);
        let v = self.lift(r)?;
        Ok(self.local_of(v))
    }

    // Modules (design section 1.10): the embedder decides what each
    // specifier names and fetches it; the engine never resolves one or
    // reads a file.

    /// Compiles `source` as a module named `url`: its record, its
    /// requests not yet given modules. A syntax error is thrown.
    pub fn compile_module(&mut self, source: &str, url: &str) -> JsResult<'a, Local<'a>> {
        let r = self.agent_mut().compile_module(source, url);
        let v = self.lift(r)?;
        Ok(self.local_of(v))
    }

    /// The URL a module was compiled with; empty for a value that is not
    /// one.
    pub fn module_url(&mut self, module: Local<'_>) -> String {
        let m = self.value_of(module);
        self.agent_mut().module_url(m)
    }

    /// A module's requests, in source order: each specifier with its
    /// import attributes.
    pub fn module_requests(&mut self, module: Local<'_>) -> Vec<ModuleRequest> {
        let m = self.value_of(module);
        self.agent_mut()
            .module_requests(m)
            .into_iter()
            .map(|(specifier, attributes)| ModuleRequest {
                specifier,
                attributes,
            })
            .collect()
    }

    /// Links a module (section 16.2.1.5.1) once every module it reaches
    /// has its requests given: each request not given yet goes to
    /// `resolve` with the module asking, which answers with the module it
    /// names (one compiled with [`Scope::compile_module`]; the same one
    /// for the same request, as the embedder's module map keeps them) or
    /// throws. A module that does not resolve what it imports throws a
    /// SyntaxError.
    pub fn link_module<F>(&mut self, module: Local<'a>, mut resolve: F) -> JsResult<'a, ()>
    where
        F: FnMut(&mut Scope<'a>, Local<'a>, &ModuleRequest) -> JsResult<'a, Local<'a>>,
    {
        let mut work = vec![module];
        let mut seen: Vec<Value> = Vec::new();
        while let Some(m) = work.pop() {
            let mv = self.value_of(m);
            if seen.contains(&mv) {
                continue;
            }
            seen.push(mv);
            for (i, request) in self.module_requests(m).iter().enumerate() {
                let given = self.agent_mut().module_loaded(mv, i);
                let target = if self.agent_mut().is_module(given) {
                    self.local_of(given)
                } else {
                    let t = resolve(self, m, request)?;
                    let tv = self.value_of(t);
                    if !self.agent_mut().is_module(tv) {
                        let e =
                            self.new_error(ErrorKind::TypeError, "The resolver gave no module")?;
                        return Err(Thrown::Value(e));
                    }
                    self.agent_mut().set_module_loaded(mv, i, tv);
                    t
                };
                work.push(target);
            }
        }
        let mv = self.value_of(module);
        let r = self.agent_mut().link_module(mv);
        self.lift(r)
    }

    /// Evaluates a linked module and what it reaches, each once, then
    /// runs the jobs that queued: a promise of its evaluation.
    pub fn evaluate_module(&mut self, module: Local<'_>) -> JsResult<'a, Local<'a>> {
        let m = self.value_of(module);
        let agent = self.agent_mut();
        let r = agent.evaluate_module(m);
        let completion = agent.module_completion(r);
        let completion = agent.after_script(completion);
        match completion {
            crate::interp::Completion::Normal(v) => Ok(self.local_of(v)),
            crate::interp::Completion::Threw(e) => Err(Thrown::Value(self.local_of(e))),
            crate::interp::Completion::Terminated => Err(Thrown::Terminated),
        }
    }

    /// Sets the loader `import()` asks (see [`ImportHook`]); without one,
    /// every `import()` is rejected with a TypeError.
    pub fn set_import_hook<F>(&mut self, hook: F)
    where
        F: for<'s> Fn(&mut Scope<'s>, ImportRequest<'s>) -> JsResult<'s, ()> + 'static,
    {
        self.agent_mut().vm.module_host.import_hook = Some(Rc::new(hook));
    }

    /// Sets the filler of `import.meta` objects (see [`ImportMetaHook`]);
    /// without one, each is empty.
    pub fn set_import_meta_hook<F>(&mut self, hook: F)
    where
        F: for<'s> Fn(&mut Scope<'s>, Local<'s>, Local<'s>) -> JsResult<'s, ()> + 'static,
    {
        self.agent_mut().vm.module_host.meta_hook = Some(Rc::new(hook));
    }

    /// Finishes dynamic import `id` with the module it loaded (linked, or
    /// with every request given: [`Scope::link_module`] fills them) or
    /// with what to reject it with. The module is linked and evaluated in
    /// a job, and the import's promise fulfilled with its namespace; run
    /// the jobs ([`Scope::run_jobs`]) for that to happen. An import
    /// finished already is left as it is.
    pub fn finish_import(
        &mut self,
        id: ImportId,
        result: Result<Local<'_>, Local<'_>>,
    ) -> JsResult<'a, ()> {
        let result = match result {
            Ok(m) => Ok(self.value_of(m)),
            Err(e) => Err(self.value_of(e)),
        };
        let r = self.agent_mut().finish_import(id.0, result);
        self.lift(r)
    }

    /// Sets the promise rejection tracker (see [`RejectionHook`]).
    pub fn set_rejection_hook<F>(&mut self, hook: F)
    where
        F: for<'s> Fn(&mut Scope<'s>, Local<'s>, RejectionOperation) + 'static,
    {
        self.agent_mut().vm.module_host.rejection_hook = Some(Rc::new(hook));
    }

    /// A new pending promise, which [`Scope::resolve_promise`] or
    /// [`Scope::reject_promise`] settles (J5.2e).
    pub fn new_promise(&mut self) -> JsResult<'a, Local<'a>> {
        self.realm_ready()?;
        let r = self.agent_mut().new_promise();
        let v = self.lift(r)?;
        Ok(self.local_of(v))
    }

    /// Resolves `promise` with `value`, as its resolve function would: a
    /// thenable followed. Nothing for a promise settled already.
    pub fn resolve_promise(&mut self, promise: Local<'_>, value: Local<'_>) -> JsResult<'a, ()> {
        let (p, v) = (self.value_of(promise), self.value_of(value));
        if self
            .agent_mut()
            .promise_state(p)
            .is_none_or(|(s, _)| s != 0)
        {
            return Ok(());
        }
        let r = self.agent_mut().resolve_promise(p, v);
        self.lift(r)
    }

    /// Rejects `promise` with `reason`. Nothing for a promise settled
    /// already.
    pub fn reject_promise(&mut self, promise: Local<'_>, reason: Local<'_>) -> JsResult<'a, ()> {
        let (p, v) = (self.value_of(promise), self.value_of(reason));
        if self
            .agent_mut()
            .promise_state(p)
            .is_none_or(|(s, _)| s != 0)
        {
            return Ok(());
        }
        let r = self.agent_mut().reject_promise(p, v);
        self.lift(r)
    }

    /// Runs the first job queued: `None` with none queued, else whether it
    /// threw, what it threw given back for the embedder to report (J5.2e:
    /// a browser checks its budget between jobs).
    pub fn run_job(&mut self) -> Option<JsResult<'a, ()>> {
        let r = self.agent_mut().run_one_job()?;
        Some(self.lift(r))
    }

    /// Where `thrown`, an exception a run threw and did not catch, was
    /// thrown (J5.2h): its script's URL and the line and column (from 1,
    /// the column in UTF-16 units) of its `throw`, or of the operation
    /// that threw it, as the reference browser places an uncaught
    /// exception in its `error` event; code a string compiled by its own
    /// line and column. `None` for a value not the last thrown.
    pub fn thrown_at(&self, thrown: Local<'_>) -> Option<(String, u32, u32)> {
        let v = self.value_of(thrown);
        self.agent_ref().thrown_place(v)
    }

    /// Whether a job is queued.
    pub fn has_jobs(&self) -> bool {
        !self.agent_ref().vm.jobs.is_empty()
    }

    /// Whether `v` is a proxy.
    pub fn is_proxy(&self, v: Local<'_>) -> bool {
        self.object_kind(v) == Some(crate::object::ObjectKind::Proxy)
    }

    /// Whether `v` is an error (has `[[ErrorData]]`).
    pub fn is_error(&self, v: Local<'_>) -> bool {
        self.object_kind(v) == Some(crate::object::ObjectKind::Error)
    }

    /// Whether `v` is a promise.
    pub fn is_promise(&self, v: Local<'_>) -> bool {
        self.object_kind(v) == Some(crate::object::ObjectKind::Promise)
    }

    fn object_kind(&self, v: Local<'_>) -> Option<crate::object::ObjectKind> {
        let o = self.value_of(v).as_object()?;
        Some(self.agent_ref().heap.objects.get(o)?.kind())
    }

    /// Runs the jobs queued (promise reactions, finished imports' steps)
    /// until none is left.
    pub fn run_jobs(&mut self) -> JsResult<'a, ()> {
        let agent = self.agent_mut();
        let completion = agent.after_script(crate::interp::Completion::Normal(Value::UNDEFINED));
        match completion {
            crate::interp::Completion::Terminated => Err(Thrown::Terminated),
            _ => Ok(()),
        }
    }

    /// A synthetic module named `url` whose one export, `default`, is
    /// `value` (a host's text module: its text as a string); linked and
    /// evaluated as it is made.
    pub fn default_export_module(
        &mut self,
        value: Local<'_>,
        url: &str,
    ) -> JsResult<'a, Local<'a>> {
        let v = self.value_of(value);
        let r = self.agent_mut().default_export_module(v, url);
        let m = self.lift(r)?;
        Ok(self.local_of(m))
    }

    /// A JSON module named `url`: `source` parsed as `JSON.parse` would,
    /// its value the module's default export; a SyntaxError as
    /// `JSON.parse` would throw.
    pub fn json_module(&mut self, source: &str, url: &str) -> JsResult<'a, Local<'a>> {
        let r = self.agent_mut().json_module(source, url);
        let m = self.lift(r)?;
        Ok(self.local_of(m))
    }

    /// A module's namespace object.
    pub fn module_namespace(&mut self, module: Local<'_>) -> JsResult<'a, Local<'a>> {
        let m = self.value_of(module);
        let r = self.agent_mut().module_namespace(m);
        let v = self.lift(r)?;
        Ok(self.local_of(v))
    }

    /// A promise's state and result: `None` for a value that is not a
    /// promise.
    pub fn promise_state(&mut self, promise: Local<'_>) -> Option<(PromiseState, Local<'a>)> {
        let p = self.value_of(promise);
        let (state, result) = self.agent_mut().promise_state(p)?;
        let state = match state {
            0 => PromiseState::Pending,
            1 => PromiseState::Fulfilled,
            _ => PromiseState::Rejected,
        };
        Some((state, self.local_of(result)))
    }
}

/// A module's request: its specifier and import attributes (key, value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleRequest {
    pub specifier: String,
    pub attributes: Vec<(String, String)>,
}

/// Where a promise stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromiseState {
    Pending,
    Fulfilled,
    Rejected,
}

impl Agent {
    /// The name of the embedder's native `id`, if it is one.
    pub(crate) fn host_name(&self, id: u32) -> Option<&str> {
        let index = id.checked_sub(HOST_BASE)?;
        self.vm.hosts.get(index as usize).map(|h| h.name.as_str())
    }
}

/// Used by the built-ins' dispatch: whether `id` is the embedder's.
pub(crate) fn is_host(id: u32) -> bool {
    id >= HOST_BASE
}

/// The agent's stack as it stands, read and not changed (J5.2f): what a
/// browser asks for HTML's active script and its sampler of whose script
/// burns time. Level 0 is the innermost frame; a native's activation is
/// a level as a function's is.
#[derive(Clone, Copy)]
pub struct Stack<'a> {
    pub(crate) frames: &'a [crate::interp::Frame],
    pub(crate) natives: &'a [crate::interp::NativeFrame],
    pub(crate) units: &'a [crate::interp::Installed],
}

impl<'a> Stack<'a> {
    /// How many levels the stack has.
    pub fn depth(&self) -> usize {
        self.frames.len() + self.natives.len()
    }

    /// The URL of the script or module whose code runs `level` levels
    /// down, an eval's or a `Function`'s code its maker's (as
    /// GetActiveScriptOrModule finds it): `None` for a native's level,
    /// for code a string compiled with no script making it, and past the
    /// stack's end. A script given no URL has the empty one. No script
    /// runs and nothing is made.
    pub fn script_at(&self, level: usize) -> Option<&'a str> {
        let (mut ni, mut fi) = (self.natives.len(), self.frames.len());
        let mut left = level;
        loop {
            let native = ni
                .checked_sub(1)
                .and_then(|i| self.natives.get(i))
                .is_some_and(|n| n.below as usize >= fi);
            if native {
                ni -= 1;
            } else {
                fi = fi.checked_sub(1)?;
            }
            if left == 0 {
                if native {
                    return None;
                }
                let unit = self.frames.get(fi)?.unit;
                return self.url_of(unit);
            }
            left -= 1;
        }
    }

    /// The URL of unit `u`'s script, followed from an eval's to its
    /// maker's.
    fn url_of(&self, mut u: u32) -> Option<&'a str> {
        for _ in 0..=MAX_MAKERS {
            match &crate::interp::installed(self.units, u)?.origin {
                crate::interp::Origin::Script(url) => return Some(url),
                crate::interp::Origin::Eval {
                    caller: Some((c, _, _)),
                    ..
                } => u = *c,
                crate::interp::Origin::Eval { caller: None, .. } => return None,
            }
        }
        None
    }
}

/// How far an eval's makers are followed.
const MAX_MAKERS: usize = 2_000;

impl Scope<'_> {
    /// The agent's stack as it stands, to read (a native asking for the
    /// active script).
    pub fn stack(&self) -> Stack<'_> {
        let vm = &self.agent_ref().vm;
        Stack {
            frames: &vm.frames,
            natives: &vm.natives,
            units: &vm.unit_slots,
        }
    }
}
