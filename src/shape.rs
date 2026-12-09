//! Shapes (docs/design.md section 1.3, docs/j6.md's J6a): the layout of
//! the named properties of objects made alike, shared by all of them.
//!
//! A shape is the property its parent lacks: its key, that key's
//! attributes, and its slot, which is its parent's count of properties.
//! Every object starts at the agent's root shape and moves along a
//! transition each time it gains a property, so objects given the same
//! keys in the same order share one shape, and an object holds only its
//! values, slot by slot. The shapes form a tree from the root; an
//! object's keys, in the order they were added, are its shape's chain.
//!
//! A key is found by walking the chain while it is short. From
//! [`TABLE_FROM`] properties on, a shape has a table of its chain's
//! keys, made with the shape: shared along a chain that does not branch
//! (as V8 shares descriptor arrays), each shape adding its own key at
//! the table's end, and read only up to the shape's count. A shape
//! whose parent's table has gone on past the parent (a branch) copies
//! the chain's keys into a table of its own. So a prototype gaining
//! sixty keys fills one table, not sixty.
//!
//! Shapes are heap cells ([`crate::heap`]): an object marks its shape
//! and a shape its parent and its key's symbol. A transition is a weak
//! edge: after marking, a parent forgets the children that were not
//! kept, so that no edge leads to a slot the sweep frees and reuses.
//! The root is the arena's first cell and always kept.
//!
//! A collection marks the shapes only once they have grown to twice
//! what the last that did kept (from [`MIN_SHAPES_COLLECTED`]), and
//! under gc-stress always: a realm's shapes are about as many as its
//! objects, and marking them at every collection doubled its cost. The
//! others keep every shape, and mark the symbols that shapes hold as
//! keys from the list of those shapes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::rc::Rc;

use crate::heap::{Arena, Trace};
use crate::string::PropertyKey;
use crate::value::{RefKind, Value};

/// The root shape: no properties. The first cell of every agent's
/// shapes, never collected; the root of ordinary objects' shapes.
pub(crate) const ROOT: u32 = 0;
/// The roots of the shapes of the objects whose own properties are not
/// all their shapes' (J6b), one each, so that a shape tells which kind
/// of object it is of: an array (its `length`), a `String` wrapper (its
/// `length` and indices), a typed array (its numeric keys), and the
/// objects whose every lookup is their own (a proxy, a module
/// namespace). They follow [`ROOT`], never collected either.
pub(crate) const ARRAY_ROOT: u32 = 1;
pub(crate) const STRING_ROOT: u32 = 2;
pub(crate) const TYPED_ROOT: u32 = 3;
pub(crate) const EXOTIC_ROOT: u32 = 4;
/// How many roots there are: the shapes below this.
pub(crate) const ROOTS: u32 = 5;
/// No shape: the root's parent.
const NONE: u32 = u32::MAX;
/// From this many properties on, a shape looks keys up in a table.
const TABLE_FROM: u32 = 8;
/// The bytes a table's entry is counted as.
const ENTRY_BYTES: usize = 32;
/// The fewest shapes there are when a collection first marks them.
pub(crate) const MIN_SHAPES_COLLECTED: usize = 2048;

/// The keys of a chain of shapes: each to its slot and attributes; and
/// how far down the chain it reaches (the count of the last shape that
/// added to it).
#[derive(Debug)]
struct Table {
    keys: HashMap<PropertyKey, (u32, u8), KeyedHash>,
    len: u32,
}

/// The shapes' tables' hash: a folded multiply each word, keyed by the
/// agent's seed, drawn as std's own hash maps draw theirs. Keys come
/// from the page (the order a page names things decides the atoms'
/// ids), and a fixed hash would let it choose keys that share a bucket;
/// keyed, which keys do is not to be known from outside (the lead's
/// rule, 2026-12-09, as Silver's `:has()` sets hash theirs).
#[derive(Debug, Clone, Copy)]
pub(crate) struct KeyedHash(u64);

impl KeyedHash {
    /// A key of its own, drawn at random.
    pub(crate) fn random() -> KeyedHash {
        KeyedHash(std::collections::hash_map::RandomState::new().hash_one(0x5eed_u64) | 1)
    }
}

