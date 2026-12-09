//! Inline caches (J6b). Each instruction that names a property has a
//! slot of feedback, this agent's own, beside the strings and names it
//! made of its unit: never in the shared code (J5.7c D's rule). A slot
//! keeps what the last lookups there found, and the next one checks that
//! alone before it walks anything.
//!
//! - An own data property, read or written: the object's shape and the
//!   slot. A shape tells the kind of object (J6b's roots), its keys and
//!   their attributes, so the same shape is the same slot.
//! - A prototype's property read: the receiver's shape and prototype,
//!   the holder and the place, as of the prototype epoch. The objects
//!   the lookup passed are watched; a change of their keys, attributes
//!   or prototype bumps the epoch, and the cache is stale.
//! - A property added by a write (J6b2): the receiver's shape and
//!   prototype, the shape it takes and the slot, as of the epoch, the
//!   prototypes watched: a setter or read-only key put on one of them
//!   makes it stale. The receiver must be extensible and not watched.
//! - Polymorphic (J6b2): up to [`POLY`] of those, in a table of the
//!   unit's; a fifth seen makes the site megamorphic.
//! - Megamorphic: the agent's tables keyed by shape and key, read and
//!   written apart, [`MEGA`] entries each, filled by every megamorphic
//!   site's misses and by the keyed instructions' named keys.
//!
//! A keyed read of an index (J6b2) reads an array's vector of elements
//! where it holds the index, with no feedback.
//!
//! Where debug assertions are on (the tests, the fuzz targets), every
//! hit is checked against the generic lookup.
//!
//! A collection forgets the caches that name a shape or object it freed
//! ([`Agent::sweep_feedback`]), and empties the megamorphic tables, so
//! that an index reused is never taken for the one kept. With caches off
//! ([`Agent::set_inline_caches`]) every lookup takes the generic path, as
//! before J6b: the differential fuzz compares the two.

use crate::agent::Agent;
use crate::interp::Res;
use crate::object::{Cached, Got, NO_PROTO};
use crate::string::PropertyKey;
use crate::value::{RefKind, Value};

/// What the inline caches did (J6b): the bench prints it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IcStats {
    /// Lookups the feedback answered.
    pub hits: u64,
    /// Lookups it did not: a first, a changed one, a megamorphic site's.
    pub misses: u64,
    /// How many times the prototype epoch was bumped.
    pub epoch_bumps: u64,
}

/// A polymorphic site's most entries (J6b2).
pub(crate) const POLY: usize = 4;
/// A megamorphic table's entries (J6b2): a power of two.
pub(crate) const MEGA: usize = 1024;

/// A slot of feedback.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Ic {
    /// Not yet run, or forgotten.
    #[default]
    Empty,
    /// An own data property: the object's shape and the slot (a write's,
    /// a writable one).
    Own { shape: u32, slot: u32 },
    /// A prototype's property as of `epoch`.
    Proto {
        shape: u32,
        proto: u32,
        holder: u32,
        at: u32,
        epoch: u32,
    },
    /// A property added (J6b2): from `shape` to `to` at `slot`, the
    /// receiver's prototype `proto`, as of `epoch`.
    Add {
        shape: u32,
        to: u32,
        slot: u32,
        proto: u32,
        epoch: u32,
    },
    /// Up to [`POLY`] of the above: entry `n` of the unit's table.
    Poly(u32),
    /// More than one seen.
    Mega,
}

impl Ic {
    /// The receiver's shape a cache keeps.
    fn shape(self) -> Option<u32> {
        match self {
            Ic::Own { shape, .. } | Ic::Proto { shape, .. } | Ic::Add { shape, .. } => Some(shape),
            Ic::Empty | Ic::Poly(_) | Ic::Mega => None,
        }
    }
}

/// An entry of a megamorphic table: a shape and key's cache.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MegaEntry {
    shape: u32,
    key: PropertyKey,
    ic: Ic,
}

/// Where `shape` and `key` go in a megamorphic table.
#[inline]
fn mega_index(shape: u32, key: PropertyKey) -> usize {
    let k = match key {
        PropertyKey::Atom(a) => a.0,
        PropertyKey::Symbol(s) => s ^ 0xA5A5_A5A5,
        PropertyKey::Index(i) => i,
    };
    let h = shape.wrapping_mul(0x9E37_79B1) ^ k.wrapping_mul(0x85EB_CA6B);
    (h >> (32 - MEGA.trailing_zeros())) as usize
}

