//! The installed units' lifetime (J4.6y). Each script, eval and
//! `Function` installs a unit; one that nothing refers to any more is
//! dropped after a collection and its slot reused, so a page that evals
//! in a loop does not keep every eval's code. A unit is referred to by:
//! a frame running it; a function object made from it
//! ([`Callable::Code`]); a module record compiled from it (J4.7a); a
//! captured stack's frames and a `CallSite`'s slots, for their text;
//! the eval code whose caller it is ([`Origin::Eval`]); and, from its
//! install until its first frame, its pin. (An environment names its
//! unit too, for lookups by name, but is reached only through one of
//! these: a closure or frame of its unit, or a module's record.)

use super::{Installed, Origin};
use crate::agent::Agent;
use crate::heap::InternalCell;
use crate::object::{Callable, ObjectKind};
use std::rc::Rc;

/// Installs since the last collection that make the next install
/// collect first: units are not on the heap, so its growth alone would
/// not ask for one.
pub(super) const INSTALLS_PER_COLLECTION: usize = 256;

/// A unit id is its slot's index in its low bits and the slot's
/// generation in the rest (the lead, 2026-11-26): a slot is reused once
/// its unit is dropped, and an id that outlived its unit (a referrer the
/// marking missed) names an older generation, which every access
/// refuses rather than run the slot's new unit.
const INDEX_BITS: u32 = 20;
const INDEX_MASK: u32 = (1 << INDEX_BITS) - 1;
/// The most units an agent holds at once (the slots an index can name).
pub(super) const MAX_UNITS: usize = 1 << INDEX_BITS;
/// A slot whose generation would pass this is not reused again, so that
/// a generation never comes round.
const LAST_GENERATION: u32 = (1 << (32 - INDEX_BITS)) - 1;

fn index_of(id: u32) -> usize {
    (id & INDEX_MASK) as usize
}

fn generation_of(id: u32) -> u32 {
    id >> INDEX_BITS
}

fn id_of(index: usize, generation: u32) -> u32 {
    u32::try_from(index).unwrap_or(INDEX_MASK) & INDEX_MASK | generation << INDEX_BITS
}

/// An id that names a dropped unit: never run. In a debug build (the
/// tests, gc-stress) it stops there, to be found.
#[cold]
#[inline(never)]
fn stale(id: u32) {
    if cfg!(debug_assertions) {
        panic!("stale unit id {id:#x}: a unit was dropped while still referred to");
    }
}

/// Unit `id` if it is still installed, asked of an id that may be stale
/// (a thrown exception's place, kept past a collection).
pub(crate) fn live(slots: &[super::Installed], id: u32) -> Option<&super::Installed> {
    slots
        .get(index_of(id))
        .filter(|u| u.generation == generation_of(id))
}

/// Unit `id` among the installed units `slots`, if it is still there.
pub(crate) fn installed(slots: &[super::Installed], id: u32) -> Option<&super::Installed> {
    let u = slots.get(index_of(id))?;
    if u.generation != generation_of(id) {
        stale(id);
        return None;
    }
    Some(u)
}

impl super::Vm {
    /// The unit `id` names, if it is still installed.
    pub(crate) fn unit(&self, id: u32) -> Option<&Installed> {
        installed(&self.unit_slots, id)
    }

    /// The same, to change.
    pub(crate) fn unit_mut(&mut self, id: u32) -> Option<&mut Installed> {
        let u = self.unit_slots.get_mut(index_of(id))?;
        if u.generation != generation_of(id) {
            stale(id);
            return None;
        }
        Some(u)
    }
}

impl Agent {
    /// Keeps unit `index` alive until [`Agent::unpin_unit`]: it has no
    /// frame or function yet.
    pub(super) fn pin_unit(&mut self, index: u32) {
        self.vm.pinned_units.push(index);
    }

    /// Ends the pin [`Agent::pin_unit`] made, once a frame of the unit is
    /// pushed or its run failed before one was.
    pub(crate) fn unpin_unit(&mut self, index: u32) {
        if let Some(at) = self.vm.pinned_units.iter().rposition(|&u| u == index) {
            self.vm.pinned_units.swap_remove(at);
        }
    }

