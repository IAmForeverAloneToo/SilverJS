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

#[test]
fn a_write_to_an_own_property_is_kept_by_its_shape() {
    // Written and read back; then objects whose `x` is not writable, an
    // accessor, or a prototype's, at the same site, sloppy and strict.
    check(
        &script(
            "function w(o, v) { o.x = v; return o.x; }
             for (var i = 0; i < 20; i++) w({x: 0, y: 1}, i);
             out.push(w({x: 0, y: 1}, 'a'));
             out.push(w({y: 1, x: 0}, 'b'));
             var ro = {x: 0, y: 1}; Object.defineProperty(ro, 'x', {writable: false});
             out.push(w(ro, 'c'));
             var acc = {y: 1, get x() { return 'got'; }, set x(v) { out.push('set ' + v); }};
             out.push(w(acc, 'd'));
             var frozen = Object.freeze({x: 0, y: 1});
             out.push(w(frozen, 'e'));
             'use strict';
             function s(o, v) { 'use strict'; o.x = v; return o.x; }
             for (var i = 0; i < 20; i++) s({x: 0, y: 1}, i);
             try { s(frozen, 'f'); out.push('no throw'); } catch (e) { out.push(e.name); }",
        ),
        "a,b,0,set d,got,0,TypeError",
    );
}

#[test]
fn an_added_property_takes_its_transition_while_it_may() {
    // A constructor's adds, past the inline slots; then an object made
    // inextensible, a setter and a read-only key put on the prototype.
    check(
        &script(
            "function P(a) { this.a = a; this.b = a + 1; this.c = a + 2; this.d = a + 3;
               this.e = a + 4; this.f = a + 5; }
             var ps = []; for (var i = 0; i < 30; i++) ps.push(new P(i));
             out.push(ps[29].f, Object.keys(ps[7]).join(''));
             function add(o, v) { o.z = v; return o.z; }
             for (var i = 0; i < 20; i++) add({q: 1}, i);
             var shut = {q: 1}; Object.preventExtensions(shut);
             out.push(add(shut, 'x'), Object.keys(shut).join(''));
             var proto = {};
             function addp(o, v) { o.z = v; return Object.keys(o).join(''); }
             for (var i = 0; i < 20; i++) addp(Object.create(proto), i);
             Object.defineProperty(proto, 'z', {set(v) { out.push('setter ' + v); }, configurable: true});
             out.push(addp(Object.create(proto), 'y'));
             Object.defineProperty(proto, 'z', {value: 'ro', writable: false});
             var o = Object.create(proto); out.push(addp(o, 'w') + '/' + o.z);",
        ),
        "34,abcdef,,q,setter y,,/ro",
    );
}

#[test]
fn an_object_gaining_a_key_through_an_add_tells_the_reads_that_watch_it() {
    // `q` is watched (a read looked through it to `r`): an add to it at
    // a warm site must bump the epoch, and the read find it there.
    check(
        &script(
            "var r = {k: 'r'}; var q = Object.create(r); var child = Object.create(q);
             function g(o) { return o.k; }
             out.push(warm(g, child));
             function s(o, v) { o.k = v; }
             for (var i = 0; i < 20; i++) s(Object.create(r), i);
             s(q, 'q');
             out.push(g(child));",
        ),
        "r,q",
    );
}

#[test]
fn a_site_of_a_few_shapes_keeps_each_and_of_many_goes_megamorphic() {
    check(
        &script(
            "function f(o) { return o.v; }
             function w(o, x) { o.v = x; return o.v; }
             var few = [{v: 1}, {a: 0, v: 2}, Object.create({v: 3}), {b: 0, c: 0, v: 4}];
             for (var n = 0; n < 10; n++) for (var i = 0; i < few.length; i++) f(few[i]);
             for (var i = 0; i < few.length; i++) out.push(f(few[i]));
             var many = [];
             for (var i = 0; i < 12; i++) { var o = {}; o['k' + i] = i; o.v = 'm' + i; many.push(o); }
             for (var n = 0; n < 3; n++) for (var i = 0; i < many.length; i++) f(many[i]);
             out.push(f(many[3]), f(many[11]), f(few[2]), f({}));
             for (var n = 0; n < 3; n++) for (var i = 0; i < many.length; i++) w(many[i], n);
             out.push(w(many[5], 'x'), many[5].v, w(few[2], 'own'), few[2].v);",
        ),
        "1,2,3,4,m3,m11,3,,x,x,own,own",
    );
}