/// Which megamorphic table: reads' or writes'.
#[derive(Clone, Copy)]
enum Table {
    Get = 0,
    Set = MEGA as isize,
}

impl Agent {
    /// Turns the inline caches on or off from now on (on by default). Off,
    /// every lookup walks as it did before them; for a differential test.
    pub fn set_inline_caches(&mut self, on: bool) {
        self.vm.ics = on;
    }

    /// What the inline caches did so far.
    pub fn ic_stats(&self) -> IcStats {
        IcStats {
            hits: self.vm.ic_hits,
            misses: self.vm.ic_misses,
            epoch_bumps: self.heap.shapes.bumps(),
        }
    }

    /// Feedback slot `ic` of function `func` of unit `unit`.
    #[inline]
    fn ic(&self, unit: u32, func: u32, ic: usize) -> Ic {
        self.vm
            .unit(unit)
            .and_then(|u| u.feedback.get(func as usize))
            .and_then(|f| f.get(ic))
            .copied()
            .unwrap_or_default()
    }

    /// Writes feedback slot `ic`, the function's slots made on its
    /// first write.
    fn set_ic(&mut self, unit: u32, func: u32, ic: usize, value: Ic) {
        let Some(u) = self.vm.unit_mut(unit) else {
            return;
        };
        let count = u
            .code
            .functions
            .get(func as usize)
            .map_or(0, |f| f.ic_slots as usize);
        let Some(slots) = u.feedback.get_mut(func as usize) else {
            return;
        };
        if slots.is_empty() {
            *slots = vec![Ic::Empty; count].into_boxed_slice();
        }
        if let Some(slot) = slots.get_mut(ic) {
            *slot = value;
        }
    }

    /// Entry `n` of unit `unit`'s polymorphic table.
    #[inline]
    fn poly(&self, unit: u32, n: u32) -> [Ic; POLY] {
        self.vm
            .unit(unit)
            .and_then(|u| u.poly.get(n as usize))
            .copied()
            .unwrap_or_default()
    }

    /// A hit checked against the generic lookup where debug assertions
    /// are on, as in the tests' and the fuzz targets' builds (the J6
    /// plan's rule): `[[Get]]` of `key` on `o`, which runs no script, must
    /// find `got` (after a write, the value written). Release builds
    /// check nothing.
    #[inline(always)]
    fn check_hit(&self, o: u32, key: PropertyKey, got: Got) {
        debug_assert_eq!(
            self.heap.get(o, key),
            got,
            "an inline cache's hit for {key:?} on object {o}"
        );
    }

    /// Whether a cache of a prototype's property, or of an addition, is
    /// of an older epoch.
    fn stale(&self, ic: Ic) -> bool {
        matches!(ic, Ic::Proto { epoch, .. } | Ic::Add { epoch, .. }
            if epoch != self.heap.shapes.epoch())
    }

    /// What a read's cache `ic` answers for object `o`.
    #[inline]
    fn try_load(&self, ic: Ic, o: u32) -> Option<Got> {
        match ic {
            Ic::Own { shape, slot } => self.heap.cached_own(o, shape, slot).map(Got::Value),
            Ic::Proto {
                shape,
                proto,
                holder,
                at,
                epoch,
            } if epoch == self.heap.shapes.epoch() => {
                self.heap.cached_proto(o, shape, proto, holder, at)
            }
            _ => None,
        }
    }

    /// Whether a write's cache `ic` wrote `value` to object `o`.
    #[inline]
    fn try_store(&mut self, ic: Ic, o: u32, value: Value) -> bool {
        match ic {
            Ic::Own { shape, slot } => self.heap.cached_store(o, shape, slot, value),
            Ic::Add {
                shape,
                to,
                slot,
                proto,
                epoch,
            } if epoch == self.heap.shapes.epoch() => {
                self.heap.cached_add(o, shape, to, slot, proto, value)
            }
            _ => false,
        }
    }

    /// The megamorphic table `table`'s entry for object `o` and `key`.
    #[inline]
    fn mega(&self, table: Table, o: u32, key: PropertyKey) -> Option<Ic> {
        let shape = self.heap.objects.get(o)?.shape()?;
        let e = self
            .vm
            .mega
            .as_ref()?
            .get(table as usize + mega_index(shape, key))?;
        (e.shape == shape && e.key == key).then_some(e.ic)
    }

