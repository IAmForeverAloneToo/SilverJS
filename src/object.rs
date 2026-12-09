//! Objects (docs/design.md section 1.3): the ordinary internal methods
//! (ECMA-262 section 10.1) and the Array exotic object's `length`
//! (section 10.4.2).
//!
//! An object cell is small: its prototype, its shape ([`crate::shape`],
//! J6a), the values of its named properties slot by slot (the first
//! [`INLINE`] in the cell, the rest in a vector), and a box of what few
//! objects need (indexed elements, accessor pairs, an array's length).
//! The shape holds the keys and their attributes, shared by every object
//! given the same keys in the same order.
//!
//! An object leaves its shape for dictionary mode, for good, when it
//! has more than [`SHAPED_UP_TO`] named properties, when it loses one
//! that is not the last it gained, or when one's attributes change:
//! then its box holds its named properties (key, value, attributes) and,
//! once they are many, a hash index, as every object did before J6a.
//!
//! Indexed properties live in the elements: packed, holey (the hole
//! marks a missing one) or sparse (a sorted map, for arrays mostly holes
//! and for elements with other than the default attributes).
//!
//! `[[Get]]` and `[[Set]]` do not call accessors: they return the getter
//! or setter for the caller (the interpreter, J2.4) to call, so that
//! nothing here runs script or collects.

use std::collections::{BTreeMap, HashMap};

use crate::heap::{Heap, Trace};
use crate::internal::InternalCell;
use crate::shape::{ARRAY_ROOT, EXOTIC_ROOT, ROOT, STRING_ROOT, Shapes, TYPED_ROOT};
use crate::string::PropertyKey;
use crate::value::{RefKind, Value};

pub(crate) const WRITABLE: u8 = 1;
pub(crate) const ENUMERABLE: u8 = 2;
pub(crate) const CONFIGURABLE: u8 = 4;
/// The entry's value is an index into the object's accessor pairs.
const ACCESSOR: u8 = 8;
/// Writable, enumerable and configurable: what a plain assignment makes.
pub(crate) const DEFAULT: u8 = WRITABLE | ENUMERABLE | CONFIGURABLE;

/// Past this many named properties an object in dictionary mode keeps
/// a hash index.
const INDEXED_PAST: usize = 8;
/// The slots an object holds in its cell; the rest are in a vector.
pub(crate) const INLINE: usize = 4;
/// Past this many named properties an object goes to dictionary mode.
const SHAPED_UP_TO: u32 = 64;
/// An object's shape in dictionary mode.
const DICT: u32 = u32::MAX;
/// A holey array whose gap would pass this many holes goes sparse.
const SPARSE_GAP: usize = 1024;

#[derive(Debug, Clone, Copy)]
struct Entry {
    key: PropertyKey,
    value: Value,
    flags: u8,
}

#[derive(Debug, Clone, Copy)]
struct Accessor {
    get: Value,
    set: Value,
}

/// Indexed properties.
#[derive(Debug, Clone)]
enum Elements {
    /// No holes, every element writable, enumerable and configurable.
    Packed(Vec<Value>),
    /// The same with holes ([`Value::HOLE`]).
    Holey(Vec<Value>),
    /// Index to value (or accessor pair index) and attributes.
    Sparse(BTreeMap<u32, (Value, u8)>),
}

/// What a function object runs when called.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Callable {
    /// Function `func` of the agent's installed unit `unit`, over the
    /// environment it was made in (undefined: the global one).
    Code { unit: u32, func: u32, env: Value },
    /// The native `id` of the built-ins' tables ([`crate::builtins`]),
    /// made in the agent's realm `realm`.
    Native { id: u32, realm: u32 },
    /// A bound function (section 10.4.1): its target, `this` and leading
    /// arguments are the object's internal slots.
    Bound,
    /// A proxy of a callable target (section 10.5.12).
    Proxy,
}

/// An object's named properties in dictionary mode: its entries, and
/// past [`INDEXED_PAST`] of them a hash index.
#[derive(Debug, Clone, Default)]
struct Dict {
    entries: Vec<Entry>,
    index: Option<HashMap<PropertyKey, u32>>,
}

impl Dict {
    fn position(&self, key: PropertyKey) -> Option<usize> {
        match &self.index {
            Some(index) => index.get(&key).map(|&i| i as usize),
            None => self.entries.iter().position(|e| e.key == key),
        }
    }

    fn reindex(&mut self) {
        self.index = (self.entries.len() > INDEXED_PAST).then(|| {
            self.entries
                .iter()
                .enumerate()
                .map(|(i, e)| (e.key, u32::try_from(i).unwrap_or(u32::MAX)))
                .collect()
        });
    }

    fn bytes(&self) -> usize {
        std::mem::size_of::<Dict>()
            + self.entries.capacity() * std::mem::size_of::<Entry>()
            + self.index.as_ref().map_or(0, |m| m.capacity() * 24)
    }
}

#[derive(Debug, Clone)]
struct Extra {
    elements: Elements,
    accessors: Vec<Accessor>,
    /// In dictionary mode, the named properties.
    dict: Option<Box<Dict>>,
    /// An array's length, and whether `length` is writable.
    length: u32,
    length_writable: bool,
    /// A function's code.
    function: Option<Callable>,
    /// Internal slots, by kind: a wrapper's primitive; a bound
    /// function's target, `this` and arguments; a mapped arguments
    /// object's environment and, per index, the slot it is mapped to
    /// (an int) or a hole.
    internal: Vec<Value>,
}

impl Default for Extra {
    fn default() -> Extra {
        Extra {
            elements: Elements::Packed(Vec::new()),
            accessors: Vec::new(),
            dict: None,
            length: 0,
            length_writable: true,
            function: None,
            internal: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObjectKind {
    Ordinary,
    Array,
    Function,
    /// Made by an error constructor (`[[ErrorData]]`).
    Error,
    /// An arguments object: mapped (section 10.4.4) when it has an
    /// environment in its internal slots.
    Arguments,
    /// The wrappers of primitives (`[[BooleanData]]` and the like), the
    /// primitive the first internal slot; a `String` one is exotic
    /// (section 10.4.3).
    Boolean,
    Number,
    String,
    Symbol,
    /// A BigInt's wrapper: the BigInt in its internal slot.
    BigInt,
    /// An array iterator: the array-like (undefined once done), the next
    /// index and what it gives, in its internal slots.
    ArrayIterator,
    /// A string iterator: the string (undefined once done) and the next
    /// position.
    StringIterator,
    /// A generator: its state and, suspended, its frame (internal slots,
    /// [`crate::interp`]'s generator module).
    Generator,
    /// An async-from-sync iterator: the sync iterator and its `next`.
    AsyncFromSyncIterator,
    /// An async generator: its state, its queue of requests (an object
    /// held in a slot) and, suspended, its frame.
    AsyncGenerator,
    /// An async function's driver: its promise and, suspended at an
    /// `await`, its frame (as a generator keeps its own).
    AsyncDriver,
    /// A proxy: its target and handler (null once revoked).
    Proxy,
    /// A module namespace object (section 10.4.6): its module in its
    /// first internal slot; its string keys are the agent's.
    ModuleNamespace,
    /// A promise: its state, result, handled flag and reactions
    /// ([`crate::builtins`]'s promise module).
    Promise,
    /// The collections (section 24): their table, an internal cell
    /// ([`crate::table`]), in their first internal slot.
    Map,
    Set,
    WeakMap,
    WeakSet,
    /// A map's or set's iterator: the table (undefined once done), the
    /// next entry's index and what it gives.
    MapIterator,
    SetIterator,
    /// A `WeakRef` (section 26.1): a weak table of its one target.
    WeakRef,
    /// A `DOMException` (J5.2b): its name and message in its internal
    /// slots.
    DomException,
    /// A `FinalizationRegistry` (section 26.2): its registry table.
    FinalizationRegistry,
    /// An `ArrayBuffer` (section 25.1): its data block, an internal cell
    /// ([`crate::buffer`]), in its first internal slot.
    ArrayBuffer,
    /// A `SharedArrayBuffer` (section 25.2): as an `ArrayBuffer`, never
    /// detached.
    SharedArrayBuffer,
    /// A typed array (section 10.4.5): its buffer, element type, byte
    /// offset and length ([`crate::buffer::View`]).
    TypedArray,
    /// A `DataView` (section 25.3): its buffer, byte offset and byte
    /// length (undefined when it tracks a resizable buffer's).
    DataView,
    /// What `JSON.rawJSON` makes (section 25.5.3): its [[IsRawJSON]].
    RawJson,
    /// A `Date` (section 21.4): its time value in its internal slot.
    Date,
    /// An iterator helper (section 27.1.2.1): what it does, what it
    /// iterates and its state, in its internal slots.
    IteratorHelper,
    /// What `Iterator.from` wraps an iterator in (section 27.1.3.2.1.1):
    /// the iterator and its `next`.
    IteratorWrap,
    /// A `DisposableStack` (section 27.3): its state and resources in
    /// its internal slots, as a dispose capability keeps them.
    DisposableStack,
    /// An `AsyncDisposableStack` (section 27.4), the same.
    AsyncDisposableStack,
    /// A block's dispose capability (section 9.1.1.1, a `using`
    /// declaration's scope): never seen by a script.
    DisposeCapability,
    /// A run of `Array.fromAsync` (section 23.1.2.2), its state in its
    /// internal slots: never seen by a script.
    FromAsync,
    /// A `RegExp` (section 22.2): its source, flags and program in its
    /// internal slots.
    RegExp,
    /// A `RegExp String Iterator` (section 22.2.9): its regexp, string,
    /// flags and whether it is done.
    RegExpStringIterator,
}

/// An object cell.
#[derive(Debug, Clone)]
pub(crate) struct ObjectCell {
    proto: Value,
    /// Its shape, or [`DICT`] in dictionary mode.
    shape: u32,
    kind: ObjectKind,
    extensible: bool,
    /// An inline cache looked through it to a prototype's property
    /// (J6b): a change of its keys, their attributes or its prototype
    /// bumps the prototype epoch.
    watched: bool,
    /// How many of its inline slots hold a property: those alone are
    /// marked.
    inline_used: u8,
    /// Its named properties' values by slot: the first [`INLINE`] here,
    /// the rest in `spill`. An accessor's slot holds the index of its
    /// pair.
    inline: [Value; INLINE],
    spill: Vec<Value>,
    extra: Option<Box<Extra>>,
}

/// Where an own named property is: a slot of a shaped object, or an
/// entry of one in dictionary mode; and its attributes.
#[derive(Debug, Clone, Copy)]
enum Named {
    Slot(usize, u8),
    Entry(usize, u8),
}

/// A property as its object holds it (section 6.2.6's fully populated
/// Property Descriptor).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OwnProperty {
    Data {
        value: Value,
        writable: bool,
        enumerable: bool,
        configurable: bool,
    },
    Accessor {
        get: Value,
        set: Value,
        enumerable: bool,
        configurable: bool,
    },
}

impl OwnProperty {
    pub(crate) fn enumerable(&self) -> bool {
        match *self {
            OwnProperty::Data { enumerable, .. } | OwnProperty::Accessor { enumerable, .. } => {
                enumerable
            }
        }
    }

    pub(crate) fn configurable(&self) -> bool {
        match *self {
            OwnProperty::Data { configurable, .. } | OwnProperty::Accessor { configurable, .. } => {
                configurable
            }
        }
    }
}

/// A Property Descriptor as `[[DefineOwnProperty]]` takes it: any field
/// may be absent.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Descriptor {
    pub value: Option<Value>,
    pub get: Option<Value>,
    pub set: Option<Value>,
    pub writable: Option<bool>,
    pub enumerable: Option<bool>,
    pub configurable: Option<bool>,
}

impl Descriptor {
    /// A data property writable, enumerable and configurable.
    pub fn data(value: Value) -> Descriptor {
        Descriptor {
            value: Some(value),
            writable: Some(true),
            enumerable: Some(true),
            configurable: Some(true),
            ..Descriptor::default()
        }
    }

