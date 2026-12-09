//! The inline caches (J6b): each script runs with the caches on and
//! off, and must come to the same text either way. Each warms a site
//! with a loop, then changes what the site would find, and reads again.

use crate::agent::{Agent, AgentOptions, Outcome};

fn run_with(src: &str, ics: bool, stress: bool) -> String {
    let mut agent = Agent::new(AgentOptions::default());
    agent.set_inline_caches(ics);
    agent.set_stress(stress);
    agent.scope(|scope| match scope.run_script(src) {
        Ok(Outcome::Value(v)) => scope
            .string_text(v)
            .unwrap_or_else(|| "not a string".into()),
        Ok(Outcome::Threw(_)) => "threw".into(),
        Ok(Outcome::Terminated) => "terminated".into(),
        Err(e) => format!("compile error: {e}"),
    })
}

/// `src`'s result, the same with the caches on and off.
fn check(src: &str, want: &str) {
    assert_eq!(run_with(src, false, false), want, "caches off: {src}");
    assert_eq!(run_with(src, true, false), want, "caches on: {src}");
}

/// The prelude: `warm(f, o)` runs `f(o)` enough times to fill its
/// sites, and `out` collects what is read.
const WARM: &str =
    "var out = []; function warm(f, o) { for (var i = 0; i < 20; i++) f(o); return f(o); }\n";

fn script(body: &str) -> String {
    format!("{WARM}{body}\nout.join(',')")
}

#[test]
fn an_own_property_is_read_by_its_shape() {
    check(
        &script(
            "function f(o) { return o.x; }
             out.push(warm(f, {x: 1}));
             out.push(f({x: 2}));
             out.push(f({y: 0, x: 3}));
             out.push(f({}));
             var d = {x: 4}; delete d.x; d.x = 5; out.push(f(d));",
        ),
        "1,2,3,,5",
    );
}

#[test]
fn a_prototype_s_property_follows_its_changes() {
    // A value written, a key gained on an object between, the holder's
    // key deleted, a getter put in its place, the chain changed.
    check(
        &script(
            "function f(o) { return o.m; }
             var top = {m: 'top'};
             var mid = Object.create(top);
             var o = Object.create(mid);
             out.push(warm(f, o));
             top.m = 'top2'; out.push(f(o));
             mid.m = 'mid'; out.push(f(o));
             delete mid.m; out.push(f(o));
             Object.defineProperty(top, 'm', {get() { return 'getter'; }, configurable: true});
             out.push(f(o));
             Object.setPrototypeOf(mid, {m: 'other'}); out.push(f(o));
             delete Object.getPrototypeOf(mid).m; out.push(f(o));",
        ),
        "top,top2,mid,top2,getter,other,",
    );
}

#[test]
fn objects_of_one_shape_and_other_prototypes_are_told_apart() {
    check(
        &script(
            "function f(o) { return o.k; }
             var a = Object.create({k: 'a'});
             var b = Object.create({k: 'b'});
             out.push(warm(f, a)); out.push(f(b)); out.push(f(a));
             Object.setPrototypeOf(a, {k: 'a2'}); out.push(f(a));",
        ),
        "a,b,a,a2",
    );
}

#[test]
fn a_prototype_in_dictionary_mode_is_read_by_its_entries() {
    // Past the shaped limit, then frozen, then a key deleted before
    // the one read: the entries move.
    check(
        &script(
            "function f(o) { return o.k; }
             var p = {};
             for (var i = 0; i < 80; i++) p['p' + i] = i;
             p.k = 'k';
             var o = Object.create(p);
             out.push(warm(f, o));
             delete p.p3; out.push(f(o));
             Object.freeze(p); out.push(f(o));
             var q = Object.create(Object.freeze({a: 1, k: 'q'}));
             out.push(warm(f, q)); out.push(f(o));",
        ),
        "k,k,k,q,k",
    );
}

