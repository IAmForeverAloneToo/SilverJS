//! The interpreter's own cells (docs/design.md section 1.4): the
//! environments closures capture, and for-in's iterators. Script never
//! sees them; values name them with the internal tag
//! ([`crate::value::RefKind::Internal`]).

use crate::heap::Trace;
use crate::value::Value;

/// An environment (ECMA-262 section 9.1): the slots of one scope's
/// captured bindings, or, for `with`, an object whose properties are the
/// bindings.
#[derive(Debug, Clone)]
pub(crate) struct Env {
    /// The environment around it, or undefined: the global one.
    pub parent: Value,
    pub slots: Vec<Value>,
    /// The compiled unit and scope descriptor naming its slots, for
    /// lookups by name (`eval`, `with`).
    pub scope: Option<(u32, u32)>,
    /// A `with` statement's object; undefined for a declarative one.
    pub object: Value,
    /// The `var`s and functions a sloppy direct eval made in this
    /// (function) environment, as an object's properties; undefined for
    /// none.
    pub vars: Value,
}

/// A for-in's walk (section 14.7.5.10): the keys found at its start,
/// each checked again as it comes, since one deleted meanwhile is
/// skipped.
#[derive(Debug, Clone)]
pub(crate) struct ForIn {
    pub object: Value,
    pub keys: Vec<Value>,
    /// Each key's proxy, whose descriptor of it is read as the key comes
    /// (the reference browser's order), or undefined for an ordinary
    /// object's, checked when the loop starts.
    pub sources: Vec<Value>,
    pub next: usize,
}

/// A frame of a captured stack: a function's activation (its unit,
/// function and pc) or a native's, with its receiver and callee.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StackFrame {
    pub unit: u32,
    pub func: u32,
    pub pc: u32,
    pub receiver: Value,
    pub callee: Value,
    pub native: bool,
    pub construct: bool,
    pub accessor: bool,
    /// An async function waiting at an `await` for the frames above it
    /// (`at async outer`).
    pub is_async: bool,
}

/// A stack captured for an error (or `Error.captureStackTrace`'s
/// object): its frames, the message as it was, and the text made of them
/// when `stack` is first read (a hole until then).
#[derive(Debug, Clone)]
pub(crate) struct StackData {
    pub frames: Vec<StackFrame>,
    pub message: Value,
    pub formatted: Value,
}

#[derive(Debug, Clone)]
pub(crate) enum InternalCell {
    Env(Env),
    ForIn(ForIn),
    Stack(StackData),
    /// A `Map`'s, `Set`'s or weak collection's entries.
    Table(Box<crate::table::Table>),
    /// An `ArrayBuffer`'s data block.
    Buffer(Box<crate::buffer::Buffer>),
    /// A module record ([`crate::interp::modules`]).
    Module(Box<crate::interp::modules::ModuleRecord>),
    /// What a module's import refers to: a binding of the module it
    /// resolved to, by that module's environment and slot.
    ImportRef {
        env: Value,
        slot: u32,
    },
    /// A dynamic import the embedder has finished: its promise, the
    /// module it gave, and whether that module's evaluation has begun
    /// (the cell is the reaction to its load, then to its evaluation).
    DynamicImport {
        promise: Value,
        module: Value,
        evaluating: bool,
    },
}

impl Trace for InternalCell {
    fn trace(&self, out: &mut Vec<Value>) {
        match self {
            InternalCell::Env(e) => {
                out.push(e.parent);
                out.push(e.object);
                out.push(e.vars);
                out.extend_from_slice(&e.slots);
            }
            InternalCell::ForIn(f) => {
                out.push(f.object);
                out.extend_from_slice(&f.keys);
                out.extend_from_slice(&f.sources);
            }
            InternalCell::Stack(s) => {
                out.push(s.message);
                out.push(s.formatted);
                for f in &s.frames {
                    out.push(f.receiver);
                    out.push(f.callee);
                }
            }
            InternalCell::Table(t) => t.trace(out),
            InternalCell::Buffer(_) => {}
            InternalCell::Module(m) => m.trace(out),
            InternalCell::ImportRef { env, .. } => out.push(*env),
            InternalCell::DynamicImport {
                promise, module, ..
            } => out.extend([*promise, *module]),
        }
    }

    fn extra_bytes(&self) -> usize {
        match self {
            InternalCell::Env(e) => e.slots.capacity() * 8,
            InternalCell::ForIn(f) => (f.keys.capacity() + f.sources.capacity()) * 8,
            InternalCell::Stack(s) => s.frames.capacity() * std::mem::size_of::<StackFrame>(),
            InternalCell::Table(t) => std::mem::size_of::<crate::table::Table>() + t.extra_bytes(),
            InternalCell::Buffer(b) => {
                std::mem::size_of::<crate::buffer::Buffer>() + b.bytes.capacity()
            }
            // Its size alone: its lists are filled after it is made, and
            // what a cell counts may not change while it lives.
            InternalCell::Module(_) => std::mem::size_of::<crate::interp::modules::ModuleRecord>(),
            InternalCell::ImportRef { .. } | InternalCell::DynamicImport { .. } => 0,
        }
    }
}