    fn is_accessor(&self) -> bool {
        self.get.is_some() || self.set.is_some()
    }

    fn is_data(&self) -> bool {
        self.value.is_some() || self.writable.is_some()
    }

    fn is_empty(&self) -> bool {
        *self == Descriptor::default()
    }
}

/// What `[[Get]]` found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Got {
    Value(Value),
    /// An accessor: call this getter (undefined: the result is
    /// undefined) with the receiver.
    Getter(Value),
    /// The chain reached this proxy: its `[[Get]]` goes on.
    Proxy(u32),
    /// Element `i` of this BigInt typed array: a BigInt for the agent
    /// to make.
    Element(u32, usize),
}

/// What `[[Set]]` did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SetOutcome {
    /// Done; false where strict code throws.
    Done(bool),
    /// An accessor: call this setter with the receiver and the value.
    Setter(Value),
    /// The chain reached this proxy: its `[[Set]]` goes on.
    Proxy(u32),
    /// An element of this typed array, the receiver, is written with a
    /// value whose conversion to a number may run script.
    Typed(u32),
    /// The property is to be made on the receiver, a proxy: through its
    /// `[[GetOwnProperty]]` and `[[DefineOwnProperty]]`.
    Receiver(u32),
}

/// The root of the shapes of an object of `kind`: its own, for a kind
/// whose own properties are not all its shape's, so that no two kinds
/// that look a key up differently share a shape.
fn root_of(kind: ObjectKind) -> u32 {
    match kind {
        ObjectKind::Array => ARRAY_ROOT,
        ObjectKind::String => STRING_ROOT,
        ObjectKind::TypedArray => TYPED_ROOT,
        ObjectKind::Proxy | ObjectKind::ModuleNamespace => EXOTIC_ROOT,
        _ => ROOT,
    }
}

impl ObjectCell {
    pub(crate) fn new(proto: Value, kind: ObjectKind) -> ObjectCell {
        ObjectCell {
            proto,
            shape: root_of(kind),
            kind,
            extensible: true,
            watched: false,
            inline_used: 0,
            inline: [Value::UNDEFINED; INLINE],
            spill: Vec::new(),
            extra: (kind == ObjectKind::Array).then(Box::default),
        }
    }

    /// A function object: `callable` is what calling it runs.
    pub(crate) fn function(proto: Value, callable: Callable) -> ObjectCell {
        let mut cell = ObjectCell::new(proto, ObjectKind::Function);
        cell.extra_mut().function = Some(callable);
        cell
    }

    /// A bound function: its target, `this` and leading arguments.
    pub(crate) fn bound(proto: Value, internal: Vec<Value>) -> ObjectCell {
        let mut cell = ObjectCell::function(proto, Callable::Bound);
        cell.extra_mut().internal = internal;
        cell
    }

    /// An object of `kind` with internal slots.
    pub(crate) fn with_internal(
        proto: Value,
        kind: ObjectKind,
        internal: Vec<Value>,
    ) -> ObjectCell {
        let mut cell = ObjectCell::new(proto, kind);
        cell.extra_mut().internal = internal;
        cell
    }

    /// Its internal slots.
    pub(crate) fn internal(&self) -> &[Value] {
        self.extra.as_ref().map_or(&[], |e| &e.internal)
    }

    /// Replaces its internal slots.
    pub(crate) fn set_internal_slots(&mut self, slots: Vec<Value>) {
        self.extra_mut().internal = slots;
    }

    /// Sets internal slot `i`, if it has one.
    pub(crate) fn set_internal(&mut self, i: usize, v: Value) {
        if let Some(slot) = self.extra.as_mut().and_then(|e| e.internal.get_mut(i)) {
            *slot = v;
        }
    }

    pub(crate) fn kind(&self) -> ObjectKind {
        self.kind
    }

    /// What calling the object runs, if it is a function.
    pub(crate) fn callable(&self) -> Option<Callable> {
        self.extra.as_ref()?.function
    }

    /// Makes the object callable (a proxy of a callable target).
    pub(crate) fn set_callable(&mut self, c: Callable) {
        self.extra_mut().function = Some(c);
    }

    fn extra_mut(&mut self) -> &mut Extra {
        self.extra.get_or_insert_with(Box::default)
    }

    /// Its shape, unless it is in dictionary mode.
    pub(crate) fn shape(&self) -> Option<u32> {
        (self.shape != DICT).then_some(self.shape)
    }

    fn dict(&self) -> &[Entry] {
        self.extra
            .as_ref()
            .and_then(|e| e.dict.as_deref())
            .map_or(&[], |d| &d.entries)
    }

    /// Where the own named property `key` is.
    fn find(&self, shapes: &Shapes, key: PropertyKey) -> Option<Named> {
        if self.shape != DICT {
            let (slot, flags) = shapes.lookup(self.shape, key)?;
            return Some(Named::Slot(slot as usize, flags));
        }
        let dict = self.extra.as_ref()?.dict.as_deref()?;
        let at = dict.position(key)?;
        Some(Named::Entry(at, dict.entries.get(at)?.flags))
    }

    fn slot(&self, i: usize) -> Value {
        match i.checked_sub(INLINE) {
            None => self.inline.get(i).copied(),
            Some(j) => self.spill.get(j).copied(),
        }
        .unwrap_or(Value::UNDEFINED)
    }

    fn slot_mut(&mut self, i: usize) -> Option<&mut Value> {
        match i.checked_sub(INLINE) {
            None => self.inline.get_mut(i),
            Some(j) => self.spill.get_mut(j),
        }
    }

