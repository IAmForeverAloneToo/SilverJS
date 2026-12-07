//! Modules (section 16.2.1): a source text module record for each
//! compiled module, its requests filled by the embedder (the engine never
//! resolves a specifier or fetches anything itself), linked in dependency
//! order (each import a reference to the binding it resolves to, each
//! function declaration made), evaluated in that order, and read through
//! namespace objects.
//!
//! A module record is an internal cell; its environment is made with it,
//! so an import can refer to a binding of a module not yet linked (a
//! cycle). An import's slot holds an [`InternalCell::ImportRef`] to the
//! binding it resolved to, which `LdaImport` reads through.

use super::messages::{self, ErrorType};
use super::{Abrupt, Completion, Origin, Res};
use crate::agent::Agent;
use crate::compiler::{CompiledUnit, ModuleInfo};
use crate::heap::{InternalCell, ObjectCell};
use crate::object::{Descriptor, ObjectKind, OwnProperty};
use crate::string::PropertyKey;
use crate::value::{RefKind, Value};

/// The most modules a link or an evaluation goes through, one inside
/// another: both recurse.
const MAX_MODULE_DEPTH: usize = 2_000;

/// Where a module stands (section 16.2.1.5, [[Status]]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Unlinked,
    Linking,
    Linked,
    Evaluating,
    /// Run, or running, as its promises settle (it awaits, or waits for
    /// one that does).
    EvaluatingAsync,
    Evaluated,
}

/// A source text module record.
#[derive(Debug, Clone)]
pub(crate) struct ModuleRecord {
    /// Its compiled unit (an id of [`super::Vm::unit`]).
    pub unit: u32,
    /// Its environment, made with it.
    pub env: Value,
    pub status: Status,
    /// The module each request resolved to, as the embedder gave it;
    /// undefined until then.
    pub loaded: Vec<Value>,
    /// Its namespace object, made at the first ask; undefined until then.
    pub namespace: Value,
    /// The names its namespace has, sorted, and what each reads.
    pub exports: Vec<(PropertyKey, Target)>,
    /// What its evaluation threw, once it has; uninitialized if nothing.
    pub error: Value,
    pub dfs_index: u32,
    pub dfs_ancestor: u32,
    /// Whether its own code awaits ([[HasTLA]]).
    pub has_tla: bool,
    /// When it began to wait, while it does ([[AsyncEvaluation]]).
    pub async_order: Option<u64>,
    /// The modules it waits for still ([[PendingAsyncDependencies]]).
    pub pending_async: u32,
    /// The modules waiting for it ([[AsyncParentModules]]).
    pub async_parents: Vec<Value>,
    /// The root of its strongly connected part, once evaluated.
    pub cycle_root: Value,
    /// The promise of an evaluation begun at it ([[TopLevelCapability]]).
    pub capability: Value,
    /// Its `import.meta` object, made at the first ask; undefined until
    /// then.
    pub meta: Value,
}

impl ModuleRecord {
    pub(crate) fn trace(&self, out: &mut Vec<Value>) {
        out.push(self.env);
        out.push(self.namespace);
        out.push(self.error);
        out.extend_from_slice(&self.loaded);
        out.push(self.cycle_root);
        out.push(self.capability);
        out.push(self.meta);
        out.extend_from_slice(&self.async_parents);
        for (_, t) in &self.exports {
            match t {
                Target::Binding(env, _) => out.push(*env),
                Target::Namespace(m) => out.push(*m),
            }
        }
    }
}

/// What an export resolves to: a binding (its module's environment and
/// slot), or a module's namespace (`export * as ns`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Binding(Value, u32),
    Namespace(Value),
}

/// The modules' host side, which the agent keeps: every module record by
/// its unit (the running code's module found from its unit; a record
/// lives as long as its agent, as a page's module map keeps every module
/// it loaded), the dynamic imports the embedder has not finished, and the
/// embedder's hooks.
#[derive(Default)]
pub(crate) struct ModuleHost {
    pub records: std::collections::HashMap<u32, Value>,
    /// Each unfinished import's promise and referrer (its module, or
    /// undefined for a script's), by its id.
    pub pending: std::collections::HashMap<u64, (Value, Value)>,
    pub next_import: u64,
    pub import_hook: Option<std::rc::Rc<crate::embed::ImportHook>>,
    pub meta_hook: Option<std::rc::Rc<crate::embed::ImportMetaHook>>,
    /// The embedder's promise rejection tracker (J5.2e): kept here with
    /// its other hooks, out of the interpreter's own fields.
    pub rejection_hook: Option<std::rc::Rc<crate::embed::RejectionHook>>,
}

impl ModuleHost {
    pub(crate) fn trace(&self, out: &mut Vec<Value>) {
        out.extend(self.records.values());
        for (p, r) in self.pending.values() {
            out.extend([*p, *r]);
        }
    }
}

/// ResolveExport's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resolved {
    Found(Target),
    /// No such export (or a cycle of re-exports).
    None,
    /// Two `export *`s give it differently.
    Ambiguous,
}

impl Agent {
    /// The module record `m` names.
    fn module(&self, m: Value) -> Option<&ModuleRecord> {
        match self.heap.internals.get(m.as_reference()?.1)? {
            InternalCell::Module(r) => Some(r),
            _ => None,
        }
    }

    fn module_mut(&mut self, m: Value) -> Option<&mut ModuleRecord> {
        match self.heap.internals.get_mut(m.as_reference()?.1)? {
            InternalCell::Module(r) => Some(r),
            _ => None,
        }
    }

    /// Whether `v` is a module record.
    pub(crate) fn is_module(&self, v: Value) -> bool {
        matches!(v.as_reference(), Some((RefKind::Internal, _))) && self.module(v).is_some()
    }