/// The 128-bit product of `a` and `b`, its halves folded together.
fn fold(a: u64, b: u64) -> u64 {
    let product = u128::from(a) * u128::from(b);
    (product as u64) ^ ((product >> 64) as u64)
}

/// A [`KeyedHash`] at work.
pub(crate) struct Keyed {
    state: u64,
    key: u64,
}

impl Hasher for Keyed {
    fn finish(&self) -> u64 {
        fold(self.state ^ self.key.rotate_left(32), 0x9e37_79b9_7f4a_7c15)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.state = fold(self.state ^ n, self.key);
    }

    fn write_u32(&mut self, n: u32) {
        self.write_u64(u64::from(n));
    }

    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }

    fn write_isize(&mut self, n: isize) {
        self.write_u64(n as u64);
    }
}

impl BuildHasher for KeyedHash {
    type Hasher = Keyed;

    fn build_hasher(&self) -> Keyed {
        Keyed {
            state: self.0.rotate_left(17),
            key: self.0,
        }
    }
}

/// A shape.
#[derive(Debug)]
pub(crate) struct ShapeCell {
    parent: u32,
    /// The property it adds, and its attributes (the object module's
    /// flags); the root's are meaningless.
    key: PropertyKey,
    flags: u8,
    /// Its count of properties, this one included: its slot is one
    /// less.
    count: u32,
    /// Its children: the key and attributes added, and the shape.
    transitions: Vec<(PropertyKey, u8, u32)>,
    /// From [`TABLE_FROM`] properties, its chain's keys, perhaps shared
    /// with the shapes before and after it: its own are those of a slot
    /// below its count.
    table: Option<Rc<RefCell<Table>>>,
    /// The table's bytes it is counted for: one entry when it added to
    /// its parent's, the whole when it made its own.
    table_bytes: usize,
}

impl ShapeCell {
    fn root() -> ShapeCell {
        ShapeCell {
            parent: NONE,
            key: PropertyKey::Index(0),
            flags: 0,
            count: 0,
            transitions: Vec::new(),
            table: None,
            table_bytes: 0,
        }
    }

    /// The shape it extends; none for the root.
    pub(crate) fn parent(&self) -> Option<u32> {
        (self.parent != NONE).then_some(self.parent)
    }

    /// How many properties an object of this shape has.
    pub(crate) fn count(&self) -> u32 {
        self.count
    }

    /// The key it adds, and that key's attributes; none for the root.
    pub(crate) fn last(&self) -> Option<(PropertyKey, u8)> {
        (self.parent != NONE).then_some((self.key, self.flags))
    }

    /// Forgets the transitions to children `kept` says were not kept.
    pub(crate) fn retain_children(&mut self, kept: impl Fn(u32) -> bool) {
        self.transitions.retain(|&(_, _, child)| kept(child));
    }
}

impl Trace for ShapeCell {
    /// Its key's symbol (the parent, a shape, is the heap's to mark).
    fn trace(&self, out: &mut Vec<Value>) {
        if let (Some(_), PropertyKey::Symbol(s)) = (self.parent(), self.key) {
            out.push(Value::reference(RefKind::Symbol, s));
        }
    }

    /// Its transitions, and its part of its table.
    fn extra_bytes(&self) -> usize {
        self.transitions.capacity() * std::mem::size_of::<(PropertyKey, u8, u32)>()
            + self.table_bytes
    }
}

/// An agent's shapes.
pub(crate) struct Shapes {
    pub(crate) arena: Arena<ShapeCell>,
    /// Whether the collection under way marks the shapes.
    pub(crate) marking: bool,
    /// How many shapes make the next collection mark them.
    pub(crate) collect_at: usize,
    /// The shapes whose key is a symbol.
    pub(crate) symbol_keyed: Vec<u32>,
    /// The key of its tables' hash.
    hash: KeyedHash,
    /// The prototype epoch (J6b): bumped whenever an object an inline
    /// cache looked through (a watched object) changes its keys, their
    /// attributes or its prototype, so that every cache of a property
    /// found on a prototype is stale at once. It stops at its last
    /// value, and caches of prototypes' properties are not made after.
    epoch: Cell<u32>,
    /// How many times it was bumped.
    bumps: Cell<u64>,
}