    /// The value (or accessor pair's index) and attributes at `at`.
    fn named(&self, at: Named) -> (Value, u8) {
        match at {
            Named::Slot(i, flags) => (self.slot(i), flags),
            Named::Entry(i, flags) => (
                self.dict().get(i).map_or(Value::UNDEFINED, |e| e.value),
                flags,
            ),
        }
    }

    fn named_value_mut(&mut self, at: Named) -> Option<&mut Value> {
        match at {
            Named::Slot(i, _) => self.slot_mut(i),
            Named::Entry(i, _) => self
                .extra
                .as_mut()?
                .dict
                .as_mut()?
                .entries
                .get_mut(i)
                .map(|e| &mut e.value),
        }
    }

    /// Leaves its shape for dictionary mode, its properties in the order
    /// they were added.
    fn enter_dict(&mut self, shapes: &Shapes) {
        if self.shape == DICT {
            return;
        }
        // Its slots move to entries.
        if self.watched {
            shapes.bump();
        }
        let entries: Vec<Entry> = shapes
            .keys(self.shape)
            .into_iter()
            .enumerate()
            .map(|(i, (key, flags))| Entry {
                key,
                value: self.slot(i),
                flags,
            })
            .collect();
        self.shape = DICT;
        self.inline_used = 0;
        self.inline = [Value::UNDEFINED; INLINE];
        self.spill = Vec::new();
        let mut dict = Dict {
            entries,
            index: None,
        };
        dict.reindex();
        self.extra_mut().dict = Some(Box::new(dict));
    }

    fn accessor(&self, slot: Value) -> Accessor {
        let i = slot.as_int().unwrap_or(0) as usize;
        self.extra
            .as_ref()
            .and_then(|e| e.accessors.get(i))
            .copied()
            .unwrap_or(Accessor {
                get: Value::UNDEFINED,
                set: Value::UNDEFINED,
            })
    }

    fn add_accessor(&mut self, pair: Accessor) -> Value {
        let accessors = &mut self.extra_mut().accessors;
        accessors.push(pair);
        Value::int(i32::try_from(accessors.len() - 1).unwrap_or(i32::MAX))
    }

    fn to_property(&self, value: Value, flags: u8) -> OwnProperty {
        if flags & ACCESSOR != 0 {
            let pair = self.accessor(value);
            OwnProperty::Accessor {
                get: pair.get,
                set: pair.set,
                enumerable: flags & ENUMERABLE != 0,
                configurable: flags & CONFIGURABLE != 0,
            }
        } else {
            OwnProperty::Data {
                value,
                writable: flags & WRITABLE != 0,
                enumerable: flags & ENUMERABLE != 0,
                configurable: flags & CONFIGURABLE != 0,
            }
        }
    }

    fn element(&self, i: u32) -> Option<(Value, u8)> {
        match &self.extra.as_ref()?.elements {
            Elements::Packed(v) | Elements::Holey(v) => v
                .get(i as usize)
                .filter(|v| **v != Value::HOLE)
                .map(|&v| (v, DEFAULT)),
            Elements::Sparse(map) => map.get(&i).copied(),
        }
    }

    /// Writes `value` over an own writable data property, if `key` names
    /// one: what `[[Set]]` comes to when the receiver holds the property
    /// itself, without its general path. False, and nothing written,
    /// otherwise.
    fn write_own(&mut self, shapes: &Shapes, key: PropertyKey, value: Value) -> bool {
        match key {
            PropertyKey::Index(i) => match self.extra.as_mut().map(|e| &mut e.elements) {
                Some(Elements::Packed(v) | Elements::Holey(v)) => match v.get_mut(i as usize) {
                    Some(slot) if *slot != Value::HOLE => {
                        *slot = value;
                        true
                    }
                    _ => false,
                },
                Some(Elements::Sparse(map)) => match map.get_mut(&i) {
                    Some((v, flags)) if *flags & (WRITABLE | ACCESSOR) == WRITABLE => {
                        *v = value;
                        true
                    }
                    _ => false,
                },
                None => false,
            },
            _ => match self.find(shapes, key) {
                Some(at @ (Named::Slot(_, flags) | Named::Entry(_, flags)))
                    if flags & (WRITABLE | ACCESSOR) == WRITABLE =>
                {
                    match self.named_value_mut(at) {
                        Some(slot) => {
                            *slot = value;
                            true
                        }
                        None => false,
                    }
                }
                _ => false,
            },
        }
    }

    /// `[[GetOwnProperty]]` (section 10.1.5).
    pub(crate) fn own_property(&self, shapes: &Shapes, key: PropertyKey) -> Option<OwnProperty> {
        let (value, flags) = match key {
            PropertyKey::Index(i) => self.element(i)?,
            _ => self.named(self.find(shapes, key)?),
        };
        Some(self.to_property(value, flags))
    }

    /// An array's own `length` property.
    pub(crate) fn array_length(&self) -> Option<(u32, bool)> {
        let extra = self.extra.as_ref()?;
        (self.kind == ObjectKind::Array).then_some((extra.length, extra.length_writable))
    }

    /// Writes an element of default attributes, keeping the elements
    /// packed or holey while they stay dense.
    fn put_element(&mut self, i: u32, value: Value) {
        let extra = self.extra_mut();
        let index = i as usize;
        match &mut extra.elements {
            Elements::Packed(v) if index < v.len() => {
                if let Some(slot) = v.get_mut(index) {
                    *slot = value;
                }
            }
            Elements::Packed(v) if index == v.len() => v.push(value),
            Elements::Holey(v) if index < v.len() => {
                if let Some(slot) = v.get_mut(index) {
                    *slot = value;
                }
            }
            Elements::Packed(v) | Elements::Holey(v) if index - v.len() <= SPARSE_GAP => {
                v.resize(index, Value::HOLE);
                v.push(value);
                if let Elements::Packed(v) = &mut extra.elements {
                    let taken = std::mem::take(v);
                    extra.elements = Elements::Holey(taken);
                }
            }
            Elements::Sparse(map) => {
                map.insert(i, (value, DEFAULT));
            }
            _ => {
                Self::make_sparse(extra);
                if let Elements::Sparse(map) = &mut extra.elements {
                    map.insert(i, (value, DEFAULT));
                }
            }
        }
    }

    fn make_sparse(extra: &mut Extra) {
        if let Elements::Packed(v) | Elements::Holey(v) = &mut extra.elements {
            let map = v
                .iter()
                .enumerate()
                .filter(|(_, v)| **v != Value::HOLE)
                .map(|(i, &v)| (u32::try_from(i).unwrap_or(u32::MAX), (v, DEFAULT)))
                .collect();
            extra.elements = Elements::Sparse(map);
        }
    }

    fn put_element_flags(&mut self, i: u32, value: Value, flags: u8) {
        if flags == DEFAULT {
            self.put_element(i, value);
            return;
        }
        let extra = self.extra_mut();
        Self::make_sparse(extra);
        if let Elements::Sparse(map) = &mut extra.elements {
            map.insert(i, (value, flags));
        }
    }

    fn remove_element(&mut self, i: u32) {
        let Some(extra) = self.extra.as_mut() else {
            return;
        };
        match &mut extra.elements {
            Elements::Packed(v) | Elements::Holey(v) => {
                let index = i as usize;
                if index + 1 == v.len() {
                    v.pop();
                } else if let Some(slot) = v.get_mut(index) {
                    *slot = Value::HOLE;
                    if let Elements::Packed(v) = &mut extra.elements {
                        let taken = std::mem::take(v);
                        extra.elements = Elements::Holey(taken);
                    }
                }
            }
            Elements::Sparse(map) => {
                map.remove(&i);
            }
        }
    }

    /// Writes `prop` as the own property `key`, replacing any.
    fn put(&mut self, shapes: &mut Shapes, key: PropertyKey, prop: OwnProperty) {
        let (value, flags) = match prop {
            OwnProperty::Data {
                value,
                writable,
                enumerable,
                configurable,
            } => (
                value,
                (u8::from(writable) * WRITABLE)
                    | (u8::from(enumerable) * ENUMERABLE)
                    | (u8::from(configurable) * CONFIGURABLE),
            ),
            OwnProperty::Accessor {
                get,
                set,
                enumerable,
                configurable,
            } => {
                // An accessor redefined keeps its pair's slot.
                let existing = match key {
                    PropertyKey::Index(i) => self.element(i),
                    _ => self.find(shapes, key).map(|at| self.named(at)),
                };
                let slot = match existing {
                    Some((slot, flags)) if flags & ACCESSOR != 0 => {
                        let i = slot.as_int().unwrap_or(0) as usize;
                        if let Some(pair) = self.extra_mut().accessors.get_mut(i) {
                            *pair = Accessor { get, set };
                        }
                        slot
                    }
                    _ => self.add_accessor(Accessor { get, set }),
                };
                (
                    slot,
                    ACCESSOR
                        | (u8::from(enumerable) * ENUMERABLE)
                        | (u8::from(configurable) * CONFIGURABLE),
                )
            }
        };
        if let PropertyKey::Index(i) = key {
            self.put_element_flags(i, value, flags);
            return;
        }
        let found = self.find(shapes, key);
        // A key gained, or its attributes changed: a cache that looked
        // through it is stale. (A value written in place is read where it
        // is.)
        if self.watched
            && !matches!(found, Some(Named::Slot(_, was) | Named::Entry(_, was)) if was == flags)
        {
            shapes.bump();
        }
        match found {
            // The same attributes: the value written where it is.
            Some(at @ (Named::Slot(_, was) | Named::Entry(_, was))) if was == flags => {
                if let Some(slot) = self.named_value_mut(at) {
                    *slot = value;
                }
            }
            Some(Named::Slot(..)) => {
                // Attributes changed: dictionary mode, for good.
                self.enter_dict(shapes);
                self.put_entry(key, value, flags);
            }
            Some(Named::Entry(..)) => self.put_entry(key, value, flags),
            None if self.shape != DICT && shapes.count(self.shape) < SHAPED_UP_TO => {
                let slot = shapes.count(self.shape) as usize;
                let to = shapes.transition(self.shape, key, flags);
                self.add_slot(to, slot, value);
            }
            None => {
                self.enter_dict(shapes);
                self.put_entry(key, value, flags);
            }
        }
    }