    /// A slot for a new unit, a dropped one's or a new one, and its id.
    pub(super) fn unit_slot(&mut self, mut unit: Installed) -> super::Res<u32> {
        if let Some(i) = self.vm.free_units.pop() {
            let index = i as usize;
            if let Some(slot) = self.vm.unit_slots.get_mut(index) {
                unit.generation = slot.generation;
                *slot = unit;
                return Ok(id_of(index, slot.generation));
            }
        }
        // Past the cap, the agent is out of memory, as at the heap's
        // limit: a `RangeError` script can catch, never a wrapped index.
        let index = self.vm.unit_slots.len();
        if index >= self.vm.unit_cap.min(MAX_UNITS) {
            return Err(self.out_of_memory());
        }
        unit.generation = 0;
        self.vm.unit_slots.push(unit);
        Ok(id_of(index, 0))
    }

    /// Lowers the most units the agent holds at once, to reach it in a
    /// test.
    #[cfg(test)]
    pub(crate) fn set_unit_cap(&mut self, cap: usize) {
        self.vm.unit_cap = cap;
    }

    /// Whether slot `i` holds a dropped unit.
    fn unit_is_free(&self, i: usize) -> bool {
        self.vm
            .unit_slots
            .get(i)
            .is_none_or(|u| std::sync::Arc::ptr_eq(&u.code, &self.vm.dead_code))
    }

    /// The installed units nothing refers to, dropped after a collection
    /// (whose surviving cells are the live ones).
    pub(crate) fn drop_dead_units(&mut self) {
        let n = self.vm.unit_slots.len();
        let mut live = vec![false; n];
        let mut work: Vec<u32> = Vec::new();
        // An id of an older generation keeps nothing (its unit is gone).
        let generations: Vec<u32> = self.vm.unit_slots.iter().map(|u| u.generation).collect();
        let mark = |u: u32, live: &mut Vec<bool>, work: &mut Vec<u32>| {
            let i = index_of(u);
            if generations.get(i) == Some(&generation_of(u))
                && let Some(l) = live.get_mut(i)
                && !*l
            {
                *l = true;
                work.push(u);
            }
        };
        for f in &self.vm.frames {
            mark(f.unit, &mut live, &mut work);
        }
        for &u in &self.vm.pinned_units {
            mark(u, &mut live, &mut work);
        }
        let call_site_protos: Vec<Option<u32>> = self
            .vm
            .realms
            .iter()
            .map(|r| r.intrinsics.call_site_prototype.as_object())
            .collect();
        for cell in self.heap.objects.cells() {
            if let Some(Callable::Code { unit, .. }) = cell.callable() {
                mark(unit, &mut live, &mut work);
            }
            // A CallSite: its unit, an int in its third slot (only the
            // engine makes an object with these slots and prototype).
            if cell.kind() == ObjectKind::Ordinary
                && cell.internal().len() == 6
                && call_site_protos.contains(&cell.proto().as_object())
                && let Some(u) = cell.internal().get(2).and_then(|v| v.as_int())
            {
                mark(u32::try_from(u).unwrap_or(u32::MAX), &mut live, &mut work);
            }
        }
        for cell in self.heap.internals.cells() {
            match cell {
                // A module keeps its unit: what it exports is resolved
                // from it when another module links.
                InternalCell::Module(m) => mark(m.unit, &mut live, &mut work),
                InternalCell::Stack(s) => {
                    for f in &s.frames {
                        if !f.native {
                            mark(f.unit, &mut live, &mut work);
                        }
                    }
                }
                _ => {}
            }
        }
        // An eval's code keeps its caller's unit, for its frames' text.
        while let Some(u) = work.pop() {
            if let Some(Installed {
                origin:
                    Origin::Eval {
                        caller: Some((c, _, _)),
                        ..
                    },
                ..
            }) = self.vm.unit(u)
            {
                let c = *c;
                mark(c, &mut live, &mut work);
            }
        }
        let mut dropped: Vec<u32> = Vec::new();
        for (i, l) in live.iter().enumerate() {
            if !*l && !self.unit_is_free(i) {
                dropped.push(id_of(i, generations.get(i).copied().unwrap_or(0)));
            }
        }
        if dropped.is_empty() {
            return;
        }
        let gone: std::collections::HashSet<u32> = dropped.iter().copied().collect();
        let dead = std::sync::Arc::clone(&self.vm.dead_code);
        let mut reusable = Vec::with_capacity(dropped.len());
        for &id in &dropped {
            let index = index_of(id);
            if let Some(slot) = self.vm.unit_slots.get_mut(index) {
                // The next unit here is of the next generation: an id of
                // this one is refused from now on.
                let generation = slot.generation + 1;
                *slot = Installed {
                    code: std::sync::Arc::clone(&dead),
                    strings: Vec::new(),
                    keys: Vec::new(),
                    names: Vec::new(),
                    feedback: Vec::new(),
                    poly: Vec::new(),
                    origin: Origin::Script(Rc::from("")),
                    lines: std::cell::OnceCell::new(),
                    realm: slot.realm,
                    generation,
                };
                if generation < LAST_GENERATION {
                    reusable.push(u32::try_from(index).unwrap_or(u32::MAX));
                }
            }
        }
        // A template object is the site's for as long as its unit lives.
        for realm in &mut self.vm.realms {
            realm.templates.retain(|&(u, _, _), _| !gone.contains(&u));
        }
        self.vm.free_units.extend(reusable);
    }