#[test]
fn keyed_names_through_the_megamorphic_table_are_told_apart() {
    // Fifty keys of twenty shapes, each read and written by name. About a
    // hundred other names are interned between each two keys, so that
    // their ids span far more than the table (a multiplicative hash
    // keeps ids near each other apart): keys of one shape then share
    // places in it, and only the key tells their entries apart.
    check(
        &script(
            "var junk = {};
             for (var k = 0; k < 50; k++) {
               for (var j = 0; j < 50 + (k * 37) % 97; j++) junk['g' + k + '_' + j] = 0;
               junk['k' + k] = 0;
             }
             var objs = [];
             for (var s = 0; s < 20; s++) {
               var o = {}; o['lead' + s] = s;
               for (var k = 0; k < 50; k++) o['k' + k] = s * 100 + k;
               objs.push(o);
             }
             var sum = 0, bad = 0;
             for (var n = 0; n < 3; n++)
               for (var s = 0; s < 20; s++)
                 for (var k = 0; k < 50; k++) {
                   var v = objs[s]['k' + k]; if (v !== s * 100 + k + n) bad++;
                   objs[s]['k' + k] = v + 1; sum += v;
                 }
             var sym = Symbol('s'); var t = {}; t[sym] = 'sym'; t.name = 'name';
             out.push(bad, sum, t[sym], t['name'], t['nope'], [1, 2]['length']);",
        ),
        "0,2926500,sym,name,,2",
    );
}

#[test]
fn an_index_is_read_from_a_vector_of_elements_where_it_is_held() {
    // A hole read from the prototype; a string, an arguments object, a
    // typed array and a sparse array read as before.
    check(
        &script(
            "function at(o, i) { return o[i]; }
             var a = [1, 2, 3]; for (var i = 0; i < 20; i++) at(a, i % 3);
             Array.prototype[5] = 'proto';
             var holey = [1, , 3]; holey[5] = undefined; delete holey[5];
             out.push(at(a, 0), at(a, 2), at(a, 3), at(holey, 1), at(holey, 5), at(holey, 2));
             delete Array.prototype[5];
             (function (x) { x = 'mapped'; out.push(at(arguments, 0)); })('arg');
             out.push(at('str', 1), at(new Uint8Array([7, 8]), 1), at({0: 'zero'}, 0));
             var sparse = []; sparse[100000] = 's'; out.push(at(sparse, 100000));
             var getter = [1]; Object.defineProperty(getter, 0, {get() { return 'g'; }});
             out.push(at(getter, 0));",
        ),
        "1,3,,,proto,3,mapped,t,8,zero,s,g",
    );
}

#[test]
fn collections_between_writes_forget_what_they_freed() {
    // Under stress every allocation collects: the adds' shapes, made and
    // freed between, are never taken for others.
    let src = script(
        "function P(a) { this.a = a; this.b = [a]; this.c = {a: a}; }
         var keep = [];
         for (var i = 0; i < 40; i++) { var p = new P(i); if (i % 3 == 0) keep.push(p); }
         function add(o, k, v) { o[k] = v; o.z = v; return o.z; }
         for (var i = 0; i < 40; i++) keep.push(add({}, 'n' + (i % 7), i));
         out.push(keep.length, keep[13].c.a, keep[20]);",
    );
    let want = "54,39,6";
    assert_eq!(run_with(&src, false, true), want, "caches off");
    assert_eq!(run_with(&src, true, true), want, "caches on");
}