    /// A module's static record, from its unit.
    fn module_info(&self, m: Value) -> Option<std::sync::Arc<CompiledUnit>> {
        let unit = self.module(m)?.unit;
        self.vm.unit(unit).map(|u| std::sync::Arc::clone(&u.code))
    }

    fn info_of(code: &CompiledUnit) -> &ModuleInfo {
        static EMPTY: std::sync::OnceLock<ModuleInfo> = std::sync::OnceLock::new();
        code.module
            .as_ref()
            .unwrap_or_else(|| EMPTY.get_or_init(ModuleInfo::default))
    }

    /// Compiles `source` as a module named `url`: its record, its
    /// requests not yet filled. A syntax error is thrown.
    pub(crate) fn compile_module(&mut self, source: &str, url: &str) -> Res<Value> {
        self.ensure_realm()?;
        let unit = match crate::compiler::compile(source, crate::parser::Goal::Module) {
            Ok(u) => u,
            Err(crate::compiler::CompileError::Syntax(e)) => {
                return Err(self.throw_error(ErrorType::SyntaxError, e.message));
            }
            Err(e) => return Err(self.throw_error(ErrorType::SyntaxError, e.to_string())),
        };
        let requests = unit.module.as_ref().map_or(0, |m| m.requests.len());
        let scope = unit.module.as_ref().map_or(0, |m| m.scope);
        let has_tla = unit.module.as_ref().is_some_and(|m| m.has_tla);
        let id = self.install(unit, Origin::Script(url.into()))?;
        let made = self
            .new_env(id, scope as usize, Value::UNDEFINED)
            .and_then(|env| {
                self.vm.temps.push(env);
                let m = self.alloc_internal(InternalCell::Module(Box::new(ModuleRecord {
                    unit: id,
                    env,
                    status: Status::Unlinked,
                    loaded: vec![Value::UNDEFINED; requests],
                    namespace: Value::UNDEFINED,
                    exports: Vec::new(),
                    error: Value::UNINITIALIZED,
                    dfs_index: 0,
                    dfs_ancestor: 0,
                    has_tla,
                    async_order: None,
                    pending_async: 0,
                    async_parents: Vec::new(),
                    cycle_root: Value::UNDEFINED,
                    capability: Value::UNDEFINED,
                    meta: Value::UNDEFINED,
                })));
                self.vm.temps.pop();
                m
            });
        // The record keeps the unit from here, and the agent the record
        // (as a page's module map keeps every module it loaded): code of
        // its, running, finds it by its unit.
        if let Ok(m) = made {
            self.vm.module_host.records.insert(id, m);
        }
        self.unpin_unit(id);
        made
    }

    /// The URL a module was compiled with.
    pub(crate) fn module_url(&self, m: Value) -> String {
        let Some(r) = self.module(m) else {
            return String::new();
        };
        match self.vm.unit(r.unit).map(|u| &u.origin) {
            Some(Origin::Script(url)) => url.to_string(),
            _ => String::new(),
        }
    }

    /// A module's requests: each specifier and its attributes.
    pub(crate) fn module_requests(&self, m: Value) -> Vec<(String, Vec<(String, String)>)> {
        let Some(code) = self.module_info(m) else {
            return Vec::new();
        };
        let text = |u: &[u16]| String::from_utf16_lossy(u);
        Self::info_of(&code)
            .requests
            .iter()
            .map(|(s, a)| (text(s), a.iter().map(|(k, v)| (text(k), text(v))).collect()))
            .collect()
    }

    /// The module a request of `m` resolved to; undefined if none yet.
    pub(crate) fn module_loaded(&self, m: Value, request: usize) -> Value {
        self.module(m)
            .and_then(|r| r.loaded.get(request).copied())
            .unwrap_or(Value::UNDEFINED)
    }

    /// Fills a request of `m` with the module the embedder gave.
    pub(crate) fn set_module_loaded(&mut self, m: Value, request: usize, to: Value) {
        if let Some(slot) = self.module_mut(m).and_then(|r| r.loaded.get_mut(request)) {
            *slot = to;
        }
    }

    /// Link() (section 16.2.1.5.1): `m` and the modules it reaches, each
    /// request filled. On an error, those it was linking go back to
    /// unlinked.
    pub(crate) fn link_module(&mut self, m: Value) -> Res<()> {
        let mut stack = Vec::new();
        let r = self.inner_link(m, &mut stack, 0, 0);
        if r.is_err() {
            for s in stack {
                if let Some(rec) = self.module_mut(s) {
                    rec.status = Status::Unlinked;
                }
            }
        }
        r.map(|_| ())
    }

    fn inner_link(
        &mut self,
        m: Value,
        stack: &mut Vec<Value>,
        index: u32,
        depth: usize,
    ) -> Res<u32> {
        if depth > MAX_MODULE_DEPTH {
            return Err(self.throw_error(ErrorType::RangeError, messages::STACK_OVERFLOW));
        }
        let Some(rec) = self.module_mut(m) else {
            return Err(self.throw_error(ErrorType::TypeError, "Not a module"));
        };
        if rec.status != Status::Unlinked {
            return Ok(index);
        }
        rec.status = Status::Linking;
        rec.dfs_index = index;
        rec.dfs_ancestor = index;
        let loaded = rec.loaded.clone();
        let mut index = index + 1;
        stack.push(m);
        for required in loaded {
            if !self.is_module(required) {
                return Err(
                    self.throw_error(ErrorType::TypeError, "A module request was not loaded")
                );
            }
            index = self.inner_link(required, stack, index, depth + 1)?;
            if let Some(r) = self.module(required)
                && r.status == Status::Linking
            {
                let a = r.dfs_ancestor;
                if let Some(rec) = self.module_mut(m) {
                    rec.dfs_ancestor = rec.dfs_ancestor.min(a);
                }
            }
        }
        self.initialize_environment(m)?;
        let (i, a) = self
            .module(m)
            .map_or((0, 0), |r| (r.dfs_index, r.dfs_ancestor));
        if i == a {
            while let Some(done) = stack.pop() {
                if let Some(r) = self.module_mut(done) {
                    r.status = Status::Linked;
                }
                if done == m {
                    break;
                }
            }
        }
        Ok(index)
    }