    /// Takes shape `to`, a transition of its own that adds the property at
    /// `slot` (the slot after its last), and writes `value` there: a key
    /// put, or an inline cache's add (J6b2).
    #[inline(always)]
    fn add_slot(&mut self, to: u32, slot: usize, value: Value) {
        self.shape = to;
        if slot < INLINE {
            self.inline_used = u8::try_from(slot + 1).unwrap_or(0);
        }
        match self.slot_mut(slot) {
            Some(v) => *v = value,
            None => {
                // Capacity 1, 2, 4, 8...: a Vec's own first growth
                // reserves four values, more than most objects past
                // their inline slots want.
                if self.spill.len() == self.spill.capacity() {
                    self.spill.reserve_exact(self.spill.len().max(1));
                }
                self.spill.push(value);
            }
        }
    }

    /// In dictionary mode, writes the entry `key`, adding it if there is
    /// none.
    fn put_entry(&mut self, key: PropertyKey, value: Value, flags: u8) {
        let dict = self.extra_mut().dict.get_or_insert_with(Box::default);
        if let Some(entry) = dict.position(key).and_then(|at| dict.entries.get_mut(at)) {
            entry.value = value;
            entry.flags = flags;
            return;
        }
        dict.entries.push(Entry { key, value, flags });
        let len = dict.entries.len();
        if let Some(index) = dict.index.as_mut() {
            index.insert(key, u32::try_from(len - 1).unwrap_or(0));
        } else if len > INDEXED_PAST {
            dict.reindex();
        }
    }

    /// Removes the own property `key`.
    fn remove(&mut self, shapes: &mut Shapes, key: PropertyKey) {
        if let PropertyKey::Index(i) = key {
            self.remove_element(i);
            return;
        }
        let found = self.find(shapes, key);
        if self.watched && found.is_some() {
            shapes.bump();
        }
        match found {
            Some(Named::Slot(slot, _)) => {
                let last = shapes
                    .get(self.shape)
                    .and_then(|s| Some((s.last()?.0, s.parent()?)));
                match last {
                    // The last key it gained: back to the shape before.
                    Some((k, parent)) if k == key => {
                        self.shape = parent;
                        if slot >= INLINE {
                            self.spill.pop();
                        } else if let Some(v) = self.inline.get_mut(slot) {
                            *v = Value::UNDEFINED;
                            self.inline_used = u8::try_from(slot).unwrap_or(0);
                        }
                    }
                    _ => {
                        self.enter_dict(shapes);
                        self.remove_entry(key);
                    }
                }
            }
            Some(Named::Entry(..)) => self.remove_entry(key),
            None => {}
        }
    }

    fn remove_entry(&mut self, key: PropertyKey) {
        let Some(dict) = self.extra.as_mut().and_then(|e| e.dict.as_mut()) else {
            return;
        };
        if let Some(at) = dict.entries.iter().position(|e| e.key == key) {
            dict.entries.remove(at);
            dict.reindex();
        }
    }

    /// `[[OwnPropertyKeys]]` (section 10.1.11): indices ascending, then
    /// names and then symbols, each in creation order; and an array's
    /// `length`, as `length_key`.
    pub(crate) fn own_keys(&self, shapes: &Shapes, length_key: PropertyKey) -> Vec<PropertyKey> {
        let mut keys = Vec::new();
        if let Some(extra) = &self.extra {
            match &extra.elements {
                Elements::Packed(v) | Elements::Holey(v) => keys.extend(
                    v.iter()
                        .enumerate()
                        .filter(|(_, v)| **v != Value::HOLE)
                        .map(|(i, _)| PropertyKey::Index(u32::try_from(i).unwrap_or(0))),
                ),
                Elements::Sparse(map) => keys.extend(map.keys().map(|&i| PropertyKey::Index(i))),
            }
        }
        if self.kind == ObjectKind::Array {
            keys.push(length_key);
        }
        let named: Vec<PropertyKey> = if self.shape == DICT {
            self.dict().iter().map(|e| e.key).collect()
        } else {
            shapes
                .keys(self.shape)
                .into_iter()
                .map(|(k, _)| k)
                .collect()
        };
        keys.extend(named.iter().filter(|k| matches!(k, PropertyKey::Atom(_))));
        keys.extend(named.iter().filter(|k| matches!(k, PropertyKey::Symbol(_))));
        keys
    }

    pub(crate) fn proto(&self) -> Value {
        self.proto
    }

    /// The highest index below `limit` the elements hold (a hole of a
    /// holey vector counts: removing it is nothing).
    fn highest_index_below(&self, limit: u32) -> Option<u32> {
        match &self.extra.as_ref()?.elements {
            Elements::Packed(v) | Elements::Holey(v) => {
                let len = u32::try_from(v.len()).unwrap_or(u32::MAX).min(limit);
                len.checked_sub(1)
            }
            Elements::Sparse(map) => map.range(..limit).next_back().map(|(&i, _)| i),
        }
    }

    pub(crate) fn is_extensible(&self) -> bool {
        self.extensible
    }
}

impl Trace for ObjectCell {
    fn trace(&self, out: &mut Vec<Value>) {
        out.push(self.proto);
        // Every slot in use: an accessor's holds its pair's index, an int,
        // which marks nothing. Its keys are its shape's, which the heap
        // marks.
        out.extend_from_slice(
            self.inline
                .get(..usize::from(self.inline_used))
                .unwrap_or(&[]),
        );
        out.extend_from_slice(&self.spill);
        if let Some(extra) = &self.extra {
            for e in extra.dict.iter().flat_map(|d| &d.entries) {
                if e.flags & ACCESSOR == 0 {
                    out.push(e.value);
                }
                if let PropertyKey::Symbol(s) = e.key {
                    out.push(Value::reference(RefKind::Symbol, s));
                }
            }
            if let Some(Callable::Code { env, .. }) = extra.function {
                out.push(env);
            }
            out.extend(extra.internal.iter().filter(|v| **v != Value::HOLE));
            for pair in &extra.accessors {
                out.push(pair.get);
                out.push(pair.set);
            }
            match &extra.elements {
                Elements::Packed(v) | Elements::Holey(v) => out.extend_from_slice(v),
                Elements::Sparse(map) => out.extend(
                    map.values()
                        .filter(|(_, flags)| flags & ACCESSOR == 0)
                        .map(|(v, _)| *v),
                ),
            }
        }
    }

    fn extra_bytes(&self) -> usize {
        let props = self.spill.capacity() * std::mem::size_of::<Value>();
        let extra = self.extra.as_ref().map_or(0, |e| {
            let elements = match &e.elements {
                Elements::Packed(v) | Elements::Holey(v) => v.capacity() * 8,
                Elements::Sparse(map) => map.len() * 48,
            };
            std::mem::size_of::<Extra>()
                + elements
                + e.accessors.capacity() * std::mem::size_of::<Accessor>()
                + e.dict.as_ref().map_or(0, |d| d.bytes())
                + e.internal.capacity() * 8
        });
        props + extra
    }
}

/// SameValue (section 7.2.10): numbers by value, NaN equal to itself and
/// the zeros told apart; strings by their units; the rest by identity.
pub(crate) fn same_value(heap: &Heap, a: Value, b: Value) -> bool {
    if let (Some(x), Some(y)) = (a.as_number(), b.as_number()) {
        if x.is_nan() && y.is_nan() {
            return true;
        }
        return x == y && x.is_sign_negative() == y.is_sign_negative();
    }
    if let (Some(x), Some(y)) = (a.as_string(), b.as_string()) {
        return match (heap.strings.get(x), heap.strings.get(y)) {
            (Some(x), Some(y)) => x.same_units(y),
            _ => false,
        };
    }
    if let (Some((RefKind::BigInt, x)), Some((RefKind::BigInt, y))) =
        (a.as_reference(), b.as_reference())
    {
        return heap.bigints.get(x) == heap.bigints.get(y);
    }
    a == b
}