impl Shapes {
    pub(crate) fn new() -> Shapes {
        let mut arena = Arena::new();
        for at in 0..ROOTS {
            let (root, _) = arena.alloc(ShapeCell::root());
            debug_assert_eq!(root, at);
        }
        Shapes {
            arena,
            marking: false,
            collect_at: MIN_SHAPES_COLLECTED,
            symbol_keyed: Vec::new(),
            hash: KeyedHash::random(),
            epoch: Cell::new(0),
            bumps: Cell::new(0),
        }
    }

    /// The prototype epoch.
    #[inline]
    pub(crate) fn epoch(&self) -> u32 {
        self.epoch.get()
    }

    /// Makes every cache of a prototype's property stale.
    pub(crate) fn bump(&self) {
        self.epoch.set(self.epoch.get().saturating_add(1));
        self.bumps.set(self.bumps.get() + 1);
    }

    /// How many times the epoch was bumped.
    pub(crate) fn bumps(&self) -> u64 {
        self.bumps.get()
    }

    /// The symbols the shapes hold as keys, for a collection that
    /// keeps every shape.
    pub(crate) fn symbol_keys(&self) -> impl Iterator<Item = Value> + '_ {
        self.symbol_keyed
            .iter()
            .filter_map(|&s| match self.get(s)?.last()?.0 {
                PropertyKey::Symbol(sym) => Some(Value::reference(RefKind::Symbol, sym)),
                _ => None,
            })
    }

    pub(crate) fn get(&self, shape: u32) -> Option<&ShapeCell> {
        self.arena.get(shape)
    }

    /// How many properties an object of `shape` has.
    pub(crate) fn count(&self, shape: u32) -> u32 {
        self.get(shape).map_or(0, ShapeCell::count)
    }

    /// The slot and attributes of `key` in an object of `shape`.
    pub(crate) fn lookup(&self, shape: u32, key: PropertyKey) -> Option<(u32, u8)> {
        let cell = self.get(shape)?;
        if let Some(table) = &cell.table {
            // A slot past its count is a later shape's of the chain.
            return table
                .borrow()
                .keys
                .get(&key)
                .copied()
                .filter(|&(slot, _)| slot < cell.count);
        }
        let mut at = cell;
        while at.parent != NONE {
            if at.key == key {
                return Some((at.count - 1, at.flags));
            }
            at = self.get(at.parent)?;
        }
        None
    }

    /// The shape an object of `shape` takes when it gains `key` with
    /// `flags`: found among its transitions, else made.
    pub(crate) fn transition(&mut self, shape: u32, key: PropertyKey, flags: u8) -> u32 {
        let Some(cell) = self.arena.get(shape) else {
            return shape;
        };
        if let Some(&(_, _, child)) = cell
            .transitions
            .iter()
            .find(|&&(k, f, _)| k == key && f == flags)
        {
            return child;
        }
        let count = cell.count + 1;
        let (table, table_bytes) = if count < TABLE_FROM {
            (None, 0)
        } else {
            match &cell.table {
                // The parent's table ends at the parent: this shape's key
                // goes at its end.
                Some(t) if t.borrow().len == cell.count => {
                    let mut tb = t.borrow_mut();
                    tb.keys.insert(key, (cell.count, flags));
                    tb.len = count;
                    (Some(Rc::clone(t)), ENTRY_BYTES)
                }
                // A table of its own: its chain's keys and its own.
                _ => {
                    let mut keys = HashMap::with_capacity_and_hasher(count as usize, self.hash);
                    keys.insert(key, (cell.count, flags));
                    let mut at = Some(cell);
                    while let Some(c) = at.filter(|c| c.parent != NONE) {
                        keys.insert(c.key, (c.count - 1, c.flags));
                        at = self.get(c.parent);
                    }
                    let table = Table { keys, len: count };
                    (
                        Some(Rc::new(RefCell::new(table))),
                        count as usize * ENTRY_BYTES,
                    )
                }
            }
        };
        let (child, _) = self.arena.alloc(ShapeCell {
            parent: shape,
            key,
            flags,
            count,
            transitions: Vec::new(),
            table,
            table_bytes,
        });
        if let PropertyKey::Symbol(_) = key {
            self.symbol_keyed.push(child);
        }
        if let Some(cell) = self.arena.get_mut(shape) {
            let before = cell.extra_bytes();
            cell.transitions.push((key, flags, child));
            let after = cell.extra_bytes();
            self.arena.update_extra(before, after);
        }
        child
    }

    /// The keys of an object of `shape` and their attributes, in the
    /// order they were added.
    pub(crate) fn keys(&self, shape: u32) -> Vec<(PropertyKey, u8)> {
        let mut keys = Vec::with_capacity(self.count(shape) as usize);
        let mut at = shape;
        while let Some((key, flags)) = self.get(at).and_then(ShapeCell::last) {
            keys.push((key, flags));
            at = self.get(at).map_or(NONE, |c| c.parent);
        }
        keys.reverse();
        keys
    }
}