    /// InitializeEnvironment (section 16.2.1.6.4): its re-exports checked,
    /// its imports bound, its functions made.
    fn initialize_environment(&mut self, m: Value) -> Res<()> {
        let Some(code) = self.module_info(m) else {
            return Ok(());
        };
        let info = Self::info_of(&code);
        for (name, request, import) in &info.indirect_exports {
            let r = self.resolve_export(m, name, &mut Vec::new());
            if let Resolved::None | Resolved::Ambiguous = r {
                let specifier = Self::specifier(info, *request);
                let wanted = import.as_deref().unwrap_or(name);
                return Err(self.missing_export(&specifier, wanted, r == Resolved::Ambiguous));
            }
        }
        let (env, unit, loaded) = match self.module(m) {
            Some(r) => (r.env, r.unit, r.loaded.clone()),
            None => return Ok(()),
        };
        let env_index = env.as_reference().map_or(0, |(_, i)| i);
        for (request, name, slot) in &info.imports {
            let imported = loaded
                .get(*request as usize)
                .copied()
                .unwrap_or(Value::UNDEFINED);
            let value = match name {
                None => self.module_namespace(imported)?,
                Some(name) => match self.resolve_export(imported, name, &mut Vec::new()) {
                    Resolved::Found(Target::Namespace(n)) => self.module_namespace(n)?,
                    Resolved::Found(Target::Binding(e, s)) => {
                        self.alloc_internal(InternalCell::ImportRef { env: e, slot: s })?
                    }
                    r @ (Resolved::None | Resolved::Ambiguous) => {
                        let specifier = Self::specifier(info, *request);
                        return Err(self.missing_export(
                            &specifier,
                            name,
                            r == Resolved::Ambiguous,
                        ));
                    }
                },
            };
            self.set_slot(Some(env_index), *slot as usize, value);
        }
        for &(slot, func) in &info.functions {
            let f = self.make_closure(unit, func, env)?;
            self.set_slot(Some(env_index), slot as usize, f);
        }
        Ok(())
    }

    /// A request's specifier as its module wrote it.
    fn specifier(info: &ModuleInfo, request: u32) -> String {
        info.requests
            .get(request as usize)
            .map(|(s, _)| String::from_utf16_lossy(s))
            .unwrap_or_default()
    }

    /// The SyntaxError of an import or re-export nothing resolves, naming
    /// the request as its importer wrote it (the reference browser's
    /// words): `ambiguous` for one two star exports give differently.
    fn missing_export(&mut self, specifier: &str, name: &[u16], ambiguous: bool) -> Abrupt {
        let name = String::from_utf16_lossy(name);
        let text = if ambiguous {
            format!(
                "The requested module '{specifier}' contains conflicting star exports for name '{name}'"
            )
        } else {
            format!("The requested module '{specifier}' does not provide an export named '{name}'")
        };
        self.throw_error(ErrorType::SyntaxError, text)
    }

    /// ResolveExport (section 16.2.1.6.3).
    fn resolve_export(
        &self,
        m: Value,
        name: &[u16],
        set: &mut Vec<(Value, Box<[u16]>)>,
    ) -> Resolved {
        if set.len() > MAX_MODULE_DEPTH {
            return Resolved::None;
        }
        if set.iter().any(|(sm, sn)| *sm == m && **sn == *name) {
            return Resolved::None;
        }
        set.push((m, name.into()));
        let (Some(code), Some(rec)) = (self.module_info(m), self.module(m)) else {
            return Resolved::None;
        };
        let info = Self::info_of(&code);
        if let Some((_, slot)) = info.local_exports.iter().find(|(n, _)| **n == *name) {
            return Resolved::Found(Target::Binding(rec.env, *slot));
        }
        let loaded = rec.loaded.clone();
        let at = |r: u32| loaded.get(r as usize).copied().unwrap_or(Value::UNDEFINED);
        if let Some((_, request, import)) =
            info.indirect_exports.iter().find(|(n, _, _)| **n == *name)
        {
            return match import {
                None => Resolved::Found(Target::Namespace(at(*request))),
                Some(i) => self.resolve_export(at(*request), i, set),
            };
        }
        if *name == *"default".encode_utf16().collect::<Vec<u16>>() {
            return Resolved::None;
        }
        let mut star = Resolved::None;
        for &request in &info.star_exports {
            match self.resolve_export(at(request), name, set) {
                Resolved::Ambiguous => return Resolved::Ambiguous,
                Resolved::None => {}
                found => {
                    if star == Resolved::None {
                        star = found;
                    } else if star != found {
                        return Resolved::Ambiguous;
                    }
                }
            }
        }
        star
    }