/// Whether defining `desc` over the non-configurable data property
/// `current` would be allowed, with nothing to change
/// (ValidateAndApplyPropertyDescriptor's checks, section 10.1.6.3).
fn compatible(heap: &Heap, current: OwnProperty, desc: &Descriptor) -> bool {
    let OwnProperty::Data {
        value,
        writable,
        enumerable,
        ..
    } = current
    else {
        return false;
    };
    !(desc.configurable == Some(true)
        || desc.enumerable.is_some_and(|e| e != enumerable)
        || desc.is_accessor()
        || (!writable && desc.writable == Some(true))
        || desc.value.is_some_and(|v| !same_value(heap, v, value)))
}

/// The object operations, over the heap's objects named by index.
impl Heap {
    fn object(&self, o: u32) -> Option<&ObjectCell> {
        self.objects.get(o)
    }

    /// Runs `f` on the object `o`'s internal slots, which it may grow or
    /// shrink, and keeps the heap's count of its bytes right.
    pub(crate) fn with_internal_slots<R>(
        &mut self,
        o: u32,
        f: impl FnOnce(&mut Vec<Value>) -> R,
    ) -> Option<R> {
        self.with_object(o, |cell| {
            let mut slots = cell.internal().to_vec();
            let result = f(&mut slots);
            cell.set_internal_slots(slots);
            result
        })
    }

    /// A private element of `o` (a field's value, or a brand): its own
    /// property keyed by the private name, if it has one.
    pub(crate) fn private_get(&self, o: u32, key: PropertyKey) -> Option<Value> {
        match self.get_own_property(o, key)? {
            OwnProperty::Data { value, .. } => Some(value),
            OwnProperty::Accessor { .. } => None,
        }
    }

    /// Adds a private element to `o` (PrivateFieldAdd, section 7.3.31):
    /// whether `o` extensible or not; false if it has it already.
    pub(crate) fn private_add(&mut self, o: u32, key: PropertyKey, value: Value) -> bool {
        if self.private_get(o, key).is_some() {
            return false;
        }
        let prop = OwnProperty::Data {
            value,
            writable: true,
            enumerable: false,
            configurable: false,
        };
        self.with_named(o, |c, shapes| c.put(shapes, key, prop))
            .is_some()
    }

    /// Writes a private field `o` has.
    pub(crate) fn private_set(&mut self, o: u32, key: PropertyKey, value: Value) {
        let prop = OwnProperty::Data {
            value,
            writable: true,
            enumerable: false,
            configurable: false,
        };
        self.with_named(o, |c, shapes| c.put(shapes, key, prop));
    }

    /// Runs `f` on the object `o` and the agent's shapes, and keeps the
    /// heap's count of its bytes right.
    fn with_named<R>(
        &mut self,
        o: u32,
        f: impl FnOnce(&mut ObjectCell, &mut Shapes) -> R,
    ) -> Option<R> {
        let cell = self.objects.get_mut(o)?;
        let before = cell.extra_bytes();
        let result = f(cell, &mut self.shapes);
        let after = cell.extra_bytes();
        self.objects.update_extra(before, after);
        Some(result)
    }

    /// Runs `f` on the object `o` and keeps the heap's count of its
    /// bytes right.
    fn with_object<R>(&mut self, o: u32, f: impl FnOnce(&mut ObjectCell) -> R) -> Option<R> {
        let cell = self.objects.get_mut(o)?;
        let before = cell.extra_bytes();
        let result = f(cell);
        let after = cell.extra_bytes();
        self.objects.update_extra(before, after);
        Some(result)
    }

    /// `[[GetOwnProperty]]`, an array's `length` included, a `String`
    /// wrapper's indices and a mapped arguments object's too.
    pub(crate) fn get_own_property(&self, o: u32, key: PropertyKey) -> Option<OwnProperty> {
        let cell = self.object(o)?;
        match cell.kind {
            ObjectKind::Array if key == self.length_key => {
                let (length, writable) = cell.array_length()?;
                return Some(OwnProperty::Data {
                    value: Value::number(f64::from(length)),
                    writable,
                    enumerable: false,
                    configurable: false,
                });
            }
            ObjectKind::String => {
                if let Some(p) = self.string_own(cell, key) {
                    return Some(p);
                }
            }
            ObjectKind::TypedArray => {
                if let Some(i) = self.numeric_key(key) {
                    return self.view_own(o, i);
                }
            }
            ObjectKind::Arguments => {
                let mut p = cell.own_property(&self.shapes, key)?;
                if let (Some(v), OwnProperty::Data { value, .. }) = (self.mapped(cell, key), &mut p)
                {
                    *value = v;
                }
                return Some(p);
            }
            _ => {}
        }
        cell.own_property(&self.shapes, key)
    }

    /// A `String` wrapper's own `length` and indices (section 10.4.3.5),
    /// the one-unit strings read from the heap's table of them (which
    /// the wrapper filled when it was made).
    fn string_own(&self, cell: &ObjectCell, key: PropertyKey) -> Option<OwnProperty> {
        let s = self.strings.get(cell.internal().first()?.as_string()?)?;
        let value = if key == self.length_key {
            Value::int(i32::try_from(s.len()).unwrap_or(i32::MAX))
        } else {
            let PropertyKey::Index(i) = key else {
                return None;
            };
            let unit = s.unit(i as usize)?;
            *self.unit_strings.get(&unit)?
        };
        Some(OwnProperty::Data {
            value,
            writable: false,
            enumerable: key != self.length_key,
            configurable: false,
        })
    }

    /// The value a mapped arguments object's index reads from its
    /// environment, if the index is mapped.
    fn mapped(&self, cell: &ObjectCell, key: PropertyKey) -> Option<Value> {
        let (env, slot) = Self::mapping(cell, key)?;
        match self.internals.get(env)? {
            InternalCell::Env(e) => e.slots.get(slot).copied(),
            _ => None,
        }
    }

    fn mapping(cell: &ObjectCell, key: PropertyKey) -> Option<(u32, usize)> {
        let PropertyKey::Index(i) = key else {
            return None;
        };
        let internal = cell.internal();
        let (_, env) = internal.first()?.as_reference()?;
        let slot = internal.get(1 + i as usize)?.as_int()?;
        Some((env, usize::try_from(slot).ok()?))
    }

    /// Writes a mapped index's environment slot.
    fn set_mapped(&mut self, o: u32, key: PropertyKey, v: Value) {
        let Some((env, slot)) = self.object(o).and_then(|c| Self::mapping(c, key)) else {
            return;
        };
        if let Some(InternalCell::Env(e)) = self.internals.get_mut(env)
            && let Some(s) = e.slots.get_mut(slot)
        {
            *s = v;
        }
    }

    /// Ends the mapping of an arguments object's index.
    fn unmap(&mut self, o: u32, key: PropertyKey) {
        if let PropertyKey::Index(i) = key {
            self.with_object(o, |c| c.set_internal(1 + i as usize, Value::HOLE));
        }
    }

    /// Whether `o` is a mapped arguments object mapping `key`.
    fn is_mapped(&self, o: u32, key: PropertyKey) -> bool {
        self.object(o)
            .is_some_and(|c| c.kind == ObjectKind::Arguments && Self::mapping(c, key).is_some())
    }

    /// `[[DefineOwnProperty]]` (sections 10.1.6 and 10.4.2.1).
    pub(crate) fn define_own_property(
        &mut self,
        o: u32,
        key: PropertyKey,
        desc: Descriptor,
    ) -> bool {
        let Some(kind) = self.object(o).map(ObjectCell::kind) else {
            return false;
        };
        if kind == ObjectKind::String
            && let Some(cell) = self.object(o)
            && let Some(current) = self.string_own(cell, key)
        {
            // Never written: whether `desc` agrees with what is there.
            return compatible(self, current, &desc);
        }
        if kind == ObjectKind::Arguments && self.is_mapped(o, key) {
            return self.arguments_define(o, key, desc);
        }
        if kind == ObjectKind::TypedArray
            && let Some(i) = self.numeric_key(key)
        {
            return self.view_define(o, i, desc);
        }
        if kind == ObjectKind::Array {
            if key == self.length_key {
                return self.array_set_length(o, desc);
            }
            if let PropertyKey::Index(i) = key {
                let Some((length, length_writable)) =
                    self.object(o).and_then(ObjectCell::array_length)
                else {
                    return false;
                };
                if i >= length && !length_writable {
                    return false;
                }
                if !self.ordinary_define(o, key, desc) {
                    return false;
                }
                if i >= length {
                    self.with_object(o, |c| c.extra_mut().length = i + 1);
                }
                return true;
            }
        }
        self.ordinary_define(o, key, desc)
    }