    /// Keeps `ic`, for `key`, in the megamorphic table `table`.
    fn fill_mega(&mut self, table: Table, key: PropertyKey, ic: Ic) {
        let Some(shape) = ic.shape() else {
            return;
        };
        let entries = self.vm.mega.get_or_insert_with(|| {
            vec![
                MegaEntry {
                    shape: u32::MAX,
                    key: PropertyKey::Index(0),
                    ic: Ic::Empty,
                };
                2 * MEGA
            ]
            .into_boxed_slice()
        });
        if let Some(e) = entries.get_mut(table as usize + mega_index(shape, key)) {
            *e = MegaEntry { shape, key, ic };
        }
    }

    /// Feedback slot `ic` after a miss that found `now` (None: nothing a
    /// cache can keep): the first kept; a stale one or one the same
    /// replaced; another added, up to [`POLY`]; past that, megamorphic.
    fn feed(&mut self, unit: u32, func: u32, ic: usize, was: Ic, now: Option<Ic>) {
        let next = match (was, now) {
            (Ic::Mega, _) | (_, None) => Ic::Mega,
            (Ic::Empty, Some(now)) => now,
            (Ic::Poly(n), Some(now)) => {
                let mut entries = self.poly(unit, n);
                for e in &mut entries {
                    if self.stale(*e) {
                        *e = Ic::Empty;
                    }
                }
                if !entries.contains(&now) {
                    match entries.iter_mut().find(|e| **e == Ic::Empty) {
                        Some(e) => *e = now,
                        None => {
                            self.set_ic(unit, func, ic, Ic::Mega);
                            return;
                        }
                    }
                }
                if let Some(slot) = self
                    .vm
                    .unit_mut(unit)
                    .and_then(|u| u.poly.get_mut(n as usize))
                {
                    *slot = entries;
                }
                return;
            }
            (was, Some(now)) if self.stale(was) || was == now => now,
            (was, Some(now)) => {
                let Some(u) = self.vm.unit_mut(unit) else {
                    return;
                };
                let Ok(n) = u32::try_from(u.poly.len()) else {
                    return;
                };
                let mut entries = [Ic::Empty; POLY];
                entries[0] = was;
                entries[1] = now;
                u.poly.push(entries);
                Ic::Poly(n)
            }
        };
        if next != was {
            self.set_ic(unit, func, ic, next);
        }
    }