    /// GetExportedNames (section 16.2.1.6.2).
    fn exported_names(&self, m: Value, seen: &mut Vec<Value>, out: &mut Vec<Box<[u16]>>) {
        if seen.contains(&m) || seen.len() > MAX_MODULE_DEPTH {
            return;
        }
        seen.push(m);
        let (Some(code), Some(rec)) = (self.module_info(m), self.module(m)) else {
            return;
        };
        let info = Self::info_of(&code);
        let top = seen.len() == 1;
        let default: Vec<u16> = "default".encode_utf16().collect();
        let add = |n: &[u16], out: &mut Vec<Box<[u16]>>| {
            if !out.iter().any(|o| **o == *n) {
                out.push(n.into());
            }
        };
        for (n, _) in &info.local_exports {
            if top || **n != *default {
                add(n, out);
            }
        }
        for (n, _, _) in &info.indirect_exports {
            if top || **n != *default {
                add(n, out);
            }
        }
        let loaded = rec.loaded.clone();
        for &request in &info.star_exports {
            let target = loaded
                .get(request as usize)
                .copied()
                .unwrap_or(Value::UNDEFINED);
            let mut names = Vec::new();
            self.exported_names(target, seen, &mut names);
            for n in &names {
                if **n != *default {
                    add(n, out);
                }
            }
        }
    }

    /// GetModuleNamespace (section 16.2.1.10): made at the first ask,
    /// with the names that resolve, sorted.
    pub(crate) fn module_namespace(&mut self, m: Value) -> Res<Value> {
        let Some(rec) = self.module(m) else {
            return Err(self.throw_error(ErrorType::TypeError, "Not a module"));
        };
        if !rec.namespace.is_undefined() {
            return Ok(rec.namespace);
        }
        let mut names = Vec::new();
        self.exported_names(m, &mut Vec::new(), &mut names);
        names.sort();
        let mut exports = Vec::new();
        for n in names {
            if let Resolved::Found(t) = self.resolve_export(m, &n, &mut Vec::new()) {
                let key = self.heap.atoms.key(&n);
                exports.push((key, t));
            }
        }
        let cell = ObjectCell::with_internal(Value::NULL, ObjectKind::ModuleNamespace, vec![m]);
        let ns = self.alloc_object(cell)?;
        // The record keeps it from here, while its tag is made.
        if let Some(r) = self.module_mut(m) {
            r.namespace = ns;
            r.exports = exports;
        }
        let o = ns.as_object().unwrap_or(0);
        let tag = self.well_known_key(crate::builtins::Wk::ToStringTag);
        let text = self.new_string("Module")?;
        self.heap.define_own_property(
            o,
            tag,
            Descriptor {
                value: Some(text),
                writable: Some(false),
                enumerable: Some(false),
                configurable: Some(false),
                ..Descriptor::default()
            },
        );
        self.heap.prevent_extensions(o);
        Ok(ns)
    }

    /// Evaluate() (section 16.2.1.5.3): `m` and the modules it reaches
    /// run in dependency order, each once, those that await (or wait for
    /// one that does) as their promises settle. Its promise: the cycle
    /// root's top-level capability, settled when the whole graph is.
    pub(crate) fn evaluate_module(&mut self, m: Value) -> Res<Value> {
        let Some(rec) = self.module(m) else {
            return Err(self.throw_error(ErrorType::TypeError, "Not a module"));
        };
        let mut m = m;
        if matches!(rec.status, Status::EvaluatingAsync | Status::Evaluated)
            && self.is_module(rec.cycle_root)
        {
            m = rec.cycle_root;
        }
        if let Some(r) = self.module(m)
            && !r.capability.is_undefined()
        {
            return Ok(r.capability);
        }
        let promise = self.new_promise()?;
        if let Some(r) = self.module_mut(m) {
            r.capability = promise;
        }
        let mut stack = Vec::new();
        match self.inner_evaluate(m, &mut stack, 0, 0) {
            Ok(_) => {
                let sync = self.module(m).is_some_and(|r| r.async_order.is_none());
                if sync {
                    self.resolve_promise(promise, Value::UNDEFINED)?;
                }
            }
            Err(Abrupt::Throw) => {
                let e = self.vm.exception;
                for s in stack {
                    if let Some(r) = self.module_mut(s) {
                        r.status = Status::Evaluated;
                        r.error = e;
                    }
                }
                self.reject_promise(promise, e)?;
            }
            Err(Abrupt::Terminate) => return Err(Abrupt::Terminate),
        }
        Ok(promise)
    }

    /// InnerModuleEvaluation (section 16.2.1.5.3.1).
    fn inner_evaluate(
        &mut self,
        m: Value,
        stack: &mut Vec<Value>,
        index: u32,
        depth: usize,
    ) -> Res<u32> {
        if depth > MAX_MODULE_DEPTH {
            return Err(self.throw_error(ErrorType::RangeError, messages::STACK_OVERFLOW));
        }
        let Some(rec) = self.module_mut(m) else {
            return Err(self.throw_error(ErrorType::TypeError, "Not a module"));
        };
        match rec.status {
            Status::EvaluatingAsync | Status::Evaluated => {
                if rec.error == Value::UNINITIALIZED {
                    return Ok(index);
                }
                self.vm.exception = rec.error;
                return Err(Abrupt::Throw);
            }
            Status::Evaluating => return Ok(index),
            Status::Linked => {}
            Status::Unlinked | Status::Linking => {
                return Err(self.throw_error(ErrorType::TypeError, "The module is not linked"));
            }
        }
        rec.status = Status::Evaluating;
        rec.dfs_index = index;
        rec.dfs_ancestor = index;
        rec.pending_async = 0;
        let loaded = rec.loaded.clone();
        let mut index = index + 1;
        stack.push(m);
        for required in loaded {
            index = self.inner_evaluate(required, stack, index, depth + 1)?;
            let Some(r) = self.module(required) else {
                continue;
            };
            let mut required = required;
            if r.status == Status::Evaluating {
                let a = r.dfs_ancestor;
                if let Some(rec) = self.module_mut(m) {
                    rec.dfs_ancestor = rec.dfs_ancestor.min(a);
                }
            } else {
                required = r.cycle_root;
                if let Some(root) = self.module(required)
                    && root.error != Value::UNINITIALIZED
                {
                    self.vm.exception = root.error;
                    return Err(Abrupt::Throw);
                }
            }
            if self
                .module(required)
                .is_some_and(|r| r.async_order.is_some())
            {
                if let Some(rec) = self.module_mut(m) {
                    rec.pending_async += 1;
                }
                if let Some(r) = self.module_mut(required) {
                    r.async_parents.push(m);
                }
            }
        }
        let (pending, has_tla) = self
            .module(m)
            .map_or((0, false), |r| (r.pending_async, r.has_tla));
        if pending > 0 || has_tla {
            self.vm.module_async_count += 1;
            let order = self.vm.module_async_count;
            if let Some(rec) = self.module_mut(m) {
                rec.async_order = Some(order);
            }
            if pending == 0 {
                self.execute_async_module(m)?;
            }
        } else {
            self.run_module_body(m)?;
        }
        let (i, a) = self
            .module(m)
            .map_or((0, 0), |r| (r.dfs_index, r.dfs_ancestor));
        if i == a {
            while let Some(done) = stack.pop() {
                if let Some(r) = self.module_mut(done) {
                    r.status = if r.async_order.is_some() {
                        Status::EvaluatingAsync
                    } else {
                        Status::Evaluated
                    };
                    r.cycle_root = m;
                }
                if done == m {
                    break;
                }
            }
        }
        Ok(index)
    }