    /// The units installed and not dropped.
    #[cfg(test)]
    pub(crate) fn live_units(&self) -> usize {
        (0..self.vm.unit_slots.len())
            .filter(|&i| !self.unit_is_free(i))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use crate::agent::{Agent, AgentOptions, Outcome};

    /// Runs `source` in a fresh agent; its completion as text, and the
    /// agent's live and installed units after a last collection.
    fn run(source: &str) -> (String, usize, usize) {
        run_capped(source, super::MAX_UNITS)
    }

    /// The same, with at most `cap` units at once.
    fn run_capped(source: &str, cap: usize) -> (String, usize, usize) {
        let mut agent = Agent::new(AgentOptions::default());
        agent.set_unit_cap(cap);
        let text = agent.scope(|scope| match scope.run_script(source) {
            Ok(Outcome::Value(v)) => scope.to_text(v).unwrap_or_default(),
            Ok(Outcome::Threw(e)) => format!("threw {}", scope.to_text(e).unwrap_or_default()),
            Ok(Outcome::Terminated) => "terminated".to_owned(),
            Err(e) => format!("did not compile: {e}"),
        });
        agent.collect();
        (text, agent.live_units(), agent.vm.unit_slots.len())
    }

    /// Functions made by evals, an eval's lexical environment, a
    /// `Function` and an eval's stack text outlive their evals' units
    /// being dropped and their slots reused by later evals (run under
    /// gc-stress too, which collects at every allocation).
    #[test]
    fn what_an_eval_made_outlives_its_unit_being_dropped() {
        let (text, live, all) = run(r#"var f = eval('(function (a) { return a * 2; })');
var g = (function () { return eval('let q = 7; () => q + 1'); })();
var h = new Function('b', 'return b + "!"');
var k = (function outer() { return eval('(function inner() { return new Error("e").stack; })'); })();
var m = eval('(function () { return eval("(function inner2() { return new Error(\'m\').stack; })"); })()');
var late = eval('(function thrower() { return new Error("late"); })')();
var top = eval('new Error("top")');
var n = eval('new Function("return new Error(\'n\').stack")');
var last;
for (var i = 0; i < 300; i++) last = eval('((s) => s[0])`v' + i + '`');
[f(20), g(), h('x'), String(f), k(), m(), last, late.stack, top.stack, n()].join(' | ')"#);
        assert_eq!(
            text,
            concat!(
                "40 | 8 | x! | function (a) { return a * 2; } | Error: e\n",
                "    at inner (eval at outer (<anonymous>:4:36), <anonymous>:1:28)\n",
                "    at <anonymous>:11:33 | Error: m\n",
                "    at inner2 (eval at <anonymous> (eval at <anonymous> ",
                "(<anonymous>:5:9), <anonymous>:1:23), <anonymous>:1:29)\n",
                "    at <anonymous>:11:38 | v299 | Error: late\n",
                "    at thrower (eval at <anonymous> (<anonymous>:6:12), <anonymous>:1:30)\n",
                "    at <anonymous>:6:70 | Error: top\n",
                "    at eval (eval at <anonymous> (<anonymous>:7:11), <anonymous>:1:1)\n",
                "    at <anonymous>:7:11 | Error: n\n",
                "    at eval (eval at <anonymous> (eval at <anonymous> (<anonymous>:8:9), ",
                "<anonymous>:1:1), <anonymous>:3:8)\n",
                "    at <anonymous>:11:72"
            )
        );
        // Kept: the script's unit (its evals' caller); f's, g's, k's and
        // late's evals', h's and n's Functions', by their functions; m's
        // inner eval's; m's outer eval's, by an environment; top's, by its
        // error's captured stack alone (an eval's own code, no function);
        // n's eval's, by its Function's caller alone (the Function's scope
        // is the global one, so no environment of the eval's keeps it).
        // The 300 others are dropped, their slots reused, and none of
        // their template objects given to another's site.
        assert_eq!(live, 11);
        assert!(all <= super::INSTALLS_PER_COLLECTION, "{all} slots");
    }

    /// Units held past the cap (the lead's, 2026-12-05): the install that
    /// finds no slot, even after a collection, throws the out-of-memory
    /// `RangeError` a script can catch, and once the units are let go
    /// their slots serve again (under gc-stress too).
    #[test]
    fn units_held_past_the_cap_are_a_catchable_out_of_memory() {
        let (text, live, all) = run_capped(
            r#"var keep = [], caught = 'none';
try {
  for (var i = 0; i < 100; i++) keep.push(eval('(function () { return ' + i + '; })'));
} catch (e) {
  caught = (e instanceof RangeError) + ' ' + e.message + ' after ' + keep.length + ' ' + keep[6]();
}
keep = null;
caught + ' | ' + eval('6 * 7') + ' ' + new Function('return 1')()"#,
            8,
        );
        // The script's unit and seven evals' fill the eight slots.
        assert_eq!(text, "true Out of memory after 7 6 | 42 1");
        // Nothing refers to any of them once the script is done.
        assert_eq!(live, 0);
        assert_eq!(all, 8);
    }

    /// 100,000 evals keep the units flat: no more slots than a
    /// collection's worth of installs (the lead's test, 2026-11-26).
    /// Under gc-stress, which collects at every allocation, 4,000 of
    /// them, still many collections' worth: the 100,000 take 140 s
    /// there, a quarter of that build's whole run.
    #[test]
    fn a_hundred_thousand_evals_keep_the_units_flat() {
        let evals = if cfg!(feature = "gc-stress") {
            4_000
        } else {
            100_000
        };
        let (text, live, all) = run(&format!(
            "var n = 0; for (var i = 0; i < {evals}; i++) n += eval('(' + i + ' & 1)'); n"
        ));
        assert_eq!(text, (evals / 2).to_string());
        assert!(live <= 2, "{live} live units");
        assert!(all <= super::INSTALLS_PER_COLLECTION + 1, "{all} slots");
    }

    /// J5.7c: a unit's top level has its strings made as it is
    /// installed; each other function its own as its first frame is
    /// pushed (a generator's at its call), and one never run never has
    /// them.
    #[test]
    fn a_function_s_strings_are_made_as_it_first_runs() {
        let mut agent = Agent::new(AgentOptions::default());
        let run = |agent: &mut Agent, source: &str| {
            agent.scope(|scope| match scope.run_script(source) {
                Ok(Outcome::Value(v)) => scope.to_text(v).unwrap_or_default(),
                _ => "failed".to_owned(),
            })
        };
        let text = run(
            &mut agent,
            "function never() { return 'never' + '-made'; }
             function once() { return 'made' + '-once'; }
             function* gen() { yield 'from' + '-gen'; }
             var g = gen(); once()",
        );
        assert_eq!(text, "made-once");
        // Each function's constants, and how many of its strings are made.
        let made = |agent: &Agent, name: &str| {
            let name: Vec<u16> = name.encode_utf16().collect();
            agent
                .vm
                .unit_slots
                .iter()
                .find_map(|u| {
                    let i = u.code.functions.iter().position(|f| *f.name == *name)?;
                    let f = u.code.functions.get(i)?;
                    let strings = u.strings.get(i).map_or(0, Vec::len);
                    let keys = u.keys.get(i).map_or(0, Vec::len);
                    assert_eq!(strings, keys);
                    Some((f.constants.len(), strings))
                })
                .unwrap_or((usize::MAX, 0))
        };
        let (never, never_made) = made(&agent, "never");
        assert!(never > 0);
        assert_eq!(never_made, 0);
        let (once, once_made) = made(&agent, "once");
        assert!(once > 0);
        assert_eq!(once_made, once);
        // A generator's call is its first frame, which runs to its start.
        let (gen_all, gen_made) = made(&agent, "gen");
        assert!(gen_all > 0);
        assert_eq!(gen_made, gen_all);
        assert_eq!(run(&mut agent, "g.next().value"), "from-gen");
        assert_eq!(made(&agent, "never").1, 0);
        assert_eq!(run(&mut agent, "never()"), "never-made");
    }

    /// J5.7c (the lead's test): every closure of a function holds one
    /// `name` string, made by its own agent in its own unit: a worker's
    /// agent and the main one, running the same compiled code on two
    /// threads (and under gc-stress collecting at every allocation),
    /// each keep their own, a string of their own heap, never the shared
    /// code's.
    #[test]
    fn a_function_s_name_is_its_agent_s_own() {
        let source = "function make() { return function named() {}; }
            var fs = [];
            for (var i = 0; i < 64; i++) fs.push(make());
            fs.every(function (f) { return f.name === 'named'; }) + ' ' + fs.length";
        let compiled = crate::Compiled::script(source).expect("it compiles");
        // Runs the code in a new agent; what it gave, and the text of each
        // name the agent's units hold, read from its own heap.
        let run = |compiled: &crate::Compiled| {
            let mut agent = Agent::new(AgentOptions::default());
            let first = agent.scope(|scope| {
                match scope.run_compiled(compiled, "https://example.com/n.js") {
                    crate::Classic::Value(v) => scope.to_text(v).unwrap_or_default(),
                    _ => "failed".to_owned(),
                }
            });
            // No closure holds the name now: the strings made next take
            // the cells a name the unit did not keep would have left.
            agent.scope(|scope| {
                let _ = scope.run_script("fs = null;");
            });
            agent.collect();
            let again = agent.scope(|scope| {
                match scope.run_script(
                    "var junk = [];
                     for (var j = 0; j < 256; j++) junk.push('junk' + j);
                     make().name + ' ' + make().name",
                ) {
                    Ok(Outcome::Value(v)) => scope.to_text(v).unwrap_or_default(),
                    _ => "failed".to_owned(),
                }
            });
            let text = format!("{first} {again}");
            agent.collect();
            let names: Vec<String> = agent
                .vm
                .unit_slots
                .iter()
                .flat_map(|u| u.names.iter())
                .filter(|v| !v.is_undefined())
                .map(|v| {
                    v.as_string()
                        .and_then(|s| agent.heap.strings.get(s))
                        .map_or_else(|| "not a string of this heap".to_owned(), |c| c.to_text())
                })
                .collect();
            (text, names)
        };
        let worker = std::thread::scope(|threads| {
            let worker = threads.spawn(|| run(&compiled));
            let main = run(&compiled);
            (main, worker.join().expect("the worker ran"))
        });
        let (main, worker) = worker;
        for (text, names) in [main, worker] {
            assert_eq!(text, "true 64 named named");
            assert!(names.iter().any(|n| n == "named"), "{names:?}");
            assert!(
                names.iter().all(|n| !n.contains("not a string")),
                "{names:?}"
            );
        }
    }
}