    /// `GetNamed`: `target[key]`, through feedback slot `ic`.
    #[inline]
    pub(super) fn get_named(
        &mut self,
        unit: u32,
        func: u32,
        ic: usize,
        target: Value,
        key: PropertyKey,
    ) -> Res<Value> {
        let Some(o) = target.as_object().filter(|_| self.vm.ics) else {
            return self.get_value(target, key);
        };
        // A monomorphic site's value here, read as directly as can be;
        // the rest out of the loop's way.
        let one = self.ic(unit, func, ic);
        let hit = match one {
            Ic::Own { shape, slot } => self.heap.cached_own(o, shape, slot),
            Ic::Proto {
                shape,
                proto,
                holder,
                at,
                epoch,
            } if epoch == self.heap.shapes.epoch() => {
                match self.heap.cached_proto(o, shape, proto, holder, at) {
                    Some(Got::Value(v)) => Some(v),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(v) = hit {
            self.vm.ic_hits += 1;
            self.check_hit(o, key, Got::Value(v));
            return Ok(v);
        }
        self.get_named_other(unit, func, ic, one, o, target, key)
    }

    /// `GetNamed` past a monomorphic site's value: a getter, a
    /// polymorphic or megamorphic site, a miss.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn get_named_other(
        &mut self,
        unit: u32,
        func: u32,
        ic: usize,
        one: Ic,
        o: u32,
        target: Value,
        key: PropertyKey,
    ) -> Res<Value> {
        let got = match one {
            Ic::Poly(n) => self
                .poly(unit, n)
                .into_iter()
                .find_map(|e| self.try_load(e, o)),
            Ic::Mega => self
                .mega(Table::Get, o, key)
                .and_then(|e| self.try_load(e, o)),
            one => self.try_load(one, o),
        };
        match got {
            Some(Got::Value(v)) => {
                self.vm.ic_hits += 1;
                self.check_hit(o, key, Got::Value(v));
                Ok(v)
            }
            Some(got) => {
                self.vm.ic_hits += 1;
                self.check_hit(o, key, got);
                self.o_got(got, key, target)
            }
            None => self.get_named_miss(unit, func, ic, o, target, key),
        }
    }

    /// What a read's cache can keep of `[[Get]]` of `key` on `o`.
    fn load_cache(&mut self, o: u32, key: PropertyKey) -> Option<Ic> {
        Some(match self.heap.cacheable(o, key)? {
            Cached::Own { shape, slot } => Ic::Own { shape, slot },
            Cached::Proto {
                shape,
                proto,
                holder,
                at,
            } => Ic::Proto {
                shape,
                proto,
                holder,
                at,
                epoch: self.heap.shapes.epoch(),
            },
            Cached::Add { .. } => return None,
        })
    }

    /// A read the feedback did not answer: the generic path, then the
    /// feedback filled with what it found (as things are after it: a
    /// getter it ran may have changed them).
    #[inline(never)]
    fn get_named_miss(
        &mut self,
        unit: u32,
        func: u32,
        ic: usize,
        o: u32,
        target: Value,
        key: PropertyKey,
    ) -> Res<Value> {
        self.vm.ic_misses += 1;
        let v = self.get_value(target, key)?;
        let now = self.load_cache(o, key);
        match self.ic(unit, func, ic) {
            Ic::Mega => {
                if let Some(now) = now {
                    self.fill_mega(Table::Get, key, now);
                }
            }
            was => self.feed(unit, func, ic, was, now),
        }
        Ok(v)
    }

    /// `SetNamed` (J6b2): `target[key] = value`, through feedback slot
    /// `ic`.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn set_named(
        &mut self,
        unit: u32,
        func: u32,
        ic: usize,
        target: Value,
        key: PropertyKey,
        value: Value,
        strict: bool,
    ) -> Res<()> {
        let Some(o) = target.as_object().filter(|_| self.vm.ics) else {
            return self.set_value(target, key, value, strict);
        };
        // A monomorphic site's own write here; the rest out of the
        // loop's way.
        let one = self.ic(unit, func, ic);
        if let Ic::Own { shape, slot } = one
            && self.heap.cached_store(o, shape, slot, value)
        {
            self.vm.ic_hits += 1;
            self.check_hit(o, key, Got::Value(value));
            return Ok(());
        }
        self.set_named_other(unit, func, ic, one, o, target, key, value, strict)
    }

    /// `SetNamed` past a monomorphic site's own write: an add, a
    /// polymorphic or megamorphic site, a miss.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn set_named_other(
        &mut self,
        unit: u32,
        func: u32,
        ic: usize,
        one: Ic,
        o: u32,
        target: Value,
        key: PropertyKey,
        value: Value,
        strict: bool,
    ) -> Res<()> {
        let done = match one {
            Ic::Poly(n) => {
                let entries = self.poly(unit, n);
                entries.into_iter().any(|e| self.try_store(e, o, value))
            }
            Ic::Mega => self
                .mega(Table::Set, o, key)
                .is_some_and(|e| self.try_store(e, o, value)),
            one => self.try_store(one, o, value),
        };
        if done {
            self.vm.ic_hits += 1;
            self.check_hit(o, key, Got::Value(value));
            return Ok(());
        }
        self.set_named_miss(Some((unit, func, ic)), o, target, key, value, strict)
    }

    /// A write the feedback (`site`'s, or the megamorphic table where
    /// there is none) did not answer: what a cache can keep of it asked
    /// first, the generic path, then the feedback filled where the write
    /// did what was asked.
    #[inline(never)]
    fn set_named_miss(
        &mut self,
        site: Option<(u32, u32, usize)>,
        o: u32,
        target: Value,
        key: PropertyKey,
        value: Value,
        strict: bool,
    ) -> Res<()> {
        self.vm.ic_misses += 1;
        let epoch = self.heap.shapes.epoch();
        let cached = self.heap.cacheable_set(o, key);
        self.set_value(target, key, value, strict)?;
        let now = match cached {
            Some(Cached::Own { shape, slot }) => Some(Ic::Own { shape, slot }),
            Some(Cached::Add {
                shape, slot, proto, ..
            }) => self.heap.added_shape(o, key, slot).map(|to| Ic::Add {
                shape,
                to,
                slot,
                proto,
                epoch,
            }),
            _ => None,
        };
        match site.map(|(u, f, i)| (u, f, i, self.ic(u, f, i))) {
            None | Some((.., Ic::Mega)) => {
                if let Some(now) = now {
                    self.fill_mega(Table::Set, key, now);
                }
            }
            Some((u, f, i, was)) => self.feed(u, f, i, was, now),
        }
        Ok(())
    }