    /// ExecuteAsyncModule (section 16.2.1.5.3.2): its body run as an
    /// async function's, its promise's settling the module's (the record
    /// is the reaction's handler: [`Agent::module_settled`]).
    fn execute_async_module(&mut self, m: Value) -> Res<()> {
        let p = self.run_module_body(m)?;
        if self.promise_state(p).is_some() {
            self.perform_then(p, m, m, None);
        }
        Ok(())
    }

    /// A module's promise settled: AsyncModuleExecutionFulfilled or
    /// AsyncModuleExecutionRejected (sections 16.2.1.5.3.4 and 5); or a
    /// dynamic import's load or evaluation settled. Cold
    /// and never inlined: inlined into the job queue's runner, it had the
    /// closures bench 13% slower (an A/B, J4.7b).
    #[cold]
    #[inline(never)]
    pub(crate) fn module_settled(&mut self, m: Value, value: Value, rejected: bool) -> Res<()> {
        if self.is_dynamic_import(m) {
            return self.import_settled(m, value, rejected);
        }
        if rejected {
            self.module_rejected(m, value)
        } else {
            self.module_fulfilled(m)
        }
    }

    fn module_fulfilled(&mut self, m: Value) -> Res<()> {
        let Some(rec) = self.module_mut(m) else {
            return Ok(());
        };
        if rec.status == Status::Evaluated {
            return Ok(());
        }
        rec.async_order = None;
        rec.status = Status::Evaluated;
        let capability = rec.capability;
        if !capability.is_undefined() {
            self.resolve_promise(capability, Value::UNDEFINED)?;
        }
        let mut list = Vec::new();
        self.gather_ancestors(m, &mut list);
        // In the order they began to wait.
        list.sort_by_key(|&a| {
            self.module(a)
                .and_then(|r| r.async_order)
                .unwrap_or(u64::MAX)
        });
        for a in list {
            let Some(r) = self.module(a) else {
                continue;
            };
            if r.status == Status::Evaluated {
                continue;
            }
            if r.has_tla {
                self.execute_async_module(a)?;
                continue;
            }
            match self.run_module_body(a) {
                Ok(_) => {
                    let capability = self.module_mut(a).map_or(Value::UNDEFINED, |r| {
                        r.status = Status::Evaluated;
                        r.async_order = None;
                        r.capability
                    });
                    if !capability.is_undefined() {
                        self.resolve_promise(capability, Value::UNDEFINED)?;
                    }
                }
                Err(Abrupt::Throw) => {
                    let e = self.vm.exception;
                    self.vm.exception = Value::UNDEFINED;
                    self.module_rejected(a, e)?;
                }
                Err(Abrupt::Terminate) => return Err(Abrupt::Terminate),
            }
        }
        Ok(())
    }

    /// GatherAvailableAncestors (section 16.2.1.5.3.3): the modules
    /// waiting on `m` that wait on nothing else now.
    fn gather_ancestors(&mut self, m: Value, list: &mut Vec<Value>) {
        let parents = self
            .module(m)
            .map(|r| r.async_parents.clone())
            .unwrap_or_default();
        for p in parents {
            if list.contains(&p) {
                continue;
            }
            let root = self.module(p).map_or(Value::UNDEFINED, |r| r.cycle_root);
            if self
                .module(root)
                .is_some_and(|r| r.error != Value::UNINITIALIZED)
            {
                continue;
            }
            let (now, has_tla) = match self.module_mut(p) {
                Some(r) => {
                    r.pending_async = r.pending_async.saturating_sub(1);
                    (r.pending_async, r.has_tla)
                }
                None => continue,
            };
            if now == 0 {
                list.push(p);
                if !has_tla {
                    self.gather_ancestors(p, list);
                }
            }
        }
    }

    fn module_rejected(&mut self, m: Value, error: Value) -> Res<()> {
        let Some(rec) = self.module_mut(m) else {
            return Ok(());
        };
        if rec.status == Status::Evaluated {
            return Ok(());
        }
        rec.error = error;
        rec.status = Status::Evaluated;
        rec.async_order = None;
        let parents = rec.async_parents.clone();
        let capability = rec.capability;
        // Its own promise first, then those waiting on it: leaf to root
        // (steps 9 and 10), the order their reactions run in.
        if !capability.is_undefined() {
            self.reject_promise(capability, error)?;
        }
        for p in parents {
            self.module_rejected(p, error)?;
        }
        Ok(())
    }