    /// A mapped arguments object's `[[DefineOwnProperty]]` of a mapped
    /// index (section 10.4.4.2).
    fn arguments_define(&mut self, o: u32, key: PropertyKey, desc: Descriptor) -> bool {
        let mut arg_desc = desc;
        if desc.is_data() && desc.value.is_none() && desc.writable == Some(false) {
            arg_desc.value = self.object(o).and_then(|c| self.mapped(c, key));
        }
        if !self.ordinary_define(o, key, arg_desc) {
            return false;
        }
        if desc.is_accessor() {
            self.unmap(o, key);
        } else {
            if let Some(v) = desc.value {
                self.set_mapped(o, key, v);
            }
            if desc.writable == Some(false) {
                self.unmap(o, key);
            }
        }
        true
    }

    /// OrdinaryDefineOwnProperty with ValidateAndApplyPropertyDescriptor
    /// (section 10.1.6.3).
    fn ordinary_define(&mut self, o: u32, key: PropertyKey, desc: Descriptor) -> bool {
        let current = self.get_own_property(o, key);
        let Some(cell) = self.object(o) else {
            return false;
        };
        let Some(current) = current else {
            if !cell.is_extensible() {
                return false;
            }
            let prop = if desc.is_accessor() {
                OwnProperty::Accessor {
                    get: desc.get.unwrap_or(Value::UNDEFINED),
                    set: desc.set.unwrap_or(Value::UNDEFINED),
                    enumerable: desc.enumerable.unwrap_or(false),
                    configurable: desc.configurable.unwrap_or(false),
                }
            } else {
                OwnProperty::Data {
                    value: desc.value.unwrap_or(Value::UNDEFINED),
                    writable: desc.writable.unwrap_or(false),
                    enumerable: desc.enumerable.unwrap_or(false),
                    configurable: desc.configurable.unwrap_or(false),
                }
            };
            self.with_named(o, |c, shapes| c.put(shapes, key, prop));
            return true;
        };
        if desc.is_empty() {
            return true;
        }
        if !current.configurable() {
            if desc.configurable == Some(true) {
                return false;
            }
            if desc.enumerable.is_some_and(|e| e != current.enumerable()) {
                return false;
            }
            let current_accessor = matches!(current, OwnProperty::Accessor { .. });
            if (desc.is_accessor() || desc.is_data()) && desc.is_accessor() != current_accessor {
                return false;
            }
            match current {
                OwnProperty::Accessor { get, set, .. } => {
                    if desc.get.is_some_and(|g| !same_value(self, g, get))
                        || desc.set.is_some_and(|s| !same_value(self, s, set))
                    {
                        return false;
                    }
                }
                OwnProperty::Data {
                    value, writable, ..
                } => {
                    if !writable
                        && (desc.writable == Some(true)
                            || desc.value.is_some_and(|v| !same_value(self, v, value)))
                    {
                        return false;
                    }
                }
            }
        }
        let enumerable = desc.enumerable.unwrap_or(current.enumerable());
        let configurable = desc.configurable.unwrap_or(current.configurable());
        let next = match current {
            OwnProperty::Data {
                value, writable, ..
            } if !desc.is_accessor() => OwnProperty::Data {
                value: desc.value.unwrap_or(value),
                writable: desc.writable.unwrap_or(writable),
                enumerable,
                configurable,
            },
            OwnProperty::Data { .. } => OwnProperty::Accessor {
                get: desc.get.unwrap_or(Value::UNDEFINED),
                set: desc.set.unwrap_or(Value::UNDEFINED),
                enumerable,
                configurable,
            },
            OwnProperty::Accessor { get, set, .. } if !desc.is_data() => OwnProperty::Accessor {
                get: desc.get.unwrap_or(get),
                set: desc.set.unwrap_or(set),
                enumerable,
                configurable,
            },
            OwnProperty::Accessor { .. } => OwnProperty::Data {
                value: desc.value.unwrap_or(Value::UNDEFINED),
                writable: desc.writable.unwrap_or(false),
                enumerable,
                configurable,
            },
        };
        self.with_named(o, |c, shapes| c.put(shapes, key, next));
        true
    }

    /// ArraySetLength (section 10.4.2.4): a smaller length deletes the
    /// elements past it, from the last, stopping at a non-configurable
    /// one.
    fn array_set_length(&mut self, o: u32, desc: Descriptor) -> bool {
        let Some((old, writable)) = self.object(o).and_then(ObjectCell::array_length) else {
            return false;
        };
        if desc.configurable == Some(true) || desc.enumerable == Some(true) || desc.is_accessor() {
            return false;
        }
        let Some(value) = desc.value else {
            if desc.writable == Some(true) && !writable {
                return false;
            }
            if desc.writable == Some(false) {
                self.with_object(o, |c| c.extra_mut().length_writable = false);
            }
            return true;
        };
        let Some(n) = value.as_number() else {
            return false;
        };
        if n < 0.0 || n.fract() != 0.0 || n >= 4_294_967_296.0 {
            return false;
        }
        let new = n as u32;
        // A non-writable length stays so, at its value (step 12 to 14 and
        // ValidateAndApplyPropertyDescriptor).
        if !writable && (new != old || desc.writable == Some(true)) {
            return false;
        }
        // Down from the highest element present, never one index at a
        // time: `a.length = 1e9; a.length = 0` must not loop a billion
        // times.
        while let Some(i) = self.object(o).and_then(|c| c.highest_index_below(old)) {
            if i < new {
                break;
            }
            let removable = self
                .object(o)
                .and_then(|c| c.own_property(&self.shapes, PropertyKey::Index(i)))
                .is_none_or(|p| p.configurable());
            if !removable {
                self.with_object(o, |c| {
                    let extra = c.extra_mut();
                    extra.length = i + 1;
                    if desc.writable == Some(false) {
                        extra.length_writable = false;
                    }
                });
                return false;
            }
            self.with_object(o, |c| c.remove_element(i));
        }
        self.with_object(o, |c| {
            let extra = c.extra_mut();
            extra.length = new;
            if desc.writable == Some(false) {
                extra.length_writable = false;
            }
        });
        true
    }

    /// `[[HasProperty]]` (section 10.1.7), along the prototype chain.
    pub(crate) fn has_property(&self, o: u32, key: PropertyKey) -> bool {
        let mut at = Some(o);
        while let Some(o) = at {
            if let Some(i) = self.typed_key(o, key) {
                return self.view_valid(o, i);
            }
            if self.get_own_property(o, key).is_some() {
                return true;
            }
            at = self.object(o).and_then(|c| c.proto().as_object());
        }
        false
    }

    /// `[[Get]]` (section 10.1.8): a value, or a getter to call with
    /// `receiver`.
    pub(crate) fn get(&self, o: u32, key: PropertyKey) -> Got {
        let mut at = Some(o);
        while let Some(o) = at {
            let kind = self.object(o).map(|c| c.kind);
            if matches!(kind, Some(ObjectKind::Proxy | ObjectKind::ModuleNamespace)) {
                return Got::Proxy(o);
            }
            if kind == Some(ObjectKind::TypedArray)
                && let Some(i) = self.numeric_key(key)
            {
                return match i.and_then(|i| Some((i, self.view_get(o, i)?))) {
                    Some((_, crate::buffer::Elt::Num(n))) => Got::Value(Value::number(n)),
                    Some((i, crate::buffer::Elt::Big(_))) => Got::Element(o, i),
                    None => Got::Value(Value::UNDEFINED),
                };
            }
            match self.get_own_property(o, key) {
                Some(OwnProperty::Data { value, .. }) => return Got::Value(value),
                Some(OwnProperty::Accessor { get, .. }) => return Got::Getter(get),
                None => at = self.object(o).and_then(|c| c.proto().as_object()),
            }
        }
        Got::Value(Value::UNDEFINED)
    }