#[cfg(test)]
mod tests {
    use crate::heap::{Heap, SymbolCell};
    use crate::object::{Descriptor, ObjectCell, ObjectKind, OwnProperty};
    use crate::string::PropertyKey;
    use crate::value::{RefKind, Value};

    /// A pseudo-random sequence, the same each run.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }
    }

    fn object(heap: &mut Heap) -> u32 {
        heap.objects
            .alloc(ObjectCell::new(Value::NULL, ObjectKind::Ordinary))
            .0
    }

    /// J6a: objects given, redefining and losing properties at random,
    /// read back exactly as a model of each says: their keys in the
    /// order they were added, each property's value and attributes;
    /// shaped and in dictionary mode alike, with collections between.
    #[test]
    fn objects_read_back_as_their_model() {
        let mut heap = Heap::new();
        let keys: Vec<PropertyKey> = (0..80)
            .map(|i| PropertyKey::Atom(heap.atoms.intern_str(&format!("k{i}"))))
            .collect();
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);
        let objects: Vec<u32> = (0..24).map(|_| object(&mut heap)).collect();
        let mut models: Vec<Vec<(PropertyKey, OwnProperty)>> = vec![Vec::new(); objects.len()];
        for step in 0..60_000 {
            let which = rng.below(objects.len() as u64) as usize;
            let o = objects[which];
            // Few keys for most objects, so that they share shapes; all
            // eighty for a few, past the shaped limit.
            let span = if which < 4 { 80 } else { 6 };
            let key = keys[rng.below(span) as usize];
            let model = &mut models[which];
            match rng.below(10) {
                0..=5 => {
                    let n = step;
                    // Mostly plain data properties; now and then other
                    // attributes, or an accessor.
                    let prop = match rng.below(12) {
                        0 => OwnProperty::Accessor {
                            get: Value::int(n),
                            set: Value::UNDEFINED,
                            enumerable: false,
                            configurable: true,
                        },
                        1 => OwnProperty::Data {
                            value: Value::int(n),
                            writable: false,
                            enumerable: true,
                            configurable: true,
                        },
                        _ => OwnProperty::Data {
                            value: Value::int(n),
                            writable: true,
                            enumerable: true,
                            configurable: true,
                        },
                    };
                    let desc = match prop {
                        OwnProperty::Data {
                            value,
                            writable,
                            enumerable,
                            configurable,
                        } => Descriptor {
                            value: Some(value),
                            writable: Some(writable),
                            enumerable: Some(enumerable),
                            configurable: Some(configurable),
                            ..Descriptor::default()
                        },
                        OwnProperty::Accessor {
                            get,
                            set,
                            enumerable,
                            configurable,
                        } => Descriptor {
                            get: Some(get),
                            set: Some(set),
                            enumerable: Some(enumerable),
                            configurable: Some(configurable),
                            ..Descriptor::default()
                        },
                    };
                    assert!(heap.define_own_property(o, key, desc));
                    match model.iter_mut().find(|(k, _)| *k == key) {
                        Some(entry) => entry.1 = prop,
                        None => model.push((key, prop)),
                    }
                }
                6..=8 => {
                    assert!(heap.delete(o, key));
                    model.retain(|(k, _)| *k != key);
                }
                _ => {
                    let roots: Vec<Value> = objects
                        .iter()
                        .map(|&o| Value::reference(RefKind::Object, o))
                        .collect();
                    heap.collect(roots);
                }
            }
            let model = &models[which];
            let order: Vec<PropertyKey> = model.iter().map(|(k, _)| *k).collect();
            assert_eq!(heap.own_keys(o), order, "step {step}");
            for &(k, p) in model {
                assert_eq!(heap.get_own_property(o, k), Some(p), "step {step}");
            }
            assert_eq!(
                heap.get_own_property(o, keys[79]).is_some(),
                order.contains(&keys[79])
            );
        }
    }

    /// J6a: a property lost, the last its object gained, holds its value
    /// no more, in an inline slot or past them: a collection frees it.
    #[test]
    fn a_lost_property_s_value_is_not_held() {
        for count in [2, 6] {
            let mut heap = Heap::new();
            let keys: Vec<PropertyKey> = (0..count)
                .map(|i| PropertyKey::Atom(heap.atoms.intern_str(&format!("k{i}"))))
                .collect();
            let o = object(&mut heap);
            let mut held = 0;
            for &k in &keys {
                held = object(&mut heap);
                let v = Value::reference(RefKind::Object, held);
                assert!(heap.define_own_property(o, k, Descriptor::data(v)));
            }
            assert!(heap.delete(o, keys[count - 1]));
            heap.collect([Value::reference(RefKind::Object, o)]);
            assert!(heap.objects.get(held).is_none(), "{count} properties");
            assert!(heap.objects.get(o).is_some());
        }
    }

    /// J6a: a collection the heap's growth asks for keeps every shape,
    /// and the symbols shapes hold as keys, until the shapes have grown
    /// enough; one that collects the shapes frees the dead ones, and the
    /// symbols only they held. Under gc-stress every collection collects
    /// the shapes, and this test asks that of it.
    #[test]
    fn a_collection_for_growth_keeps_the_shapes_and_their_symbols() {
        let stress = cfg!(feature = "gc-stress");
        let mut heap = Heap::new();
        let sym = heap.symbols.alloc(SymbolCell::new(Value::UNDEFINED)).0;
        let key = PropertyKey::Symbol(sym);
        let o = object(&mut heap);
        assert!(heap.define_own_property(o, key, Descriptor::data(Value::int(7))));
        let shapes = heap.shapes.arena.len();
        assert!(shapes > super::ROOTS as usize);
        // The object dead, its shape and symbol stay through growth;
        // under gc-stress both go.
        heap.collect_grown(std::iter::empty());
        assert!(heap.objects.get(o).is_none());
        if stress {
            assert_eq!(heap.shapes.arena.len(), super::ROOTS as usize);
            assert!(heap.symbols.get(sym).is_none());
        } else {
            assert_eq!(heap.shapes.arena.len(), shapes);
            assert!(heap.symbols.get(sym).is_some());
        }
        // A live object keyed by a symbol (made again if it went) reads
        // back after one.
        let sym = if stress {
            heap.symbols.alloc(SymbolCell::new(Value::UNDEFINED)).0
        } else {
            sym
        };
        let key = PropertyKey::Symbol(sym);
        let p = object(&mut heap);
        assert!(heap.define_own_property(p, key, Descriptor::data(Value::int(8))));
        heap.collect_grown([Value::reference(RefKind::Object, p)]);
        assert_eq!(heap.own_keys(p), vec![key]);
        // Then a full collection: nothing holds p's shape or the symbol.
        heap.collect(std::iter::empty());
        assert_eq!(heap.shapes.arena.len(), super::ROOTS as usize);
        assert!(heap.symbols.get(sym).is_none());
        // Shapes past the bar: a collection for growth collects them.
        heap.shapes.collect_at = 1;
        let q = object(&mut heap);
        let name = key_of(&mut heap, "q");
        assert!(heap.define_own_property(q, name, Descriptor::data(Value::int(1))));
        heap.collect_grown(std::iter::empty());
        assert_eq!(heap.shapes.arena.len(), super::ROOTS as usize);
    }

    fn key_of(heap: &mut Heap, name: &str) -> PropertyKey {
        PropertyKey::Atom(heap.atoms.intern_str(name))
    }

    /// J6a: the tables' hash is keyed. Three thousand keys chosen to
    /// share a bucket under one key (as a page could choose them, were
    /// the key fixed) spread under another: no bucket of 4,096 then
    /// holds more than a few, where under the first they all share one.
    #[test]
    fn keys_that_collide_under_one_key_spread_under_another() {
        use std::hash::BuildHasher;
        let fixed = super::KeyedHash(0x0123_4567_89ab_cdef);
        let other = super::KeyedHash(0x7e57_ab1e_5eed_0001);
        let bucket = |h: super::KeyedHash, k: PropertyKey| h.hash_one(k) & 4095;
        let target = bucket(fixed, PropertyKey::Atom(crate::string::Atom(0)));
        let chosen: Vec<PropertyKey> = (0..u32::MAX)
            .map(|i| PropertyKey::Atom(crate::string::Atom(i)))
            .filter(|&k| bucket(fixed, k) == target)
            .take(3000)
            .collect();
        assert_eq!(chosen.len(), 3000);
        let mut loads = vec![0u32; 4096];
        for &k in &chosen {
            loads[bucket(other, k) as usize] += 1;
        }
        let most = loads.iter().copied().max().unwrap_or(0);
        assert!(most <= 8, "a bucket of {most} under another key");
        // And a table of them, under a key of its own, is as quick to
        // fill as any: a lookup each, constant.
        let mut table = std::collections::HashMap::with_hasher(super::KeyedHash::random());
        for (i, &k) in chosen.iter().enumerate() {
            table.insert(k, i);
        }
        assert!(
            chosen
                .iter()
                .enumerate()
                .all(|(i, k)| table.get(k) == Some(&i))
        );
    }

    /// J6a: objects given the same keys in the same order share one
    /// shape; a shape no object holds is collected, and its parent
    /// forgets it.
    #[test]
    fn alike_objects_share_a_shape_and_dead_shapes_go() {
        let mut heap = Heap::new();
        let [a, b, c] = ["a", "b", "c"].map(|k| PropertyKey::Atom(heap.atoms.intern_str(k)));
        let make = |heap: &mut Heap, keys: &[PropertyKey]| {
            let o = object(heap);
            for &k in keys {
                assert!(heap.define_own_property(o, k, Descriptor::data(Value::int(1))));
            }
            o
        };
        let x = make(&mut heap, &[a, b]);
        let y = make(&mut heap, &[a, b]);
        let z = make(&mut heap, &[b, a]);
        let shape = |heap: &Heap, o: u32| heap.objects.get(o).and_then(ObjectCell::shape);
        assert_eq!(shape(&heap, x), shape(&heap, y));
        assert_ne!(shape(&heap, x), shape(&heap, z));
        // The roots, a, a-b, b, b-a.
        let roots = super::ROOTS as usize;
        assert_eq!(heap.shapes.arena.len(), roots + 4);
        let w = make(&mut heap, &[a, b, c]);
        assert_eq!(heap.shapes.arena.len(), roots + 5);
        // Without z and w: b, b-a and a-b-c die, and a-b forgets a-b-c.
        heap.collect([x, y].map(|o| Value::reference(RefKind::Object, o)));
        assert_eq!(heap.shapes.arena.len(), roots + 2);
        let again = make(&mut heap, &[a, b, c]);
        assert!(
            heap.objects
                .get(again)
                .and_then(ObjectCell::shape)
                .is_some()
        );
        assert_ne!(Some(w), None);
        assert_eq!(
            heap.get_own_property(again, c),
            Some(OwnProperty::Data {
                value: Value::int(1),
                writable: true,
                enumerable: true,
                configurable: true,
            })
        );
    }
}