#[test]
fn the_kinds_whose_keys_are_not_their_shape_s_are_told_apart() {
    // An array's and a String wrapper's `length`, a typed array's
    // numeric key, a proxy: each against a plain object of no keys, of
    // the same prototype too.
    check(
        &script(
            "function f(o) { return o.length; }
             var P = {length: 'proto'};
             out.push(warm(f, Object.create(P)));
             out.push(f(Object.setPrototypeOf([1, 2, 3], P)));
             out.push(f(Object.setPrototypeOf(new String('ab'), P)));
             out.push(f([1, 2, 3])); out.push(f(new String('ab')));
             out.push(f(Object.create([1, 2]))); out.push(f({}));
             function g(o) { return o['1.5']; }
             var t = new Float64Array(2);
             out.push(warm(g, Object.create({'1.5': 'p'}))); out.push(g(t));
             Object.prototype['1.5'] = 'op'; out.push(g(t)); out.push(g({}));
             function h(o) { return o.z; }
             out.push(warm(h, {}));
             out.push(h(new Proxy({}, {get() { return 'trap'; }})));",
        ),
        "proto,3,2,3,2,2,,p,,,op,,trap",
    );
}

#[test]
fn a_getter_on_a_prototype_is_called_with_the_receiver() {
    check(
        &script(
            "function f(o) { return o.who; }
             var p = {get who() { return this.name; }};
             var a = Object.create(p); a.name = 'a';
             var b = Object.create(p); b.name = 'b';
             out.push(warm(f, a)); out.push(f(b));",
        ),
        "a,b",
    );
}

#[test]
fn collections_between_reads_forget_what_they_freed() {
    // Under stress every allocation collects: objects and shapes the
    // caches named die, and their indices are reused by others.
    let src = script(
        "function f(o) { return o.v; }
         for (var round = 0; round < 30; round++) {
           var p = {}; p['r' + round] = 0; p.v = round;
           var o = Object.create(p);
           o['own' + (round % 3)] = 1;
           out.push(f(o));
           out.push(f({v: -round}));
         }",
    );
    let want: Vec<String> = (0..30)
        .flat_map(|r| [r.to_string(), (-r).to_string()])
        .collect();
    let want = want.join(",");
    assert_eq!(run_with(&src, false, true), want);
    assert_eq!(run_with(&src, true, true), want);
}

/// A site warmed on a shape that then dies: after a full collection the
/// shape's index is reused by the next shape made, which the site must
/// not take for it (the feedback forgets what the collection freed).
/// The agent is collected until no more of its shapes die, and the
/// indices freed before are taken by kept objects, so that the warmed
/// shape's is the one index free and the first object read takes it (a
/// site that saw another shape first would be megamorphic, and read
/// nothing kept).
#[test]
fn a_shape_s_index_reused_is_not_taken_for_the_one_kept() {
    let run = |agent: &mut Agent, src: &str| {
        agent.scope(|scope| match scope.run_script(src) {
            Ok(Outcome::Value(v)) => scope.to_text(v).unwrap_or_default(),
            _ => "failed".into(),
        })
    };
    for ics in [false, true] {
        let mut agent = Agent::new(AgentOptions::default());
        agent.set_inline_caches(ics);
        // The globals made first: a global gained later would give the
        // global object the freed index.
        run(
            &mut agent,
            "var seen = []; function f(o) { return o.only_here; }
             function read() {
               for (var i = 0; i < 40; i++) {
                 var o = {}; o['fresh' + i] = 'wrong';
                 var r = f(o); if (r !== undefined) seen.push(r);
               }
               return seen.length + ':' + f({only_here: 'new'});
             }
             var keep = [];
             function fill() {
               for (var i = 0; i < 3000; i++) { var o = {}; o['kept' + i] = i; keep.push(o); }
             }
             function warm() { var a = {only_here: 'old'};
               for (var i = 0; i < 20; i++) f(a); }",
        );
        let mut live = usize::MAX;
        while agent.heap.shapes.arena.len() < live {
            live = agent.heap.shapes.arena.len();
            agent.collect();
        }
        run(&mut agent, "fill()");
        agent.collect();
        let live = agent.heap.shapes.arena.len();
        run(&mut agent, "warm()");
        agent.collect();
        assert_eq!(
            agent.heap.shapes.arena.len(),
            live,
            "one shape made and freed"
        );
        assert_eq!(run(&mut agent, "read()"), "0:new", "caches {ics}");
    }
}