    /// A module's code run: strict, `this` undefined, in its environment.
    /// What it completes with: a module that awaits gives its promise.
    fn run_module_body(&mut self, m: Value) -> Res<Value> {
        let Some((unit, env)) = self.module(m).map(|r| (r.unit, r.env)) else {
            return Ok(Value::UNDEFINED);
        };
        let code = self.unit_code(unit).ok_or(Abrupt::Throw)?;
        let regs = code.functions.first().map_or(0, |f| f.register_count);
        let args = u32::try_from(self.vm.stack.len()).unwrap_or(u32::MAX);
        self.vm
            .stack
            .resize(self.vm.stack.len() + regs as usize, Value::UNDEFINED);
        self.vm.frames.push(super::Frame {
            unit,
            func: 0,
            pc: 0,
            resume: 0,
            args,
            base: args,
            closure: Value::UNDEFINED,
            this: Value::UNDEFINED,
            new_target: Value::UNDEFINED,
            context: env,
            fn_context: env,
            construct: false,
            entry: true,
            accessor: false,
            caller_realm: self.vm.current,
            generator: Value::UNDEFINED,
        });
        self.run_frames()
    }

    /// What a slot holds, read through it if it is an import's reference.
    pub(crate) fn deref_import(&self, held: Value) -> Value {
        match held.as_reference() {
            Some((RefKind::Internal, i)) => match self.heap.internals.get(i) {
                Some(InternalCell::ImportRef { env, slot }) => {
                    self.slot(env.as_reference().map(|(_, e)| e), *slot as usize)
                }
                _ => held,
            },
            _ => held,
        }
    }

    /// `LdaImport`'s read: the binding an import's slot refers to, a
    /// ReferenceError while it is uninitialized.
    pub(crate) fn import_value(&mut self, held: Value, name: &str) -> Res<Value> {
        let v = self.deref_import(held);
        if v == Value::UNINITIALIZED {
            return Err(self.throw_error(
                ErrorType::ReferenceError,
                messages::before_initialization(name),
            ));
        }
        Ok(v)
    }

    /// A completion of a module's evaluation, for the embedder: its
    /// promise, or what stopped it.
    pub(crate) fn module_completion(&mut self, r: Res<Value>) -> Completion {
        match r {
            Ok(v) => Completion::Normal(v),
            Err(Abrupt::Throw) => Completion::Threw(self.vm.exception),
            Err(Abrupt::Terminate) => Completion::Terminated,
        }
    }

    // The namespace object's internal methods (section 10.4.6), for its
    // string keys; its symbol keys are an ordinary object's.

    /// The module a namespace object is of, if `o` is one.
    pub(crate) fn namespace_module(&self, o: u32) -> Option<Value> {
        let c = self.heap.objects.get(o)?;
        (c.kind() == ObjectKind::ModuleNamespace).then(|| c.internal().first().copied())?
    }

    fn namespace_target(&self, o: u32, key: PropertyKey) -> Option<Target> {
        let m = self.namespace_module(o)?;
        self.module(m)?
            .exports
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, t)| *t)
    }

    /// `[[Get]]` of a string key: the binding's value, read live (in its
    /// TDZ, the reference browser words it as a failed property read).
    pub(crate) fn namespace_get(&mut self, o: u32, key: PropertyKey) -> Res<Value> {
        self.namespace_value(o, key, true)
    }

    /// The binding's value; `read` for `[[Get]]`'s wording of its TDZ
    /// error, `[[GetOwnProperty]]`'s plain one otherwise.
    fn namespace_value(&mut self, o: u32, key: PropertyKey, read: bool) -> Res<Value> {
        let Some(t) = self.namespace_target(o, key) else {
            return Ok(Value::UNDEFINED);
        };
        match t {
            Target::Namespace(m) => self.module_namespace(m),
            Target::Binding(env, slot) => {
                let e = env.as_reference().map(|(_, e)| e);
                let v = self.slot(e, slot as usize);
                if v == Value::UNINITIALIZED {
                    let name = self.key_display(key);
                    let message = if read {
                        messages::namespace_tdz(&name)
                    } else {
                        messages::before_initialization(&name)
                    };
                    return Err(self.throw_error(ErrorType::ReferenceError, message));
                }
                Ok(v)
            }
        }
    }

    pub(crate) fn namespace_has(&self, o: u32, key: PropertyKey) -> bool {
        self.namespace_target(o, key).is_some()
    }

    /// `[[GetOwnProperty]]` of a string key.
    pub(crate) fn namespace_own(&mut self, o: u32, key: PropertyKey) -> Res<Option<OwnProperty>> {
        if !self.namespace_has(o, key) {
            return Ok(None);
        }
        let value = self.namespace_value(o, key, false)?;
        Ok(Some(OwnProperty::Data {
            value,
            writable: true,
            enumerable: true,
            configurable: false,
        }))
    }

    /// `[[DefineOwnProperty]]` of a string key.
    pub(crate) fn namespace_define(
        &mut self,
        o: u32,
        key: PropertyKey,
        d: &Descriptor,
    ) -> Res<bool> {
        let Some(OwnProperty::Data { value, .. }) = self.namespace_own(o, key)? else {
            return Ok(false);
        };
        if d.configurable == Some(true)
            || d.enumerable == Some(false)
            || d.get.is_some()
            || d.set.is_some()
            || d.writable == Some(false)
        {
            return Ok(false);
        }
        Ok(d.value
            .is_none_or(|v| crate::object::same_value(&self.heap, v, value)))
    }

    /// The string keys, sorted.
    pub(crate) fn namespace_keys(&self, o: u32) -> Vec<PropertyKey> {
        self.namespace_module(o)
            .and_then(|m| self.module(m))
            .map(|r| r.exports.iter().map(|(k, _)| *k).collect())
            .unwrap_or_default()
    }
}

