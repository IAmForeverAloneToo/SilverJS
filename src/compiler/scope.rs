//! Scope analysis: where each binding lives.
//!
//! One iterative walk over the tree (a stack of work items, never a
//! recursion) makes the scopes, declares their bindings (hoisting `var`
//! and function declarations as ECMA-262's declaration instantiation
//! does) and records every name referenced and every direct `eval`.
//! Then the references are resolved against the finished scopes, and a
//! binding a closure, `eval` or `with` can reach is marked captured.
//! Last, each binding is given its place: a register of its function's
//! frame, a slot of its scope's environment if captured, or a global
//! looked up by name (a script's top-level declarations).
//!
//! `this` and `new.target` are resolved like names (the names cannot be
//! identifiers): an arrow's lie in the function around it, and are
//! stored in that function's environment only when an arrow captures
//! them. `arguments` is made in a function that references it.

use std::collections::HashMap;

use crate::ast::{
    AssignTarget, Body, ClassId, ExportDecl, Expr, ExprId, ForHead, ForInit, FuncId, FuncKind,
    ImportAttribute, ImportDecl, ImportSpec, MemberProp, ModuleString, Pat, PatId, Program,
    PropKey, Spreadable, Stmt, StmtId, VarDecl, VarKind,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct ScopeId(pub u32);

/// The node a scope belongs to, by which the code generator finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ScopeKey {
    Program,
    Func(FuncId),
    /// The body of a function whose parameters hold expressions.
    Body(FuncId),
    /// A named function expression's own name, around its function.
    FuncName(FuncId),
    /// A block, a `for` statement's `let` or `const` head, a `switch`'s
    /// cases, a `with`'s body.
    Stmt(StmtId),
    TryBlock(StmtId),
    Catch(StmtId),
    /// A catch block whose parameter is a pattern: its lexical names in
    /// a scope of their own, inside the parameter's (section 14.15.2:
    /// the block's environment is made after the parameter's, so a
    /// closure in a parameter's initializer does not see them).
    CatchBody(StmtId),
    Finally(StmtId),
    Class(ClassId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScopeKind {
    Script,
    /// Eval code's top level: its own scope, whose `var`s and functions
    /// are its caller's when it is sloppy.
    Eval,
    /// A module's top level: every binding in its environment, where
    /// the modules that import from it read them.
    Module,
    Function {
        arrow: bool,
    },
    /// The body of a function whose parameters hold expressions: its own
    /// variable environment (section 10.2.11, step 28), so that closures
    /// in the parameters see none of its `var`s, and a direct eval in the
    /// parameters declares its `var`s in the function's scope, outside it.
    Body,
    FuncName {
        function: ScopeId,
    },
    Block,
    Catch,
    Loop,
    Switch,
    With,
    Class,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BindingKind {
    Var,
    Let,
    Const,
    /// A function declaration's name (var-like at a function's top level,
    /// lexical in a block).
    Function,
    Param,
    CatchParam,
    /// A named function expression's own name: immutable.
    FuncSelf,
    Class,
    This,
    NewTarget,
    Arguments,
    /// A method's home object (`%home`), which `super.x` reads from.
    Home,
    /// The running function itself (`%fn`), whose prototype `super()`
    /// constructs.
    FunctionObject,
    /// A class's private name (`#x`): made when the class is, before
    /// anything in it can read it.
    Private,
    /// A module's import of another module's binding: its slot holds a
    /// reference to that binding, read through it (immutable).
    Import,
    /// A module's import of another module's namespace object: set when
    /// the module is linked (immutable).
    ImportNamespace,
}

impl Binding {
    /// A parameter of a list that is not simple: uninitialized until its
    /// own element is bound (its TDZ ends at `tdz_end`).
    pub(crate) fn param_tdz(&self) -> bool {
        self.kind == BindingKind::Param && self.tdz_end > 0
    }
}

impl BindingKind {
    /// Starts uninitialized (a temporal dead zone).
    pub(crate) fn lexical(self) -> bool {
        matches!(
            self,
            BindingKind::Let | BindingKind::Const | BindingKind::Class
        )
    }
}

/// Where a binding lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Loc {
    Unassigned,
    Register(u32),
    /// A slot of its scope's environment (for a named function
    /// expression's own name, of its function's environment).
    Slot(u32),
    /// A script's top-level declaration, by name.
    Global,
    /// `this` or `new.target` read from the frame (not captured).
    Intrinsic,
    /// A sloppy eval's `var` or function, made in its caller's variable
    /// environment and found by name.
    Dynamic,
}

#[derive(Debug, Clone)]
pub(crate) struct Binding {
    pub name: Box<str>,
    pub kind: BindingKind,
    pub captured: bool,
    pub loc: Loc,
    /// Where its declaration ends: a reference from its own function past
    /// it, outside a `switch`, needs no TDZ check.
    pub tdz_end: u32,
    /// A parameter's position (the last, for a repeated name).
    pub param: Option<u32>,
    /// The function declaration that initializes it at its scope's entry
    /// (the last, for a repeated name).
    pub func: Option<FuncId>,
}

#[derive(Debug, Clone)]
pub(crate) struct Scope {
    pub kind: ScopeKind,
    pub parent: Option<ScopeId>,
    /// The function it belongs to, an index of [`Analysis::functions`].
    pub func: u32,
    pub names: HashMap<Box<str>, u32>,
    pub bindings: Vec<Binding>,
    /// A sloppy direct `eval` may declare `var`s in it, or it is a
    /// `with`: a name not found by its end is looked up at run time.
    pub dynamic: bool,
    /// It is the variable scope of a direct `eval`.
    pub has_eval: bool,
    /// It has an environment at run time.
    pub has_env: bool,
    /// Its environment's slots: names, whether each is lexical, and
    /// what an assignment by name meets ([`ScopeInfo::constant`]).
    pub slots: Vec<(Box<str>, bool, u8)>,
}

#[derive(Debug, Clone)]
pub(crate) struct FunctionInfo {
    pub scope: ScopeId,
    pub func: Option<FuncId>,
    pub strict: bool,
    pub arrow: bool,
    pub param_count: u32,
    /// The registers its bindings take, parameters' included.
    pub registers: u32,
    /// Its `arguments` object maps to its parameters' slots.
    pub mapped_arguments: bool,
    /// A derived class's constructor: its `this` is bound by `super()`.
    pub derived: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Analysis {
    pub scopes: Vec<Scope>,
    pub functions: Vec<FunctionInfo>,
    pub keys: HashMap<ScopeKey, ScopeId>,
    pub func_index: HashMap<FuncId, u32>,
    /// Each class constructor's class, whose instance elements it (or
    /// its `super()`) initializes.
    pub ctor_class: HashMap<FuncId, ClassId>,
    /// The function declarations of sloppy blocks that are also a `var`
    /// of their function or script (Annex B.3.2): set to the block's
    /// binding where the declaration stands.
    pub annex_b: std::collections::HashSet<FuncId>,
    /// A module's requests, imports and exports.
    pub module: Option<ModuleShape>,
}

/// A specifier and its import attributes (key, value), sorted by key.
pub(crate) type Request = (ModuleString, Vec<(ModuleString, ModuleString)>);

/// What a module asks for and gives, as ParseModule finds it (section
/// 16.2.1.6.1), with local names for the code generator to place.
#[derive(Debug, Clone, Default)]
pub(crate) struct ModuleShape {
    /// Its requests in source order, each once.
    pub requests: Vec<Request>,
    /// An import: its request, the name imported (`None`: the module's
    /// namespace) and the local binding.
    pub imports: Vec<(u32, Option<ModuleString>, Box<str>)>,
    /// A name exported from a local binding: (exported, local).
    pub locals: Vec<(ModuleString, Box<str>)>,
    /// A name re-exported from a request: (exported, request, the name
    /// imported; `None` for `export * as ns`).
    pub indirect: Vec<(ModuleString, u32, Option<ModuleString>)>,
    /// `export * from`: its requests.
    pub stars: Vec<u32>,
    /// Whether its own code awaits (`await`, `for await`, `await using`
    /// outside any function): [[HasTLA]].
    pub has_tla: bool,
}

/// Where a name resolves, from a scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Register(u32),
    /// The slot `slot` of the environment `depth` hops out.
    Slot {
        depth: u32,
        slot: u32,
    },
    Global,
    /// Looked up by name at run time (past a `with` or a sloppy `eval`).
    Dynamic,
    /// `this` or `new.target` of the frame.
    Intrinsic,
    /// `this` at a script's top level.
    GlobalThis,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Resolved {
    pub place: Place,
    pub kind: Option<BindingKind>,
    pub tdz_end: u32,
    pub same_function: bool,
    pub in_switch: bool,
    /// A derived class's constructor's `this`: uninitialized until its
    /// `super()`, so every read checks it.
    pub uninit_this: bool,
}

/// The names a non-arrow function's own scope holds for the arrows in
/// it: `this`, `new.target`, its home object and itself.
fn is_special(name: &str) -> bool {
    matches!(name, "this" | "new.target" | "%home" | "%fn")
}

/// Scopes, bindings and functions are made by pushes and never removed,
/// and named by the indices those pushes gave: in bounds by
/// construction, as the tree's ids are.
#[allow(clippy::indexing_slicing)]
impl Analysis {
    pub(crate) fn scope(&self, s: ScopeId) -> &Scope {
        &self.scopes[s.0 as usize]
    }

    fn scope_mut(&mut self, s: ScopeId) -> &mut Scope {
        &mut self.scopes[s.0 as usize]
    }

    pub(crate) fn function(&self, f: u32) -> &FunctionInfo {
        &self.functions[f as usize]
    }

    pub(crate) fn key(&self, key: ScopeKey) -> Option<ScopeId> {
        self.keys.get(&key).copied()
    }

    /// Where `name` resolves from `from` when only the bindings of
    /// `target` and the scopes around it count (a block function's `var`
    /// of Annex B, past the block's own binding).
    pub(crate) fn resolve_past(&self, from: ScopeId, name: &str, target: ScopeId) -> Resolved {
        let depth = self.envs_between(from, target);
        let mut r = self.resolve(target, name);
        if let Place::Slot { depth: d, slot } = r.place {
            r.place = Place::Slot {
                depth: d + depth,
                slot,
            };
        }
        r
    }

    /// The environments made from `from` out to `target`, not counting
    /// `target`'s own.
    pub(crate) fn envs_between(&self, from: ScopeId, target: ScopeId) -> u32 {
        let mut depth = 0u32;
        let mut cur = from;
        while cur != target {
            let scope = self.scope(cur);
            if scope.has_env {
                depth += 1;
            }
            match scope.parent {
                Some(p) => cur = p,
                None => break,
            }
        }
        depth
    }

    /// Where `name` resolves from `from`, as the code generator needs it.
    pub(crate) fn resolve(&self, from: ScopeId, name: &str) -> Resolved {
        let special = is_special(name);
        let here = self.scope(from).func;
        let mut depth = 0u32;
        let mut dynamic = false;
        let mut cur = Some(from);
        let none = |place| Resolved {
            place,
            kind: None,
            tdz_end: 0,
            same_function: false,
            in_switch: false,
            uninit_this: false,
        };
        while let Some(c) = cur {
            let scope = self.scope(c);
            if let Some(&i) = scope.names.get(name) {
                if dynamic && !special {
                    return none(Place::Dynamic);
                }
                let b = &scope.bindings[i as usize];
                let place = match b.loc {
                    Loc::Register(r) => Place::Register(r),
                    Loc::Slot(slot) => {
                        // A function's own name lives in the function's
                        // environment, which `depth` has already passed.
                        let depth = match scope.kind {
                            ScopeKind::FuncName { .. } => depth.saturating_sub(1),
                            _ => depth,
                        };
                        Place::Slot { depth, slot }
                    }
                    Loc::Global => Place::Global,
                    Loc::Dynamic => Place::Dynamic,
                    Loc::Intrinsic | Loc::Unassigned => Place::Intrinsic,
                };
                return Resolved {
                    place,
                    kind: Some(b.kind),
                    tdz_end: b.tdz_end,
                    same_function: scope.func == here,
                    in_switch: scope.kind == ScopeKind::Switch,
                    uninit_this: b.kind == BindingKind::This
                        && self.functions[scope.func as usize].derived,
                };
            }
            if special && scope.kind == (ScopeKind::Function { arrow: false }) {
                // Not referenced where the analysis looked: the frame's.
                return none(Place::Intrinsic);
            }
            if scope.dynamic && !special {
                dynamic = true;
            }
            if scope.has_env {
                depth += 1;
            }
            cur = scope.parent;
        }
        let eval = self
            .scopes
            .first()
            .is_some_and(|s| s.kind == ScopeKind::Eval);
        let module = self
            .scopes
            .first()
            .is_some_and(|s| s.kind == ScopeKind::Module);
        if name == "this" && module {
            // A module's `this`: undefined, its frame's.
            none(Place::Intrinsic)
        } else if name == "this" && !eval {
            none(Place::GlobalThis)
        } else if special && !(eval && matches!(name, "%home" | "%fn")) {
            // Eval code's `this` and `new.target`: its caller's, which
            // its frame is given. Its home object and function are its
            // caller's bindings, found by name.
            none(Place::Intrinsic)
        } else if dynamic || eval {
            none(Place::Dynamic)
        } else {
            none(Place::Global)
        }
    }
}

/// A walk's work item.
#[derive(Debug, Clone, Copy)]
enum Item {
    Stmt(StmtId),
    Expr(ExprId),
    Pat(PatId, Target),
    /// A function; `true` for an expression whose name binds inside it.
    Func(FuncId, bool),
    Class(ClassId),
    /// Makes a scope made earlier current (a `try`'s, a `switch`'s).
    Enter(ScopeId),
    Leave,
}

#[derive(Debug, Clone, Copy)]
enum Target {
    Declare(BindingKind, u32, Option<u32>),
    Assign,
}

struct Walker<'a> {
    program: &'a Program,
    a: Analysis,
    work: Vec<Item>,
    current: Vec<ScopeId>,
    refs: Vec<(ScopeId, crate::ast::Name)>,
    evals: Vec<ScopeId>,
    /// The function declarations met in blocks, with their block.
    block_functions: Vec<(ScopeId, FuncId)>,
    /// The catch scopes whose parameter is a pattern (B.3.4: only a
    /// plain one may share its name with a block function's `var`).
    pattern_catches: std::collections::HashSet<ScopeId>,
}

/// Analyzes a script.
pub(crate) fn analyze(program: &Program) -> Analysis {
    analyze_as(program, ScopeKind::Script)
}

/// Analyzes eval code.
pub(crate) fn analyze_eval(program: &Program) -> Analysis {
    analyze_as(program, ScopeKind::Eval)
}

/// Analyzes a module.
pub(crate) fn analyze_module(program: &Program) -> Analysis {
    analyze_as(program, ScopeKind::Module)
}

fn analyze_as(program: &Program, top_kind: ScopeKind) -> Analysis {
    let mut w = Walker {
        program,
        a: Analysis::default(),
        work: Vec::new(),
        current: Vec::new(),
        refs: Vec::new(),
        evals: Vec::new(),
        block_functions: Vec::new(),
        pattern_catches: std::collections::HashSet::new(),
    };
    w.a.functions.push(FunctionInfo {
        scope: ScopeId(0),
        func: None,
        strict: program.strict,
        arrow: false,
        param_count: 0,
        registers: 0,
        mapped_arguments: false,
        derived: false,
    });
    let top = w.new_scope(top_kind, None, 0, ScopeKey::Program);
    if top_kind == ScopeKind::Module {
        w.a.module = Some(ModuleShape::default());
    }
    w.current.push(top);
    w.push_stmts(&program.body);
    w.run();
    w.annex_b();
    w.resolve_all();
    w.place_all();
    w.a
}

/// As for [`Analysis`]: every index was given by a push.
#[allow(clippy::indexing_slicing)]
impl<'a> Walker<'a> {
    fn cur(&self) -> ScopeId {
        self.current.last().copied().unwrap_or(ScopeId(0))
    }

    fn new_scope(
        &mut self,
        kind: ScopeKind,
        parent: Option<ScopeId>,
        func: u32,
        key: ScopeKey,
    ) -> ScopeId {
        let id = ScopeId(u32::try_from(self.a.scopes.len()).unwrap_or(u32::MAX));
        self.a.scopes.push(Scope {
            kind,
            parent,
            func,
            names: HashMap::new(),
            bindings: Vec::new(),
            dynamic: kind == ScopeKind::With,
            has_eval: false,
            has_env: false,
            slots: Vec::new(),
        });
        self.a.keys.insert(key, id);
        id
    }

    /// Enters a scope of the current function; its `Leave` is pushed.
    fn enter(&mut self, kind: ScopeKind, key: ScopeKey) {
        let parent = self.cur();
        let func = self.a.scope(parent).func;
        let s = self.new_scope(kind, Some(parent), func, key);
        self.current.push(s);
        self.work.push(Item::Leave);
    }

    fn push_stmts(&mut self, stmts: &[StmtId]) {
        for s in stmts.iter().rev() {
            self.work.push(Item::Stmt(*s));
        }
    }

    /// The nearest scope `var` declarations go to.
    /// Annex B.3.2 and B.3.3: each plain function declared in a sloppy
    /// block is also a `var` of its function or script, where a `var` of
    /// its name would not clash with a lexical declaration around it (or
    /// a parameter).
    fn annex_b(&mut self) {
        for (block, fid) in std::mem::take(&mut self.block_functions) {
            let f = self.program.ast.func(fid);
            let Some(name) = f.name.as_ref().map(|n| n.name.clone()) else {
                continue;
            };
            // Sloppy code around it (the function itself may be strict).
            let around = self.a.scope(block).func;
            if f.is_async || f.is_generator || self.a.functions[around as usize].strict {
                continue;
            }
            let vs = self.var_scope(block);
            // A function's `arguments` is never hoisted.
            if &*name == "arguments"
                && matches!(
                    self.a.scope(vs).kind,
                    ScopeKind::Function { .. } | ScopeKind::Body
                )
            {
                continue;
            }
            let pattern_catches = &self.pattern_catches;
            let clash = |kind: BindingKind, s: ScopeId, at_top: bool| match kind {
                BindingKind::Let | BindingKind::Const | BindingKind::Class => true,
                BindingKind::Function => !at_top,
                BindingKind::Param => at_top,
                BindingKind::CatchParam => pattern_catches.contains(&s),
                _ => false,
            };
            let mut at = self.a.scope(block).parent;
            let mut ok = true;
            while let Some(s) = at {
                let scope = self.a.scope(s);
                if let Some(&i) = scope.names.get(&*name)
                    && clash(scope.bindings[i as usize].kind, s, s == vs)
                {
                    ok = false;
                    break;
                }
                if s == vs {
                    break;
                }
                at = scope.parent;
            }
            // A body's parameters are its function's, past it.
            if ok
                && self.a.scope(vs).kind == ScopeKind::Body
                && let Some(p) = self.a.scope(vs).parent
                && let Some(&i) = self.a.scope(p).names.get(&*name)
                && self.a.scope(p).bindings[i as usize].kind == BindingKind::Param
            {
                ok = false;
            }
            if !ok {
                continue;
            }
            self.declare(vs, &name, BindingKind::Var, 0, None, None);
            self.a.annex_b.insert(fid);
        }
    }

    fn var_scope(&self, from: ScopeId) -> ScopeId {
        let mut s = from;
        loop {
            let scope = self.a.scope(s);
            match (scope.kind, scope.parent) {
                (
                    ScopeKind::Script
                    | ScopeKind::Eval
                    | ScopeKind::Module
                    | ScopeKind::Function { .. }
                    | ScopeKind::Body,
                    _,
                )
                | (_, None) => return s,
                (_, Some(p)) => s = p,
            }
        }
    }

    fn declare(
        &mut self,
        s: ScopeId,
        name: &str,
        kind: BindingKind,
        tdz_end: u32,
        param: Option<u32>,
        func: Option<FuncId>,
    ) {
        let scope = self.a.scope_mut(s);
        if let Some(&i) = scope.names.get(name) {
            // A name declared again where that is allowed (`var` twice, a
            // function and a `var`, a repeated parameter): one binding.
            let b = &mut scope.bindings[i as usize];
            if param.is_some() {
                b.param = param;
            }
            if func.is_some() {
                b.func = func;
            }
            return;
        }
        let i = u32::try_from(scope.bindings.len()).unwrap_or(u32::MAX);
        scope.bindings.push(Binding {
            name: name.into(),
            kind,
            captured: false,
            loc: Loc::Unassigned,
            tdz_end,
            param,
            func,
        });
        scope.names.insert(name.into(), i);
    }

    /// An `await` of the current function: a module's own, [[HasTLA]].
    fn note_await(&mut self) {
        if self.a.scope(self.cur()).func == 0
            && let Some(m) = self.a.module.as_mut()
        {
            m.has_tla = true;
        }
    }

    fn var_decl(&mut self, decl: &VarDecl, end: u32) {
        if decl.kind == VarKind::AwaitUsing {
            self.note_await();
        }
        let kind = match decl.kind {
            VarKind::Var => BindingKind::Var,
            VarKind::Let => BindingKind::Let,
            VarKind::Const | VarKind::Using | VarKind::AwaitUsing => BindingKind::Const,
        };
        for d in decl.decls.iter().rev() {
            if let Some(init) = d.init {
                self.work.push(Item::Expr(init));
            }
            self.work
                .push(Item::Pat(d.target, Target::Declare(kind, end, None)));
        }
    }

    /// A module request's index: `source` with `attributes`, each request
    /// once (ModuleRequestsEqual: the same specifier and attributes).
    fn request(&mut self, source: &ModuleString, attributes: &[ImportAttribute]) -> u32 {
        let mut attrs: Vec<(ModuleString, ModuleString)> = attributes
            .iter()
            .map(|a| (a.key.clone(), a.value.clone()))
            .collect();
        attrs.sort();
        let Some(m) = self.a.module.as_mut() else {
            return 0;
        };
        let request = (source.clone(), attrs);
        let i = match m.requests.iter().position(|r| *r == request) {
            Some(i) => i,
            None => {
                m.requests.push(request);
                m.requests.len() - 1
            }
        };
        u32::try_from(i).unwrap_or(u32::MAX)
    }

    /// An import declaration: its bindings, in the module's scope, each a
    /// reference to what it imports.
    fn import_decl(&mut self, decl: &ImportDecl) {
        let request = self.request(&decl.source, &decl.attributes);
        let top = self.cur();
        for spec in &decl.specs {
            let (name, local, kind) = match spec {
                ImportSpec::Default(id) => (Some(utf16("default")), &id.name, BindingKind::Import),
                ImportSpec::Namespace(id) => (None, &id.name, BindingKind::ImportNamespace),
                ImportSpec::Named { name, local } => {
                    (Some(name.clone()), &local.name, BindingKind::Import)
                }
            };
            self.declare(top, local, kind, 0, None, None);
            if let Some(m) = self.a.module.as_mut() {
                m.imports.push((request, name, local.as_ref().into()));
            }
        }
    }

    /// An export declaration: what it declares, as any declaration, and
    /// what it exports.
    fn export_decl(&mut self, decl: &ExportDecl, end: u32) {
        let ast = &self.program.ast;
        let top = self.cur();
        let mut locals: Vec<(ModuleString, Box<str>)> = Vec::new();
        match decl {
            ExportDecl::Decl(s) => {
                let mut names = Vec::new();
                match &ast.stmt(*s).kind {
                    Stmt::Var(v) => {
                        for d in &v.decls {
                            bound_names(ast, d.target, &mut names);
                        }
                    }
                    Stmt::Function(f) => {
                        names.extend(ast.func(*f).name.iter().map(|n| n.name.clone()))
                    }
                    Stmt::Class(c) => {
                        names.extend(ast.class(*c).name.iter().map(|n| n.name.clone()))
                    }
                    _ => {}
                }
                for n in names {
                    locals.push((utf16(&n), n.as_ref().into()));
                }
                self.work.push(Item::Stmt(*s));
            }
            ExportDecl::DefaultDecl(s) => match &ast.stmt(*s).kind {
                Stmt::Function(f) => match &ast.func(*f).name {
                    Some(n) => {
                        locals.push((utf16("default"), n.name.as_ref().into()));
                        self.work.push(Item::Stmt(*s));
                    }
                    None => {
                        let f = *f;
                        self.declare(top, DEFAULT, BindingKind::Function, 0, None, Some(f));
                        locals.push((utf16("default"), DEFAULT.into()));
                        self.work.push(Item::Func(f, false));
                    }
                },
                Stmt::Class(c) => match &ast.class(*c).name {
                    Some(n) => {
                        locals.push((utf16("default"), n.name.as_ref().into()));
                        self.work.push(Item::Stmt(*s));
                    }
                    None => {
                        let c = *c;
                        self.declare(top, DEFAULT, BindingKind::Class, end, None, None);
                        locals.push((utf16("default"), DEFAULT.into()));
                        self.work.push(Item::Class(c));
                    }
                },
                _ => self.work.push(Item::Stmt(*s)),
            },
            ExportDecl::DefaultExpr(e) => {
                self.declare(top, DEFAULT, BindingKind::Let, end, None, None);
                locals.push((utf16("default"), DEFAULT.into()));
                self.work.push(Item::Expr(*e));
            }
            ExportDecl::Named {
                specs,
                source: None,
                ..
            } => {
                for spec in specs {
                    let local: Box<str> = String::from_utf16_lossy(&spec.local).into();
                    // Its binding is resolved as any reference is.
                    self.refs.push((top, local.as_ref().into()));
                    locals.push((spec.exported.clone(), local));
                }
            }
            ExportDecl::Named {
                specs,
                source: Some(source),
                attributes,
            } => {
                let request = self.request(source, attributes);
                if let Some(m) = self.a.module.as_mut() {
                    for spec in specs {
                        m.indirect
                            .push((spec.exported.clone(), request, Some(spec.local.clone())));
                    }
                }
            }
            ExportDecl::All {
                exported,
                source,
                attributes,
            } => {
                let request = self.request(source, attributes);
                if let Some(m) = self.a.module.as_mut() {
                    match exported {
                        Some(n) => m.indirect.push((n.clone(), request, None)),
                        None => m.stars.push(request),
                    }
                }
            }
        }
        if let Some(m) = self.a.module.as_mut() {
            m.locals.extend(locals);
        }
    }

    fn run(&mut self) {
        let ast = &self.program.ast;
        while let Some(item) = self.work.pop() {
            match item {
                Item::Leave => {
                    self.current.pop();
                }
                Item::Enter(s) => self.current.push(s),
                Item::Stmt(id) => self.stmt(id),
                Item::Expr(id) => self.expr(id),
                Item::Pat(id, target) => match &ast.pat(id).kind {
                    Pat::Ident(ident) => match target {
                        Target::Declare(kind, end, param) => {
                            let s = if kind == BindingKind::Var {
                                self.var_scope(self.cur())
                            } else {
                                self.cur()
                            };
                            self.declare(s, &ident.name, kind, end, param, None);
                        }
                        Target::Assign => self.refs.push((self.cur(), ident.name.clone())),
                    },
                    Pat::Expr(e) => self.work.push(Item::Expr(*e)),
                    Pat::Object { props, rest } => {
                        let target = match target {
                            Target::Declare(kind, end, Some(_)) => Target::Declare(kind, end, None),
                            t => t,
                        };
                        if let Some(r) = rest {
                            self.work.push(Item::Pat(*r, target));
                        }
                        for p in props.iter().rev() {
                            self.work.push(Item::Pat(p.value.target, target));
                            if let Some(d) = p.value.default {
                                self.work.push(Item::Expr(d));
                            }
                            if let PropKey::Computed(e) = p.key {
                                self.work.push(Item::Expr(e));
                            }
                        }
                    }
                    Pat::Array { elems, rest } => {
                        let target = match target {
                            Target::Declare(kind, end, Some(_)) => Target::Declare(kind, end, None),
                            t => t,
                        };
                        if let Some(r) = rest {
                            self.work.push(Item::Pat(*r, target));
                        }
                        for e in elems.iter().rev().flatten() {
                            self.work.push(Item::Pat(e.target, target));
                            if let Some(d) = e.default {
                                self.work.push(Item::Expr(d));
                            }
                        }
                    }
                },
                Item::Func(id, named_expr) => self.func(id, named_expr),
                Item::Class(id) => {
                    let class = ast.class(id);
                    self.enter(ScopeKind::Class, ScopeKey::Class(id));
                    let s = self.cur();
                    for m in &class.members {
                        if let PropKey::Private(p) = &m.key {
                            let name = format!("#{}", p.name);
                            self.declare(s, &name, BindingKind::Private, 0, None, None);
                        }
                    }
                    if let Some(c) = class.constructor {
                        self.a.ctor_class.insert(c, id);
                    }
                    if let Some(name) = &class.name {
                        // Initialized when the class is made: its heritage
                        // and computed keys see it in its TDZ.
                        let end = class.span.end;
                        self.declare(s, &name.name, BindingKind::Const, end, None, None);
                    }
                    for m in class.members.iter().rev() {
                        if let Some(f) = m.value {
                            self.work.push(Item::Func(f, false));
                        }
                        if let PropKey::Computed(e) = m.key {
                            self.work.push(Item::Expr(e));
                        }
                    }
                    if let Some(c) = class.constructor {
                        self.work.push(Item::Func(c, false));
                    }
                    if let Some(e) = class.extends {
                        self.work.push(Item::Expr(e));
                    }
                }
            }
        }
    }

    fn stmt(&mut self, id: StmtId) {
        let ast = &self.program.ast;
        let node = ast.stmt(id);
        let end = node.span.end;
        match &node.kind {
            Stmt::Expr(e) | Stmt::Throw(e) => self.work.push(Item::Expr(*e)),
            Stmt::Return(e) => {
                if let Some(e) = e {
                    self.work.push(Item::Expr(*e));
                }
            }
            Stmt::Var(decl) => self.var_decl(decl, end),
            Stmt::Function(f) => {
                let func = ast.func(*f);
                let cur = self.cur();
                // Var-like at a function's top level, lexical in a block:
                // either way made at its scope's entry.
                if let Some(name) = &func.name {
                    self.declare(cur, &name.name, BindingKind::Function, 0, None, Some(*f));
                }
                if self.var_scope(cur) != cur {
                    self.block_functions.push((cur, *f));
                }
                self.work.push(Item::Func(*f, false));
            }
            Stmt::Class(c) => {
                if let Some(name) = &ast.class(*c).name {
                    let cur = self.cur();
                    self.declare(cur, &name.name, BindingKind::Class, end, None, None);
                }
                self.work.push(Item::Class(*c));
            }
            Stmt::Block(stmts) => {
                self.enter(ScopeKind::Block, ScopeKey::Stmt(id));
                self.push_stmts(stmts);
            }
            Stmt::Empty | Stmt::Debugger | Stmt::Break(_) | Stmt::Continue(_) => {}
            Stmt::If {
                test,
                consequent,
                alternate,
            } => {
                if let Some(a) = alternate {
                    self.work.push(Item::Stmt(*a));
                }
                self.work.push(Item::Stmt(*consequent));
                self.work.push(Item::Expr(*test));
            }
            Stmt::For {
                init,
                test,
                update,
                body,
            } => {
                if let Some(ForInit::Var(decl)) = init
                    && decl.kind != VarKind::Var
                {
                    self.enter(ScopeKind::Loop, ScopeKey::Stmt(id));
                }
                self.work.push(Item::Stmt(*body));
                if let Some(u) = update {
                    self.work.push(Item::Expr(*u));
                }
                if let Some(t) = test {
                    self.work.push(Item::Expr(*t));
                }
                match init {
                    Some(ForInit::Var(decl)) => self.var_decl(decl, end),
                    Some(ForInit::Expr(e)) => self.work.push(Item::Expr(*e)),
                    None => {}
                }
            }
            Stmt::ForIn { left, right, body }
            | Stmt::ForOf {
                left, right, body, ..
            } => {
                if let Stmt::ForOf { is_await: true, .. } = &node.kind {
                    self.note_await();
                }
                if let ForHead::Var(decl) = left
                    && decl.kind != VarKind::Var
                {
                    self.enter(ScopeKind::Loop, ScopeKey::Stmt(id));
                }
                self.work.push(Item::Stmt(*body));
                self.work.push(Item::Expr(*right));
                match left {
                    ForHead::Var(decl) => self.var_decl(decl, end),
                    ForHead::Pattern(p) => self.work.push(Item::Pat(*p, Target::Assign)),
                }
            }
            Stmt::While { test, body } | Stmt::DoWhile { body, test } => {
                self.work.push(Item::Stmt(*body));
                self.work.push(Item::Expr(*test));
            }
            Stmt::Try {
                block,
                handler,
                finalizer,
            } => {
                // Three sibling scopes, entered in turn; pushed last first.
                if let Some(f) = finalizer {
                    let s = self.sibling(ScopeKind::Block, ScopeKey::Finally(id));
                    self.work.push(Item::Leave);
                    self.push_stmts(f);
                    self.work.push(Item::Enter(s));
                }
                if let Some(c) = handler {
                    let s = self.sibling(ScopeKind::Catch, ScopeKey::Catch(id));
                    self.work.push(Item::Leave);
                    let pattern = c
                        .param
                        .is_some_and(|p| !matches!(self.program.ast.pat(p).kind, Pat::Ident(_)));
                    if pattern {
                        let func = self.a.scope(s).func;
                        let b = self.new_scope(
                            ScopeKind::Block,
                            Some(s),
                            func,
                            ScopeKey::CatchBody(id),
                        );
                        self.work.push(Item::Leave);
                        self.push_stmts(&c.body);
                        self.work.push(Item::Enter(b));
                    } else {
                        self.push_stmts(&c.body);
                    }
                    if let Some(p) = c.param {
                        if pattern {
                            self.pattern_catches.insert(s);
                        }
                        self.work.push(Item::Pat(
                            p,
                            Target::Declare(BindingKind::CatchParam, 0, None),
                        ));
                    }
                    self.work.push(Item::Enter(s));
                }
                let s = self.sibling(ScopeKind::Block, ScopeKey::TryBlock(id));
                self.work.push(Item::Leave);
                self.push_stmts(block);
                self.work.push(Item::Enter(s));
            }
            Stmt::Switch {
                discriminant,
                cases,
            } => {
                let s = self.sibling(ScopeKind::Switch, ScopeKey::Stmt(id));
                self.work.push(Item::Leave);
                for c in cases.iter().rev() {
                    self.push_stmts(&c.body);
                    if let Some(t) = c.test {
                        self.work.push(Item::Expr(t));
                    }
                }
                self.work.push(Item::Enter(s));
                self.work.push(Item::Expr(*discriminant));
            }
            Stmt::Labeled { body, .. } => self.work.push(Item::Stmt(*body)),
            Stmt::With { object, body } => {
                let s = self.sibling(ScopeKind::With, ScopeKey::Stmt(id));
                self.work.push(Item::Leave);
                self.work.push(Item::Stmt(*body));
                self.work.push(Item::Enter(s));
                self.work.push(Item::Expr(*object));
            }
            Stmt::Import(decl) => self.import_decl(decl),
            Stmt::Export(decl) => self.export_decl(decl, end),
        }
    }

    /// A scope of the current function, made now, entered by an
    /// [`Item::Enter`] pushed after it.
    fn sibling(&mut self, kind: ScopeKind, key: ScopeKey) -> ScopeId {
        let parent = self.cur();
        let func = self.a.scope(parent).func;
        self.new_scope(kind, Some(parent), func, key)
    }

    fn func(&mut self, id: FuncId, named_expr: bool) {
        let ast = &self.program.ast;
        let f = ast.func(id);
        let arrow = f.kind == FuncKind::Arrow;
        let index = u32::try_from(self.a.functions.len()).unwrap_or(u32::MAX);
        let parent = self.cur();
        let name_scope = match (&f.name, named_expr) {
            (Some(_), true) => Some(self.new_scope(
                ScopeKind::FuncName {
                    function: ScopeId(0),
                },
                Some(parent),
                index,
                ScopeKey::FuncName(id),
            )),
            _ => None,
        };
        let fs = self.new_scope(
            ScopeKind::Function { arrow },
            Some(name_scope.unwrap_or(parent)),
            index,
            ScopeKey::Func(id),
        );
        self.a.functions.push(FunctionInfo {
            scope: fs,
            func: Some(id),
            strict: f.strict,
            arrow,
            param_count: u32::try_from(f.params.len()).unwrap_or(u32::MAX),
            registers: 0,
            mapped_arguments: false,
            derived: matches!(f.kind, FuncKind::Constructor { derived: true }),
        });
        self.a.func_index.insert(id, index);
        if let (Some(ns), Some(name)) = (name_scope, &f.name) {
            self.a.scope_mut(ns).kind = ScopeKind::FuncName { function: fs };
            self.declare(ns, &name.name, BindingKind::FuncSelf, 0, None, None);
            self.current.push(ns);
            self.work.push(Item::Leave);
        }
        self.current.push(fs);
        self.work.push(Item::Leave);
        let body = has_parameter_expressions(ast, f)
            .then(|| self.new_scope(ScopeKind::Body, Some(fs), index, ScopeKey::Body(id)));
        if body.is_some() {
            self.work.push(Item::Leave);
        }
        match &f.body {
            Body::Block(stmts) => self.push_stmts(stmts),
            Body::Expr(e) => self.work.push(Item::Expr(*e)),
        }
        if let Some(b) = body {
            self.work.push(Item::Enter(b));
        }
        // A parameter list that is not simple binds its parameters in
        // order, each uninitialized until its own element is (section
        // 10.2.11, steps 20 to 26): its TDZ ends where the element does.
        // (Wider than hasParameterExpressions, but a list without
        // expressions cannot tell.)
        let simple = f.rest.is_none()
            && f.params
                .iter()
                .all(|p| p.default.is_none() && matches!(ast.pat(p.target).kind, Pat::Ident(_)));
        let end_of = |p: PatId, d: Option<ExprId>| {
            if simple {
                return 0;
            }
            let end = ast.pat(p).span.end;
            d.map_or(end, |d| end.max(ast.expr(d).span.end))
        };
        if let Some(r) = f.rest {
            self.work.push(Item::Pat(
                r,
                Target::Declare(BindingKind::Param, end_of(r, None), None),
            ));
        }
        for (i, p) in f.params.iter().enumerate().rev() {
            if let Some(d) = p.default {
                self.work.push(Item::Expr(d));
            }
            let pos = u32::try_from(i).unwrap_or(u32::MAX);
            self.work.push(Item::Pat(
                p.target,
                Target::Declare(BindingKind::Param, end_of(p.target, p.default), Some(pos)),
            ));
        }
    }

    fn push_args(&mut self, args: &[Spreadable]) {
        for a in args.iter().rev() {
            match a {
                Spreadable::Expr(x) | Spreadable::Spread(x) => self.work.push(Item::Expr(*x)),
            }
        }
    }

    fn expr(&mut self, id: ExprId) {
        let ast = &self.program.ast;
        let cur = self.cur();
        match &ast.expr(id).kind {
            Expr::Ident(i) => self.refs.push((cur, i.name.clone())),
            Expr::This => self.refs.push((cur, "this".into())),
            Expr::NewTarget => self.refs.push((cur, "new.target".into())),
            Expr::Null
            | Expr::Bool(_)
            | Expr::Number(_)
            | Expr::BigInt { .. }
            | Expr::String(_)
            | Expr::RegExp { .. }
            | Expr::ImportMeta => {}
            Expr::Template { exprs, .. } => {
                for e in exprs.iter().rev() {
                    self.work.push(Item::Expr(*e));
                }
            }
            Expr::TaggedTemplate { tag, exprs, .. } => {
                for e in exprs.iter().rev() {
                    self.work.push(Item::Expr(*e));
                }
                self.work.push(Item::Expr(*tag));
            }
            Expr::Array(elems) => {
                for e in elems.iter().rev().flatten() {
                    match e {
                        Spreadable::Expr(x) | Spreadable::Spread(x) => {
                            self.work.push(Item::Expr(*x));
                        }
                    }
                }
            }
            Expr::Object(props) => {
                for p in props.iter().rev() {
                    self.work.push(Item::Expr(p.value));
                    if let PropKey::Computed(k) = p.key {
                        self.work.push(Item::Expr(k));
                    }
                }
            }
            Expr::Function(f) => self.work.push(Item::Func(*f, true)),
            Expr::Arrow(f) => self.work.push(Item::Func(*f, false)),
            Expr::Class(c) => self.work.push(Item::Class(*c)),
            Expr::PrivateIn { name, right } => {
                self.refs.push((cur, format!("#{}", name.name).into()));
                self.work.push(Item::Expr(*right));
            }
            Expr::Unary { arg: e, .. }
            | Expr::Update { target: e, .. }
            | Expr::Paren(e)
            | Expr::OptionalChain(e) => self.work.push(Item::Expr(*e)),
            Expr::Await(e) => {
                self.note_await();
                self.work.push(Item::Expr(*e));
            }
            Expr::Binary { left, right, .. } | Expr::Logical { left, right, .. } => {
                self.work.push(Item::Expr(*right));
                self.work.push(Item::Expr(*left));
            }
            Expr::Assign { target, value, .. } => {
                self.work.push(Item::Expr(*value));
                match target {
                    AssignTarget::Simple(e) => self.work.push(Item::Expr(*e)),
                    AssignTarget::Pattern(p) => self.work.push(Item::Pat(*p, Target::Assign)),
                }
            }
            Expr::Conditional {
                test,
                consequent,
                alternate,
            } => {
                self.work.push(Item::Expr(*alternate));
                self.work.push(Item::Expr(*consequent));
                self.work.push(Item::Expr(*test));
            }
            Expr::Sequence(v) => {
                for e in v.iter().rev() {
                    self.work.push(Item::Expr(*e));
                }
            }
            Expr::Member { object, prop, .. } => {
                match prop {
                    MemberProp::Computed(e) => self.work.push(Item::Expr(*e)),
                    MemberProp::Private(i) => {
                        self.refs.push((cur, format!("#{}", i.name).into()));
                    }
                    MemberProp::Ident(_) => {}
                }
                self.work.push(Item::Expr(*object));
            }
            Expr::SuperMember(prop) => {
                self.refs.push((cur, "this".into()));
                self.refs.push((cur, "%home".into()));
                if let MemberProp::Computed(e) = prop {
                    self.work.push(Item::Expr(*e));
                }
            }
            Expr::Call { callee, args, .. } => {
                if let Expr::Ident(i) = &ast.expr(*callee).kind
                    && &*i.name == "eval"
                {
                    self.evals.push(cur);
                }
                self.push_args(args);
                self.work.push(Item::Expr(*callee));
            }
            Expr::SuperCall(args) => {
                self.refs.push((cur, "this".into()));
                self.refs.push((cur, "new.target".into()));
                self.refs.push((cur, "%fn".into()));
                self.push_args(args);
            }
            Expr::SuperCallForward => {
                self.refs.push((cur, "this".into()));
                self.refs.push((cur, "new.target".into()));
                self.refs.push((cur, "%fn".into()));
            }
            Expr::New { callee, args } => {
                self.push_args(args);
                self.work.push(Item::Expr(*callee));
            }
            Expr::Import { source, options } => {
                if let Some(o) = options {
                    self.work.push(Item::Expr(*o));
                }
                self.work.push(Item::Expr(*source));
            }
            Expr::Yield { arg, .. } => {
                if let Some(a) = arg {
                    self.work.push(Item::Expr(*a));
                }
            }
        }
    }

    /// Resolves a reference: a binding of another function, or one past
    /// a dynamic scope (found by name at run time), is captured. `this`,
    /// `new.target` and `arguments` are made in the first non-arrow
    /// function they reach.
    fn mark(&mut self, from: ScopeId, name: &str) {
        let special = is_special(name);
        let here = self.a.scope(from).func;
        let mut dynamic = false;
        let mut cur = Some(from);
        while let Some(c) = cur {
            let scope = self.a.scope(c);
            let crossing = scope.func != here || (dynamic && !special);
            if let Some(&i) = scope.names.get(name) {
                if crossing {
                    self.a.scope_mut(c).bindings[i as usize].captured = true;
                }
                return;
            }
            // Eval code's top level holds its own `this` and `new.target`
            // (its caller's), for the arrows inside it.
            if scope.kind == (ScopeKind::Function { arrow: false })
                || (scope.kind == ScopeKind::Eval && special && !matches!(name, "%home" | "%fn"))
            {
                let kind = match name {
                    "this" => Some(BindingKind::This),
                    "new.target" => Some(BindingKind::NewTarget),
                    "arguments" => Some(BindingKind::Arguments),
                    "%home" => Some(BindingKind::Home),
                    "%fn" => Some(BindingKind::FunctionObject),
                    _ => None,
                };
                if let Some(kind) = kind {
                    self.declare(c, name, kind, 0, None, None);
                    if crossing && let Some(b) = self.a.scope_mut(c).bindings.last_mut() {
                        b.captured = true;
                    }
                    return;
                }
            }
            if scope.dynamic && !special {
                dynamic = true;
            }
            cur = scope.parent;
        }
    }

    fn resolve_all(&mut self) {
        let refs = std::mem::take(&mut self.refs);
        for (s, name) in &refs {
            self.mark(*s, name);
        }
        // A body's `var arguments` starts as its function's arguments
        // object (section 10.2.11, step 28.e): one made for it.
        for si in 0..self.a.scopes.len() {
            let scope = &self.a.scopes[si];
            if scope.kind != ScopeKind::Body {
                continue;
            }
            let Some(fs) = scope.parent else { continue };
            if scope
                .names
                .get("arguments")
                .is_some_and(|&i| scope.bindings[i as usize].kind == BindingKind::Var)
                && self.a.scope(fs).kind == (ScopeKind::Function { arrow: false })
            {
                self.mark(fs, "arguments");
            }
        }
        // A function's own `var arguments` is its arguments object's
        // binding (section 10.2.11: "arguments" is among the parameter
        // bindings, so the `var` makes no binding of its own), but for a
        // function declaration's name, which takes the object's place.
        for scope in &mut self.a.scopes {
            if scope.kind != (ScopeKind::Function { arrow: false }) {
                continue;
            }
            if let Some(&i) = scope.names.get("arguments")
                && let Some(b) = scope.bindings.get_mut(i as usize)
                && b.kind == BindingKind::Var
                && b.func.is_none()
            {
                b.kind = BindingKind::Arguments;
            }
        }
        for s in std::mem::take(&mut self.evals) {
            // A direct eval: its code may name any binding around it, and
            // a sloppy one may declare `var`s in its variable scope.
            let vs = self.var_scope(s);
            let func = self.a.scope(vs).func;
            let strict = self.a.functions[func as usize].strict;
            // A sloppy eval whose variable scope is a function that has a
            // body scope is in that function's parameters: a `var` of a
            // parameter's name or of `arguments` there throws, a marker
            // its eval finds.
            let in_params = !strict
                && matches!(self.a.scope(vs).kind, ScopeKind::Function { .. })
                && self.a.functions[func as usize]
                    .func
                    .is_some_and(|f| self.a.keys.contains_key(&ScopeKey::Body(f)));
            if in_params {
                self.declare(vs, "%params", BindingKind::Var, 0, None, None);
            }
            let scope = self.a.scope_mut(vs);
            if scope.kind != ScopeKind::Script {
                scope.has_eval = true;
                scope.dynamic |= !strict;
            }
            for name in ["this", "new.target", "arguments", "%home", "%fn"] {
                self.mark(s, name);
            }
            // A field initializer's or static block's eval refuses
            // `arguments`: a marker its eval finds.
            let mut at = Some(s);
            while let Some(c) = at {
                let scope = self.a.scope(c);
                if scope.kind == (ScopeKind::Function { arrow: false }) {
                    let field = self.a.functions[scope.func as usize].func.is_some_and(|f| {
                        matches!(
                            self.program.ast.func(f).kind,
                            FuncKind::ClassField | FuncKind::StaticBlock
                        )
                    });
                    if field {
                        self.declare(c, "%field", BindingKind::Var, 0, None, None);
                    }
                    break;
                }
                at = scope.parent;
            }
            let mut cur = Some(s);
            while let Some(c) = cur {
                let scope = self.a.scope_mut(c);
                for b in &mut scope.bindings {
                    if !matches!(b.kind, BindingKind::This | BindingKind::NewTarget) {
                        b.captured = true;
                    }
                }
                cur = scope.parent;
            }
        }
        // A sloppy function with simple parameters maps its arguments
        // object to them, so they live in its environment.
        for fi in 0..self.a.functions.len() {
            let info = &self.a.functions[fi];
            let Some(fid) = info.func else { continue };
            if info.arrow || info.strict || !self.program.ast.func(fid).simple_params {
                continue;
            }
            let scope = self.a.scope_mut(info.scope);
            if !scope
                .bindings
                .iter()
                .any(|b| b.kind == BindingKind::Arguments)
            {
                continue;
            }
            for b in &mut scope.bindings {
                if b.kind == BindingKind::Param {
                    b.captured = true;
                }
            }
            self.a.functions[fi].mapped_arguments = true;
        }
    }

    fn place_all(&mut self) {
        for f in &mut self.a.functions {
            f.registers = f.param_count;
        }
        for si in 0..self.a.scopes.len() {
            let (kind, func) = (self.a.scopes[si].kind, self.a.scopes[si].func);
            if kind == ScopeKind::Script {
                for b in &mut self.a.scopes[si].bindings {
                    b.loc = Loc::Global;
                }
                continue;
            }
            // A sloppy eval's `var`s and functions are its caller's.
            let sloppy_eval = kind == ScopeKind::Eval && !self.a.functions[0].strict;
            let home = match kind {
                ScopeKind::FuncName { function } => function.0 as usize,
                _ => si,
            };
            for bi in 0..self.a.scopes[si].bindings.len() {
                let b = &self.a.scopes[si].bindings[bi];
                // A module's bindings are all in its environment: other
                // modules read them there.
                let captured = b.captured || kind == ScopeKind::Module;
                let (bkind, param) = (b.kind, b.param);
                let starts_uninit = bkind.lexical() || b.param_tdz();
                let loc =
                    if sloppy_eval && matches!(bkind, BindingKind::Var | BindingKind::Function) {
                        Loc::Dynamic
                    } else if matches!(
                        bkind,
                        BindingKind::This
                            | BindingKind::NewTarget
                            | BindingKind::Home
                            | BindingKind::FunctionObject
                    ) && !captured
                        && !(bkind == BindingKind::This && self.a.functions[func as usize].derived)
                    {
                        Loc::Intrinsic
                    } else if captured {
                        let name = b.name.clone();
                        let slots = &mut self.a.scopes[home].slots;
                        let slot = u32::try_from(slots.len()).unwrap_or(u32::MAX);
                        let constant = match bkind {
                            BindingKind::Const
                            | BindingKind::Import
                            | BindingKind::ImportNamespace => 1,
                            BindingKind::FuncSelf => 2,
                            _ => 0,
                        };
                        slots.push((name, starts_uninit, constant));
                        Loc::Slot(slot)
                    } else if let (BindingKind::Param, Some(p)) = (bkind, param) {
                        Loc::Register(p)
                    } else {
                        let f = &mut self.a.functions[func as usize];
                        f.registers += 1;
                        Loc::Register(f.registers - 1)
                    };
                self.a.scopes[si].bindings[bi].loc = loc;
            }
        }
        for s in &mut self.a.scopes {
            s.has_env = !s.slots.is_empty() || s.has_eval || s.kind == ScopeKind::With;
        }
    }
}

/// The binding of `export default` that is not a declaration's name (no
/// identifier can spell it).
pub(crate) const DEFAULT: &str = "*default*";

fn utf16(s: &str) -> ModuleString {
    s.encode_utf16().collect()
}

/// The names a pattern binds, in order (BoundNames).
fn bound_names(ast: &crate::ast::Ast, p: PatId, out: &mut Vec<crate::ast::Name>) {
    let mut work = vec![p];
    while let Some(p) = work.pop() {
        match &ast.pat(p).kind {
            Pat::Ident(i) => out.push(i.name.clone()),
            Pat::Expr(_) => {}
            Pat::Object { props, rest } => {
                work.extend(rest.iter().copied());
                work.extend(props.iter().rev().map(|p| p.value.target));
            }
            Pat::Array { elems, rest } => {
                work.extend(rest.iter().copied());
                work.extend(elems.iter().rev().flatten().map(|e| e.target));
            }
        }
    }
}

/// Whether a function's parameters hold an expression (a default value
/// or a computed key, anywhere in their patterns): ECMA-262's
/// ContainsExpression of its formal parameters.
fn has_parameter_expressions(ast: &crate::ast::Ast, f: &crate::ast::Function) -> bool {
    let mut work: Vec<PatId> = f.params.iter().map(|p| p.target).collect();
    if f.params.iter().any(|p| p.default.is_some()) {
        return true;
    }
    work.extend(f.rest);
    while let Some(p) = work.pop() {
        match &ast.pat(p).kind {
            Pat::Ident(_) | Pat::Expr(_) => {}
            Pat::Object { props, rest } => {
                for prop in props {
                    if prop.value.default.is_some() || matches!(prop.key, PropKey::Computed(_)) {
                        return true;
                    }
                    work.push(prop.value.target);
                }
                work.extend(*rest);
            }
            Pat::Array { elems, rest } => {
                for e in elems.iter().flatten() {
                    if e.default.is_some() {
                        return true;
                    }
                    work.push(e.target);
                }
                work.extend(*rest);
            }
        }
    }
    false
}
