//! Inline caches (J6b). Each instruction that names a property has a
//! slot of feedback, this agent's own, beside the strings and names it
//! made of its unit: never in the shared code (J5.7c D's rule). A slot
//! keeps what the last lookup there found, and the next one checks that
//! alone before it walks anything.
//!
//! - An own data property: the object's shape and the slot. A shape
//!   tells the kind of object (J6b's roots) and its keys, so the same
//!   shape is the same slot.
//! - A prototype's property: the receiver's shape and prototype, the
//!   holder and the place, as of the prototype epoch. The objects the
//!   lookup passed are watched; a change of their keys, attributes or
//!   prototype bumps the epoch, and the cache is stale.
//! - Megamorphic: it saw more than one; the generic path.
//!
//! A collection forgets the caches that name a shape or object it freed
//! ([`Agent::sweep_feedback`]), so that an index reused is never taken
//! for the one kept. With caches off ([`Agent::set_inline_caches`])
//! every lookup takes the generic path, as before J6b: the differential
//! fuzz compares the two.

use crate::agent::Agent;
use crate::interp::Res;
use crate::object::{Cached, Got};
use crate::string::PropertyKey;
use crate::value::Value;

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

/// A slot of feedback.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Ic {
    /// Not yet run, or forgotten.
    #[default]
    Empty,
    /// An own data property: the object's shape and the slot.
    Own { shape: u32, slot: u32 },
    /// A prototype's property as of `epoch`.
    Proto {
        shape: u32,
        proto: u32,
        holder: u32,
        at: u32,
        epoch: u32,
    },
    /// More than one seen.
    Mega,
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
        match self.ic(unit, func, ic) {
            Ic::Own { shape, slot } => {
                if let Some(v) = self.heap.cached_own(o, shape, slot) {
                    self.vm.ic_hits += 1;
                    return Ok(v);
                }
            }
            Ic::Proto {
                shape,
                proto,
                holder,
                at,
                epoch,
            } if epoch == self.heap.shapes.epoch() => {
                match self.heap.cached_proto(o, shape, proto, holder, at) {
                    Some(Got::Value(v)) => {
                        self.vm.ic_hits += 1;
                        return Ok(v);
                    }
                    Some(got) => {
                        self.vm.ic_hits += 1;
                        return self.o_got(got, key, target);
                    }
                    None => {}
                }
            }
            Ic::Mega => {
                self.vm.ic_misses += 1;
                return self.get_value(target, key);
            }
            _ => {}
        }
        self.get_named_miss(unit, func, ic, o, target, key)
    }

    /// A lookup the feedback did not answer: the generic path, then the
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
        let was = self.ic(unit, func, ic);
        let now = match self.heap.cacheable(o, key) {
            Some(Cached::Own { shape, slot }) => Ic::Own { shape, slot },
            Some(Cached::Proto {
                shape,
                proto,
                holder,
                at,
            }) => Ic::Proto {
                shape,
                proto,
                holder,
                at,
                epoch: self.heap.shapes.epoch(),
            },
            None => Ic::Mega,
        };
        let next = match was {
            // A first lookup (megamorphic if it cannot be kept), or one
            // whose prototypes changed since.
            Ic::Empty => now,
            _ if self.stale(was) || was == now => now,
            _ => Ic::Mega,
        };
        if next != was {
            self.set_ic(unit, func, ic, next);
        }
        Ok(v)
    }

    /// Whether a cache of a prototype's property is of an older epoch.
    fn stale(&self, ic: Ic) -> bool {
        matches!(ic, Ic::Proto { epoch, .. } if epoch != self.heap.shapes.epoch())
    }

    /// Forgets the feedback that names a shape or object a collection
    /// freed: their indices may be reused.
    pub(crate) fn sweep_feedback(&mut self) {
        let heap = &self.heap;
        let shape_gone = |s: u32| heap.shapes.get(s).is_none();
        let object_gone = |o: u32| heap.objects.get(o).is_none();
        for unit in &mut self.vm.unit_slots {
            for slots in &mut unit.feedback {
                for ic in slots.iter_mut() {
                    let gone = match *ic {
                        Ic::Own { shape, .. } => shape_gone(shape),
                        Ic::Proto {
                            shape,
                            proto,
                            holder,
                            ..
                        } => shape_gone(shape) || object_gone(proto) || object_gone(holder),
                        Ic::Empty | Ic::Mega => false,
                    };
                    if gone {
                        *ic = Ic::Empty;
                    }
                }
            }
        }
    }
}