// Dynamic import, `import.meta` and the synthetic modules (J4.7c).
impl Agent {
    /// Whether `v` reacts to a promise for a module: a module record (its
    /// code's promise) or a dynamic import (its load, then its
    /// evaluation).
    pub(crate) fn is_module_reaction(&self, v: Value) -> bool {
        let Some((RefKind::Internal, i)) = v.as_reference() else {
            return false;
        };
        matches!(
            self.heap.internals.get(i),
            Some(InternalCell::Module(_) | InternalCell::DynamicImport { .. })
        )
    }

    fn is_dynamic_import(&self, v: Value) -> bool {
        let Some((RefKind::Internal, i)) = v.as_reference() else {
            return false;
        };
        matches!(
            self.heap.internals.get(i),
            Some(InternalCell::DynamicImport { .. })
        )
    }

    /// GetActiveScriptOrModule for code of unit `u` (an eval's or a
    /// `Function`'s code is its maker's): the module, or undefined for a
    /// script's, and its URL.
    fn script_or_module(&self, u: u32) -> (Value, String) {
        let mut u = u;
        for _ in 0..=MAX_MODULE_DEPTH {
            match self.vm.unit(u).map(|i| &i.origin) {
                Some(Origin::Eval {
                    caller: Some((c, _, _)),
                    ..
                }) => u = *c,
                Some(Origin::Script(url)) => {
                    let m = self
                        .vm
                        .module_host
                        .records
                        .get(&u)
                        .copied()
                        .unwrap_or(Value::UNDEFINED);
                    return (m, url.to_string());
                }
                _ => break,
            }
        }
        (Value::UNDEFINED, String::new())
    }

    /// `import()` (section 13.3.10.1, EvaluateImportCall) in code of unit
    /// `u`: a new promise, rejected at once if the specifier or the
    /// options are refused, else the embedder's hook given the request.
    /// Cold: it runs from the interpreter's loop.
    #[cold]
    #[inline(never)]
    pub(crate) fn import_call(&mut self, u: u32, specifier: Value, options: Value) -> Res<Value> {
        let promise = self.new_promise()?;
        self.vm.temps.push(promise);
        let r = match self.import_request(u, specifier, options, promise) {
            Err(Abrupt::Throw) => {
                let e = std::mem::replace(&mut self.vm.exception, Value::UNDEFINED);
                self.reject_promise(promise, e)
            }
            r => r,
        };
        self.vm.temps.pop();
        r.map(|()| promise)
    }

    fn import_request(
        &mut self,
        u: u32,
        specifier: Value,
        options: Value,
        promise: Value,
    ) -> Res<()> {
        let text = self.text_units(specifier)?;
        let mut attributes: Vec<(String, String)> = Vec::new();
        if !options.is_undefined() {
            if options.as_object().is_none() {
                return Err(self.throw_error(
                    ErrorType::TypeError,
                    "The second argument to import() must be an object",
                ));
            }
            let with = self.name_key(crate::builtins::Name::Str("with"));
            let with = self.get_value(options, with)?;
            if !with.is_undefined() {
                if with.as_object().is_none() {
                    return Err(self
                        .throw_error(ErrorType::TypeError, "The 'with' option must be an object"));
                }
                // EnumerableOwnProperties(with, key): the keys first, then
                // each value.
                let mut keys = Vec::new();
                for key in self.own_property_keys(with)? {
                    if matches!(key, PropertyKey::Symbol(_)) {
                        continue;
                    }
                    if let Some(
                        OwnProperty::Data {
                            enumerable: true, ..
                        }
                        | OwnProperty::Accessor {
                            enumerable: true, ..
                        },
                    ) = self.own_property(with, key)?
                    {
                        keys.push(key);
                    }
                }
                for key in keys {
                    let v = self.get_value(with, key)?;
                    if v.as_string().is_none() {
                        return Err(self.throw_error(
                            ErrorType::TypeError,
                            "Import attribute value must be a string",
                        ));
                    }
                    let k = self.key_value(key)?;
                    let k = String::from_utf16_lossy(&self.string_units(k).unwrap_or_default());
                    let v = String::from_utf16_lossy(&self.string_units(v).unwrap_or_default());
                    attributes.push((k, v));
                }
            }
        }
        // The attributes this host takes: `type` (the reference browser's
        // only one).
        if let Some((k, _)) = attributes.iter().find(|(k, _)| k != "type") {
            let text = format!("Invalid attribute key \"{k}\".");
            return Err(self.throw_error(ErrorType::TypeError, text));
        }
        let Some(hook) = self.vm.module_host.import_hook.clone() else {
            return Err(self.throw_error(
                ErrorType::TypeError,
                "Cannot import a module: the embedder loads none",
            ));
        };
        let (referrer, url) = self.script_or_module(u);
        let host = &mut self.vm.module_host;
        let id = host.next_import;
        host.next_import += 1;
        host.pending.insert(id, (promise, referrer));
        let request = crate::embed::ModuleRequest {
            specifier: String::from_utf16_lossy(&text),
            attributes,
        };
        match crate::embed::call_import_hook(self, &hook, id, referrer, url, request) {
            Err(Abrupt::Throw) => {
                let e = std::mem::replace(&mut self.vm.exception, Value::UNDEFINED);
                self.finish_import(id, Err(e))
            }
            r => r,
        }
    }