    /// `[[Set]]` (section 10.1.9's OrdinarySet), `receiver` the value the
    /// assignment is to.
    pub(crate) fn set(
        &mut self,
        o: u32,
        key: PropertyKey,
        value: Value,
        receiver: Value,
    ) -> SetOutcome {
        // The receiver's own writable data property: written in place
        // (the count of its bytes is unchanged).
        let shapes = &self.shapes;
        if receiver.as_object() == Some(o)
            && self
                .objects
                .get_mut(o)
                .is_some_and(|c| c.kind != ObjectKind::Arguments && c.write_own(shapes, key, value))
        {
            return SetOutcome::Done(true);
        }
        let mut at = Some(o);
        let mut found = None;
        while let Some(o) = at {
            let kind = self.object(o).map(|c| c.kind);
            if matches!(kind, Some(ObjectKind::Proxy | ObjectKind::ModuleNamespace)) {
                return SetOutcome::Proxy(o);
            }
            if kind == Some(ObjectKind::TypedArray)
                && let Some(i) = self.numeric_key(key)
            {
                // TypedArray [[Set]] (section 10.4.5.5).
                if receiver.as_object() == Some(o) {
                    let Some(n) = self.plain_elt(o, value) else {
                        return SetOutcome::Typed(o);
                    };
                    if let Some(i) = i {
                        self.view_set(o, i, n);
                    }
                    return SetOutcome::Done(true);
                }
                if !self.view_valid(o, i) {
                    return SetOutcome::Done(true);
                }
                found = self.view_own(o, i);
                break;
            }
            if let Some(p) = self.get_own_property(o, key) {
                found = Some(p);
                break;
            }
            at = self.object(o).and_then(|c| c.proto().as_object());
        }
        match found {
            Some(OwnProperty::Accessor { set, .. }) => {
                if set.is_undefined() {
                    SetOutcome::Done(false)
                } else {
                    SetOutcome::Setter(set)
                }
            }
            Some(OwnProperty::Data {
                writable: false, ..
            }) => SetOutcome::Done(false),
            _ => {
                let Some(r) = receiver.as_object() else {
                    return SetOutcome::Done(false);
                };
                // A proxy or namespace receiver, or a typed array one given a value
                // whose conversion may run script: the agent's to finish.
                let kind = self.object(r).map(|c| c.kind);
                if matches!(kind, Some(ObjectKind::Proxy | ObjectKind::ModuleNamespace))
                    || (kind == Some(ObjectKind::TypedArray) && self.plain_elt(r, value).is_none())
                {
                    return SetOutcome::Receiver(r);
                }
                let done = match self.get_own_property(r, key) {
                    Some(OwnProperty::Accessor { .. }) => false,
                    Some(OwnProperty::Data {
                        writable: false, ..
                    }) => false,
                    Some(OwnProperty::Data { .. }) => self.define_own_property(
                        r,
                        key,
                        Descriptor {
                            value: Some(value),
                            ..Descriptor::default()
                        },
                    ),
                    None => self.define_own_property(r, key, Descriptor::data(value)),
                };
                SetOutcome::Done(done)
            }
        }
    }

    /// `[[Delete]]` (section 10.1.10).
    pub(crate) fn delete(&mut self, o: u32, key: PropertyKey) -> bool {
        if let Some(i) = self.typed_key(o, key) {
            return !self.view_valid(o, i);
        }
        match self.get_own_property(o, key) {
            None => true,
            Some(p) if p.configurable() => {
                if self.is_mapped(o, key) {
                    self.unmap(o, key);
                }
                self.with_named(o, |c, shapes| c.remove(shapes, key));
                true
            }
            Some(_) => false,
        }
    }

    pub(crate) fn own_keys(&self, o: u32) -> Vec<PropertyKey> {
        let Some(cell) = self.object(o) else {
            return Vec::new();
        };
        let mut keys = cell.own_keys(&self.shapes, self.length_key);
        // The engine's own symbol, and private names, are no keys a
        // script sees.
        keys.retain(|k| match *k {
            PropertyKey::Symbol(s) => {
                Some(s) != self.hidden_symbol
                    && self.symbols.get(s).is_none_or(|c| c.private.is_none())
            }
            _ => true,
        });
        // A `String` wrapper's indices, then `length`, come first
        // (section 10.4.3.3); its other indices are past the string's.
        if cell.kind == ObjectKind::String
            && let Some(s) = cell
                .internal()
                .first()
                .and_then(|v| v.as_string())
                .and_then(|i| self.strings.get(i))
        {
            let n = u32::try_from(s.len()).unwrap_or(u32::MAX);
            let mut all: Vec<PropertyKey> = (0..n).map(PropertyKey::Index).collect();
            let split = keys
                .iter()
                .position(|k| !matches!(k, PropertyKey::Index(_)))
                .unwrap_or(keys.len());
            all.extend(keys.iter().take(split).copied());
            all.push(self.length_key);
            all.extend(keys.iter().skip(split).copied());
            keys = all;
        }
        // A typed array's indices come first (section 10.4.5.7).
        if cell.kind == ObjectKind::TypedArray
            && let Some(n) = self.view_length(o)
        {
            let mut all: Vec<PropertyKey> = (0..n)
                .map(|i| match u32::try_from(i) {
                    Ok(i) if i < u32::MAX => PropertyKey::Index(i),
                    _ => PropertyKey::Index(u32::MAX - 1),
                })
                .collect();
            all.extend(keys);
            keys = all;
        }
        keys
    }

    /// The numeric index `key` names if `o` is a typed array and `key` a
    /// canonical numeric string.
    pub(crate) fn typed_key(&self, o: u32, key: PropertyKey) -> Option<Option<usize>> {
        if matches!(key, PropertyKey::Symbol(_)) || self.object(o)?.kind != ObjectKind::TypedArray {
            return None;
        }
        self.numeric_key(key)
    }

    /// A typed array's `[[DefineOwnProperty]]` of a numeric key (section
    /// 10.4.5.3); a value that is an object is the agent's to convert
    /// first.
    fn view_define(&mut self, o: u32, i: Option<usize>, desc: Descriptor) -> bool {
        if !self.view_valid(o, i) {
            return false;
        }
        if desc.configurable == Some(false)
            || desc.enumerable == Some(false)
            || desc.is_accessor()
            || desc.writable == Some(false)
        {
            return false;
        }
        if let Some(v) = desc.value {
            let Some(n) = self.plain_elt(o, v) else {
                return false;
            };
            if let Some(i) = i {
                self.view_set(o, i, n);
            }
        }
        true
    }

    /// IsTypedArrayFixedLength (section 10.4.5.11 and its callers): a
    /// typed array that is not may not be made non-extensible.
    fn fixed_length(&self, o: u32) -> bool {
        let Some(v) = self.view(o) else {
            return true;
        };
        v.length.is_some() && self.buffer(v.buffer).is_some_and(|b| b.max.is_none())
    }

    pub(crate) fn prevent_extensions(&mut self, o: u32) -> bool {
        if !self.fixed_length(o) {
            return false;
        }
        self.with_object(o, |c| c.extensible = false).is_some()
    }

    pub(crate) fn is_extensible(&self, o: u32) -> bool {
        self.object(o).is_some_and(ObjectCell::is_extensible)
    }

    pub(crate) fn get_prototype_of(&self, o: u32) -> Value {
        self.object(o).map_or(Value::NULL, ObjectCell::proto)
    }

    /// `[[SetPrototypeOf]]` (section 10.1.2): refused when the object is
    /// not extensible or the chain would come back to it.
    pub(crate) fn set_prototype_of(&mut self, o: u32, proto: Value) -> bool {
        let Some(cell) = self.object(o) else {
            return false;
        };
        if cell.proto() == proto {
            return true;
        }
        if !cell.is_extensible() {
            return false;
        }
        let mut at = proto.as_object();
        while let Some(p) = at {
            if p == o {
                return false;
            }
            at = self.object(p).and_then(|c| c.proto().as_object());
        }
        let shapes = &self.shapes;
        self.objects
            .get_mut(o)
            .map(|c| {
                if c.watched {
                    shapes.bump();
                }
                c.proto = proto;
            })
            .is_some()
    }

    /// Whether an object's own lookup of the named `key` is its shape's
    /// or entries' alone: not an exotic object's, an array's or a
    /// `String` wrapper's `length`, or a typed array's numeric key.
    fn plain_for(&self, cell: &ObjectCell, key: PropertyKey) -> bool {
        match cell.kind {
            ObjectKind::Proxy | ObjectKind::ModuleNamespace => false,
            ObjectKind::Array | ObjectKind::String => key != self.length_key,
            ObjectKind::TypedArray => self.numeric_key(key).is_none(),
            _ => true,
        }
    }

    /// How an inline cache may keep `[[Get]]` of the named `key` on
    /// object `o` (J6b): an own data property by the object's shape and
    /// slot; one found on a prototype by its shape, its prototype, the
    /// holder and the place there, the objects past `o` up to the holder
    /// watched from now on. None for an index, an object in dictionary
    /// mode, an own accessor, an exotic lookup along the way, or a key
    /// found nowhere.
    pub(crate) fn cacheable(&mut self, o: u32, key: PropertyKey) -> Option<Cached> {
        if let PropertyKey::Index(_) = key {
            return None;
        }
        let cell = self.objects.get(o)?;
        let shape = cell.shape()?;
        if !self.plain_for(cell, key) {
            return None;
        }
        if let Some(at) = cell.find(&self.shapes, key) {
            return match at {
                Named::Slot(slot, flags) if flags & ACCESSOR == 0 => Some(Cached::Own {
                    shape,
                    slot: u32::try_from(slot).ok()?,
                }),
                _ => None,
            };
        }
        let proto = cell.proto().as_object()?;
        let mut on = proto;
        let (holder, at) = loop {
            let c = self.objects.get(on)?;
            if !self.plain_for(c, key) {
                return None;
            }
            if let Some(found) = c.find(&self.shapes, key) {
                let (i, flags, entry) = match found {
                    Named::Slot(i, flags) => (i, flags, 0),
                    Named::Entry(i, flags) => (i, flags, AT_ENTRY),
                };
                let i = u32::try_from(i).ok().filter(|&i| i <= AT_INDEX)?;
                let getter = if flags & ACCESSOR != 0 { AT_GETTER } else { 0 };
                break (on, i | entry | getter);
            }
            on = c.proto().as_object()?;
        };
        if self.shapes.epoch() == u32::MAX {
            return None;
        }
        let mut w = proto;
        loop {
            let c = self.objects.get_mut(w)?;
            c.watched = true;
            if w == holder {
                break;
            }
            w = c.proto().as_object()?;
        }
        Some(Cached::Proto {
            shape,
            proto,
            holder,
            at,
        })
    }