    /// The key of `k` where converting it runs no script and it names a
    /// property, not an index: a string or a symbol.
    fn named_key(&mut self, k: Value) -> Res<Option<PropertyKey>> {
        let plain = matches!(
            k.as_reference(),
            Some((RefKind::String | RefKind::Symbol, _))
        );
        if !plain {
            return Ok(None);
        }
        Ok(match self.property_key(k)? {
            PropertyKey::Index(_) => None,
            key => Some(key),
        })
    }

    /// `GetKeyed` (J6b2): `target[k]`, an index read from an array's
    /// vector of elements where it holds it, a name through the
    /// megamorphic table.
    #[inline(never)]
    pub(super) fn get_keyed_ic(&mut self, target: Value, k: Value) -> Res<Value> {
        let Some(o) = target.as_object().filter(|_| self.vm.ics) else {
            return self.get_keyed(target, k);
        };
        if let Some(i) = k.as_int() {
            if i >= 0
                && let Some(v) = self.heap.plain_element(o, i as u32)
            {
                self.vm.ic_hits += 1;
                self.check_hit(o, PropertyKey::Index(i as u32), Got::Value(v));
                return Ok(v);
            }
            self.vm.ic_misses += 1;
            return self.get_keyed(target, k);
        }
        let Some(key) = self.named_key(k)? else {
            return self.get_keyed(target, k);
        };
        match self
            .mega(Table::Get, o, key)
            .and_then(|e| self.try_load(e, o))
        {
            Some(Got::Value(v)) => {
                self.vm.ic_hits += 1;
                self.check_hit(o, key, Got::Value(v));
                Ok(v)
            }
            Some(got) => {
                self.vm.ic_hits += 1;
                self.check_hit(o, key, got);
                self.o_got(got, key, target)
            }
            None => {
                self.vm.ic_misses += 1;
                let v = self.get_value(target, key)?;
                if let Some(now) = self.load_cache(o, key) {
                    self.fill_mega(Table::Get, key, now);
                }
                Ok(v)
            }
        }
    }

    /// `SetKeyed` (J6b2): `target[k] = value`, a name through the
    /// megamorphic table.
    #[inline(never)]
    pub(super) fn set_keyed_ic(
        &mut self,
        target: Value,
        k: Value,
        value: Value,
        strict: bool,
    ) -> Res<()> {
        let Some(o) = target.as_object().filter(|_| self.vm.ics) else {
            return self.set_keyed(target, k, value, strict);
        };
        let Some(key) = self.named_key(k)? else {
            return self.set_keyed(target, k, value, strict);
        };
        if self
            .mega(Table::Set, o, key)
            .is_some_and(|e| self.try_store(e, o, value))
        {
            self.vm.ic_hits += 1;
            self.check_hit(o, key, Got::Value(value));
            return Ok(());
        }
        self.set_named_miss(None, o, target, key, value, strict)
    }

    /// Forgets the feedback that names a shape or object a collection
    /// freed (their indices may be reused), and empties the megamorphic
    /// tables.
    pub(crate) fn sweep_feedback(&mut self) {
        let heap = &self.heap;
        let shape_gone = |s: u32| heap.shapes.get(s).is_none();
        let object_gone = |o: u32| heap.objects.get(o).is_none();
        let gone = |ic: Ic| match ic {
            Ic::Own { shape, .. } => shape_gone(shape),
            Ic::Proto {
                shape,
                proto,
                holder,
                ..
            } => shape_gone(shape) || object_gone(proto) || object_gone(holder),
            Ic::Add {
                shape, to, proto, ..
            } => shape_gone(shape) || shape_gone(to) || (proto != NO_PROTO && object_gone(proto)),
            Ic::Empty | Ic::Poly(_) | Ic::Mega => false,
        };
        for unit in &mut self.vm.unit_slots {
            for slots in &mut unit.feedback {
                for ic in slots.iter_mut() {
                    if gone(*ic) {
                        *ic = Ic::Empty;
                    }
                }
            }
            for entries in &mut unit.poly {
                for ic in entries.iter_mut() {
                    if gone(*ic) {
                        *ic = Ic::Empty;
                    }
                }
            }
        }
        // Emptied where they are: kept for the next fills.
        for e in self.vm.mega.iter_mut().flat_map(|m| m.iter_mut()) {
            e.shape = u32::MAX;
        }
    }
}