    /// FinishLoadingImportedModule for a dynamic import: the embedder's
    /// answer to request `id`, a module (linked, or with every request
    /// given) or what to reject with. Its linking and evaluation follow
    /// in a job (ContinueDynamicImport). An id finished already, or
    /// never given, does nothing.
    pub(crate) fn finish_import(&mut self, id: u64, result: Result<Value, Value>) -> Res<()> {
        let Some((promise, _)) = self.vm.module_host.pending.remove(&id) else {
            return Ok(());
        };
        self.vm.temps.push(promise);
        let r = self.continue_import(promise, result);
        self.vm.temps.pop();
        r
    }

    fn continue_import(&mut self, promise: Value, result: Result<Value, Value>) -> Res<()> {
        let m = match result {
            Err(e) => return self.reject_promise(promise, e),
            Ok(m) => m,
        };
        if !self.is_module(m) {
            let _ = self.throw_error(ErrorType::TypeError, "The import hook gave no module");
            let e = std::mem::replace(&mut self.vm.exception, Value::UNDEFINED);
            return self.reject_promise(promise, e);
        }
        self.vm.temps.push(m);
        let r = (|| {
            let cell = self.alloc_internal(InternalCell::DynamicImport {
                promise,
                module: m,
                evaluating: false,
            })?;
            self.vm.temps.push(cell);
            let loaded = self.new_promise();
            let r = loaded.and_then(|loaded| {
                self.resolve_promise(loaded, Value::UNDEFINED)?;
                self.perform_then(loaded, cell, cell, None);
                Ok(())
            });
            self.vm.temps.pop();
            r
        })();
        self.vm.temps.pop();
        r
    }

    /// A dynamic import's reaction: its load done, the module linked and
    /// evaluated; that evaluation done, its namespace (or its error).
    fn import_settled(&mut self, cell: Value, value: Value, rejected: bool) -> Res<()> {
        let Some((RefKind::Internal, i)) = cell.as_reference() else {
            return Ok(());
        };
        let Some(InternalCell::DynamicImport {
            promise,
            module,
            evaluating,
        }) = self.heap.internals.get_mut(i)
        else {
            return Ok(());
        };
        let (promise, m, began) = (*promise, *module, *evaluating);
        *evaluating = true;
        let r = if began {
            if rejected {
                return self.reject_promise(promise, value);
            }
            self.module_namespace(m)
                .and_then(|ns| self.resolve_promise(promise, ns))
        } else if rejected {
            return self.reject_promise(promise, value);
        } else {
            let linked = if self.module(m).is_some_and(|r| r.status == Status::Unlinked) {
                self.link_module(m)
            } else {
                Ok(())
            };
            linked.and_then(|()| self.evaluate_module(m)).map(|p| {
                self.perform_then(p, cell, cell, None);
            })
        };
        match r {
            Err(Abrupt::Throw) => {
                let e = std::mem::replace(&mut self.vm.exception, Value::UNDEFINED);
                self.reject_promise(promise, e)
            }
            r => r,
        }
    }

    /// `import.meta` in code of unit `u` (section 13.3.12.1): its module's
    /// object, made at the first ask with no prototype, the embedder's
    /// hook filling it (HostGetImportMetaProperties and
    /// HostFinalizeImportMeta). Cold: it runs from the interpreter's loop.
    #[cold]
    #[inline(never)]
    pub(crate) fn import_meta(&mut self, u: u32) -> Res<Value> {
        let Some(&m) = self.vm.module_host.records.get(&u) else {
            return Err(self.throw_error(
                ErrorType::SyntaxError,
                "Cannot use 'import.meta' outside a module",
            ));
        };
        if let Some(r) = self.module(m)
            && !r.meta.is_undefined()
        {
            return Ok(r.meta);
        }
        let meta = self.alloc_object(ObjectCell::new(Value::NULL, ObjectKind::Ordinary))?;
        if let Some(r) = self.module_mut(m) {
            r.meta = meta;
        }
        if let Some(hook) = self.vm.module_host.meta_hook.clone() {
            crate::embed::call_meta_hook(self, &hook, m, meta)?;
        }
        Ok(meta)
    }

    /// A synthetic module whose one export, `default`, is `value`
    /// (CreateDefaultExportSyntheticModule, section 16.2.1.8): linked and
    /// evaluated as it is made. Made as a module of two lines whose code
    /// never runs, its binding given the value.
    pub(crate) fn default_export_module(&mut self, value: Value, url: &str) -> Res<Value> {
        self.vm.temps.push(value);
        let r = self.make_default_export_module(value, url);
        self.vm.temps.pop();
        r
    }

    fn make_default_export_module(&mut self, value: Value, url: &str) -> Res<Value> {
        let m = self.compile_module("var d;\nexport { d as default };\n", url)?;
        self.link_module(m)?;
        let slot = self.module_info(m).and_then(|code| {
            let name: Vec<u16> = "default".encode_utf16().collect();
            Self::info_of(&code)
                .local_exports
                .iter()
                .find(|(n, _)| **n == *name)
                .map(|(_, s)| *s)
        });
        let env = self.module(m).map_or(Value::UNDEFINED, |r| r.env);
        if let (Some(slot), Some((_, e))) = (slot, env.as_reference()) {
            self.set_slot(Some(e), slot as usize, value);
        }
        if let Some(r) = self.module_mut(m) {
            r.status = Status::Evaluated;
            r.cycle_root = m;
        }
        Ok(m)
    }

    /// A JSON module (section 16.2.1.8, ParseJSONModule): `source` parsed
    /// as `JSON.parse` would, the default export of a synthetic module; a
    /// SyntaxError as `JSON.parse` would throw.
    pub(crate) fn json_module(&mut self, source: &str, url: &str) -> Res<Value> {
        let units: Vec<u16> = source.encode_utf16().collect();
        let v = self.parse_json_module(&units)?;
        self.default_export_module(v, url)
    }
}