    /// An own data property an inline cache kept: object `o`'s `slot`,
    /// if it is of `shape`.
    #[inline]
    pub(crate) fn cached_own(&self, o: u32, shape: u32, slot: u32) -> Option<Value> {
        let cell = self.objects.get(o)?;
        (cell.shape == shape).then(|| cell.slot(slot as usize))
    }

    /// A prototype's property an inline cache kept, if object `o` is of
    /// `shape` with prototype `proto` (the caller checks the epoch): the
    /// value at `at` in `holder`, or its getter.
    #[inline]
    pub(crate) fn cached_proto(
        &self,
        o: u32,
        shape: u32,
        proto: u32,
        holder: u32,
        at: u32,
    ) -> Option<Got> {
        let cell = self.objects.get(o)?;
        if cell.shape != shape || cell.proto != Value::reference(RefKind::Object, proto) {
            return None;
        }
        let h = self.objects.get(holder)?;
        let i = (at & AT_INDEX) as usize;
        let value = if at & AT_ENTRY != 0 {
            h.dict().get(i)?.value
        } else {
            h.slot(i)
        };
        Some(if at & AT_GETTER != 0 {
            Got::Getter(h.accessor(value).get)
        } else {
            Got::Value(value)
        })
    }

    /// How an inline cache may keep `[[Set]]` of the named `key` on
    /// object `o`, `o` the receiver, asked before the set (J6b2): an own
    /// writable data property by the object's shape and slot; else, where
    /// the prototypes hold no setter and no read-only `key` and nothing
    /// exotic, the property added: the shape it is added to, the
    /// transition's shape and slot, and the prototype, the prototypes
    /// looked through watched from now on. None for anything else: an
    /// index, dictionary mode, an object not extensible or watched (its
    /// key gained must bump the epoch), or one at the shaped limit.
    pub(crate) fn cacheable_set(&mut self, o: u32, key: PropertyKey) -> Option<Cached> {
        if let PropertyKey::Index(_) = key {
            return None;
        }
        let cell = self.objects.get(o)?;
        let shape = cell.shape()?;
        if !self.plain_for(cell, key) {
            return None;
        }
        if let Some(at) = cell.find(&self.shapes, key) {
            return match at {
                Named::Slot(slot, flags) if flags & (WRITABLE | ACCESSOR) == WRITABLE => {
                    Some(Cached::Own {
                        shape,
                        slot: u32::try_from(slot).ok()?,
                    })
                }
                _ => None,
            };
        }
        if !cell.extensible
            || cell.watched
            || self.shapes.count(shape) >= SHAPED_UP_TO
            || self.shapes.epoch() == u32::MAX
        {
            return None;
        }
        let first = cell.proto().as_object();
        let proto = match first {
            Some(p) => p,
            None if cell.proto().is_null() => NO_PROTO,
            None => return None,
        };
        // The prototypes: none exotic, and `key` on one of them, if it
        // is there, a writable data property (the set adds it to `o`).
        let mut on = first;
        let mut last = None;
        while let Some(p) = on {
            let c = self.objects.get(p)?;
            if !self.plain_for(c, key) {
                return None;
            }
            last = Some(p);
            if let Some(found) = c.find(&self.shapes, key) {
                let (Named::Slot(_, flags) | Named::Entry(_, flags)) = found;
                if flags & (WRITABLE | ACCESSOR) != WRITABLE {
                    return None;
                }
                break;
            }
            on = c.proto().as_object();
        }
        let mut w = first;
        while let Some(p) = w {
            let c = self.objects.get_mut(p)?;
            c.watched = true;
            if Some(p) == last {
                break;
            }
            w = c.proto().as_object();
        }
        // The shape it takes is read after the set ([`Heap::added_shape`]):
        // the transition made once, where the set makes it.
        Some(Cached::Add {
            shape,
            to: shape,
            slot: self.shapes.count(shape),
            proto,
        })
    }

    /// The shape object `o` took when a set added `key` at `slot`, as
    /// [`Heap::cacheable_set`] said it would: `key` there, plain data,
    /// the last of its keys.
    pub(crate) fn added_shape(&self, o: u32, key: PropertyKey, slot: u32) -> Option<u32> {
        let to = self.objects.get(o)?.shape()?;
        (self.shapes.lookup(to, key) == Some((slot, DEFAULT)) && self.shapes.count(to) == slot + 1)
            .then_some(to)
    }

    /// An own writable data property an inline cache kept: object `o`'s
    /// `slot` written, if it is of `shape`.
    #[inline]
    pub(crate) fn cached_store(&mut self, o: u32, shape: u32, slot: u32, value: Value) -> bool {
        match self.objects.get_mut(o) {
            Some(cell) if cell.shape == shape => match cell.slot_mut(slot as usize) {
                Some(v) => {
                    *v = value;
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    /// A property's addition an inline cache kept: object `o`, if it is
    /// of `shape` with prototype `proto`, extensible and not watched,
    /// takes shape `to` with `value` at `slot` (the caller checks the
    /// epoch, for the prototypes).
    #[inline]
    pub(crate) fn cached_add(
        &mut self,
        o: u32,
        shape: u32,
        to: u32,
        slot: u32,
        proto: u32,
        value: Value,
    ) -> bool {
        let Some(cell) = self.objects.get_mut(o) else {
            return false;
        };
        if cell.shape != shape
            || cell.proto != proto_value(proto)
            || !cell.extensible
            || cell.watched
        {
            return false;
        }
        let slot = slot as usize;
        if slot < INLINE {
            cell.add_slot(to, slot, value);
        } else {
            let before = cell.extra_bytes();
            cell.add_slot(to, slot, value);
            let after = cell.extra_bytes();
            self.objects.update_extra(before, after);
        }
        true
    }

    /// Element `i` of object `o` read without a lookup (J6b2): its own,
    /// where its elements are a vector that holds it, on an object whose
    /// indices are not exotic. A vector's elements are all plain data.
    #[inline]
    pub(crate) fn plain_element(&self, o: u32, i: u32) -> Option<Value> {
        let cell = self.objects.get(o)?;
        if matches!(
            cell.kind,
            ObjectKind::String
                | ObjectKind::TypedArray
                | ObjectKind::Arguments
                | ObjectKind::Proxy
                | ObjectKind::ModuleNamespace
        ) {
            return None;
        }
        match &cell.extra.as_ref()?.elements {
            Elements::Packed(v) | Elements::Holey(v) => {
                v.get(i as usize).copied().filter(|v| *v != Value::HOLE)
            }
            Elements::Sparse(_) => None,
        }
    }
}

/// An inline cache's prototype that is null.
pub(crate) const NO_PROTO: u32 = u32::MAX;

/// The prototype an inline cache keeps, as a value.
#[inline]
fn proto_value(proto: u32) -> Value {
    if proto == NO_PROTO {
        Value::NULL
    } else {
        Value::reference(RefKind::Object, proto)
    }
}

/// A place an inline cache keeps on a prototype: an entry's index, not
/// a slot's (the holder is in dictionary mode).
const AT_ENTRY: u32 = 1 << 31;
/// The place holds an accessor: its getter is called.
const AT_GETTER: u32 = 1 << 30;
/// The place's index.
const AT_INDEX: u32 = AT_GETTER - 1;

/// What an inline cache keeps of a named property's lookup (J6b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cached {
    /// The receiver's own data property: its shape and the slot.
    Own { shape: u32, slot: u32 },
    /// On a prototype: the receiver's shape and prototype, the object
    /// that holds it and where.
    Proto {
        shape: u32,
        proto: u32,
        holder: u32,
        at: u32,
    },
    /// A property added to the receiver (J6b2): the shape it had, the
    /// shape it takes (`shape` again until the set has made it), the
    /// slot and its prototype ([`NO_PROTO`] for null).
    Add {
        shape: u32,
        to: u32,
        slot: u32,
        proto: u32,
    },
}
