//! The interpreter: scripts run end to end through the embedding API,
//! their results and errors checked, the errors' messages against the
//! reference browser's observed wording (docs/chrome-surface.md).

use crate::agent::{Agent, AgentOptions, GetResult, Outcome, Scope};

/// What a script came to, as text: a number, a string in quotes, a
/// literal, or `throw Name: message`.
fn describe(scope: &mut Scope<'_>, outcome: Outcome<'_>) -> String {
    match outcome {
        Outcome::Value(v) => {
            if let Some(n) = scope.as_number(v) {
                return crate::number::number_to_string(n);
            }
            if let Some(s) = scope.string_text(v) {
                return format!("{s:?}");
            }
            let u = scope.undefined();
            if scope.same(v, u) {
                return "undefined".into();
            }
            format!("{:?}", scope.value_for_test(v))
        }
        Outcome::Threw(e) => {
            let name = scope.key("name");
            let message = scope.key("message");
            let read = |scope: &mut Scope<'_>, k| match scope.get(e, k) {
                Some(GetResult::Value(v)) => scope.string_text(v).unwrap_or_default(),
                _ => String::new(),
            };
            let n = read(scope, name);
            let m = read(scope, message);
            format!("throw {n}: {m}")
        }
        Outcome::Terminated => "terminated".into(),
    }
}

fn run_in(agent: &mut Agent, src: &str) -> String {
    agent.scope(|scope| match scope.run_script(src) {
        Ok(outcome) => describe(scope, outcome),
        Err(e) => format!("compile error: {e}"),
    })
}

fn run(src: &str) -> String {
    let mut agent = Agent::new(AgentOptions::default());
    run_in(&mut agent, src)
}

#[test]
fn expressions_and_bindings() {
    assert_eq!(run("1 + 2 * 3"), "7");
    assert_eq!(run("let a = 5; a * 2 - 1"), "9");
    assert_eq!(run("0.1 + 0.2"), "0.30000000000000004");
    assert_eq!(run("2 ** 10"), "1024");
    assert_eq!(run("7 % 3 + (-7 % 3)"), "0");
    assert_eq!(run("(1 << 31) >>> 0"), "2147483648");
    assert_eq!(run("~5 | 2"), "-6");
    assert_eq!(run("2147483647 + 1"), "2147483648");
    assert_eq!(run("'a' + 1 + 2"), "\"a12\"");
    assert_eq!(run("1 + 2 + 'a'"), "\"3a\"");
    assert_eq!(run("'5' * '2'"), "10");
    assert_eq!(run("+'  0x10  ' + +'1e3' + +''"), "1016");
    assert_eq!(
        run("notAGlobal"),
        "throw ReferenceError: notAGlobal is not defined"
    );
    assert_eq!(
        run("typeof 1 + typeof 'x' + typeof undefined + typeof null + typeof function () {}"),
        "\"numberstringundefinedobjectfunction\""
    );
    assert_eq!(run("typeof notDeclared"), "\"undefined\"");
    assert_eq!(run("var x = 1; x += 2; x++; x"), "4");
    assert_eq!(run("1 < 2 && 'a' < 'b' && !(2 < 1) && 'b' > 'a'"), "true");
    assert_eq!(
        run("null == undefined && 1 == '1' && 0 == false && !(null == 0)"),
        run("true")
    );
    assert_eq!(run("NaN === NaN || 0 === -0"), run("true"));
    assert_eq!(run("`a${1 + 1}b${'c'}`"), "\"a2bc\"");
    assert_eq!(run("let o = null; o ?? 'd'"), "\"d\"");
    assert_eq!(run("void 0"), "undefined");
}

#[test]
fn functions_closures_and_recursion() {
    // A sloppy call with no receiver gets the global object.
    assert_eq!(
        run(
            "function f() { return this; } (f() === globalThis) + ',' + (f.call(null) === globalThis)"
        ),
        "\"true,true\""
    );
    assert_eq!(
        run("function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); } fib(20)"),
        "6765"
    );
    assert_eq!(
        run(
            "function counter() { let n = 0; return () => ++n; } const c = counter(); c(); c(); c()"
        ),
        "3"
    );
    // Each iteration's `let` is a binding of its own.
    assert_eq!(
        run(
            "const fs = []; for (let i = 0; i < 3; i++) fs.push(() => i); fs[0]() + fs[1]() * 10 + fs[2]() * 100"
        ),
        "210"
    );
    assert_eq!(
        run(
            "function f(a, b = a + 1, ...rest) { return a + b + rest.length; } f(1) + f(1, 5, 0, 0)"
        ),
        "11"
    );
    assert_eq!(
        run("function f() { return arguments.length + arguments[1]; } f(1, 2, 3)"),
        "5"
    );
    assert_eq!(
        run("(function g(n) { return n ? g(n - 1) + 1 : 0; })(5)"),
        "5"
    );
    assert_eq!(run("var o = { k: 2, m() { return this.k; } }; o.m()"), "2");
    assert_eq!(
        run(
            "function P(x) { this.x = x; } P.prototype.get = function () { return this.x * 2; }; new P(4).get()"
        ),
        "8"
    );
    assert_eq!(
        run("function P() {} var p = new P(); p instanceof P && !({} instanceof P)"),
        run("true")
    );
    assert_eq!(run("function F() { return { y: 1 }; } new F().y"), "1");
    assert_eq!(
        run("({ get x() { return 7; }, set x(v) { this.y = v; } }).x"),
        "7"
    );
    assert_eq!(
        run("var o = { set x(v) { this.y = v * 2; } }; o.x = 4; o.y"),
        "8"
    );
    assert_eq!(
        run("(function () { 'use strict'; return this; })()"),
        "undefined"
    );
    assert_eq!(run("(function () { return typeof this; })()"), "\"object\"");
    assert_eq!(
        run("var f = function () {}; f.name + (() => 1).name.length"),
        "\"f0\""
    );
}

#[test]
fn objects_arrays_and_strings() {
    assert_eq!(
        run("var a = []; a.push(1, 2); a.push(3); a.length + a[2]"),
        "6"
    );
    assert_eq!(run("var a = [1, , 3]; a.length + (1 in a ? 10 : 0)"), "3");
    assert_eq!(
        run("var o = { a: 1, b: 2 }; o.c = 3; delete o.a; var s = ''; for (var k in o) s += k; s"),
        "\"bc\""
    );
    assert_eq!(
        run("var o = { x: 1 }; 'x' in o && !('y' in o)"),
        run("true")
    );
    assert_eq!(run("'abc'.length + 'abc'[1]"), "\"3b\"");
    assert_eq!(run("var o = { ['a' + 1]: 5 }; o.a1"), "5");
    assert_eq!(run("var p = { k: 1 }; var o = { __proto__: p }; o.k"), "1");
    assert_eq!(
        run("var o = { ...{ a: 1, b: 2 }, c: 3 }; o.a + o.b + o.c"),
        "6"
    );
    assert_eq!(run("String({})"), "\"[object Object]\"");
    assert_eq!(run("'' + {}"), "\"[object Object]\"");
    assert_eq!(run("var o = { valueOf() { return 41; } }; o + 1"), "42");
    assert_eq!(run("var o; with ({ z: 9 }) { o = z; } o"), "9");
    assert_eq!(run("let x = 1; { let x = 2; } x"), "1");
    assert_eq!(
        run("switch (3) { case 1: 'a'; break; case 3: 'c'; default: 'd'; }"),
        "\"d\""
    );
}

#[test]
fn exceptions_unwind_through_handlers() {
    assert_eq!(
        run(
            "var s = ''; try { s += 'a'; throw 1; } catch (e) { s += 'b' + e; } finally { s += 'c'; } s"
        ),
        "\"ab1c\""
    );
    assert_eq!(
        run("function f() { try { return 1; } finally { g = 2; } } var g; f() + g"),
        "3"
    );
    assert_eq!(
        run(
            "function f() { throw 5; } function h() { try { f(); } catch (e) { return e * 2; } } h()"
        ),
        "10"
    );
    assert_eq!(
        run(
            "var log = ''; for (var i = 0; i < 3; i++) { try { if (i == 1) continue; log += i; } finally { log += 'f'; } } log"
        ),
        "\"0ff2f\""
    );
    assert_eq!(run("try { null.x } catch (e) { typeof e }"), "\"object\"");
    assert_eq!(run("throw 'raw'"), "throw : ");
    assert_eq!(
        run("var e = null; try { undefined.x; } catch (x) { e = x; } '' + e"),
        "\"TypeError: Cannot read properties of undefined (reading 'x')\""
    );
    // A finally block that completes normally keeps the try's
    // completion value (section 14.15.3); a break in it does not.
    assert_eq!(run("1; try { 2; } finally { 3; }"), "2");
    assert_eq!(
        run("try { throw 0; } catch (e) { 'c'; } finally { 'f'; }"),
        "\"c\""
    );
    assert_eq!(
        run("do { try { 2; } finally { 3; break; } } while (false)"),
        "3"
    );
}

#[test]
fn errors_are_worded_as_chrome_words_them() {
    // docs/chrome-surface.md, the rows J2.4 makes observable.
    assert_eq!(
        run("var o = null; o.length"),
        "throw TypeError: Cannot read properties of null (reading 'length')"
    );
    assert_eq!(
        run("var o; o.length"),
        "throw TypeError: Cannot read properties of undefined (reading 'length')"
    );
    assert_eq!(
        run("var o = null; o.x = 1"),
        "throw TypeError: Cannot set properties of null (setting 'x')"
    );
    assert_eq!(
        run("var o; o.x = 1"),
        "throw TypeError: Cannot set properties of undefined (setting 'x')"
    );
    assert_eq!(
        run("var o = {}; o.f()"),
        "throw TypeError: o.f is not a function"
    );
    assert_eq!(
        run("var o = { f: 1 }; new o.f()"),
        "throw TypeError: o.f is not a constructor"
    );
    assert_eq!(
        run("const c = 1; function f() { c = 2; } f()"),
        "throw TypeError: Assignment to constant variable."
    );
    assert_eq!(
        run("function f() { const c = 1; c = 2; } f()"),
        "throw TypeError: Assignment to constant variable."
    );
    assert_eq!(
        run("function f() { x; let x; } f()"),
        "throw ReferenceError: Cannot access 'x' before initialization"
    );
    assert_eq!(run("y"), "throw ReferenceError: y is not defined");
    assert_eq!(
        run("function f() { 'use strict'; undeclared = 1; } f()"),
        "throw ReferenceError: undeclared is not defined"
    );
    assert_eq!(
        run("var g = () => {}; new g()"),
        "throw TypeError: g is not a constructor"
    );
}

#[test]
fn deep_recursion_is_a_range_error() {
    assert_eq!(
        run("function f() { return f(); } f()"),
        "throw RangeError: Maximum call stack size exceeded"
    );
    // And it is catchable.
    assert_eq!(
        run("function f() { return f(); } try { f(); } catch (e) { 'caught' }"),
        "\"caught\""
    );
}

#[test]
fn the_interrupt_hook_terminates_past_every_finally() {
    let mut agent = Agent::new(AgentOptions::default());
    let mut calls = 0;
    agent.set_interrupt(Some(Box::new(move || {
        calls += 1;
        calls > 3
    })));
    assert_eq!(
        run_in(
            &mut agent,
            "var f = 0; try { while (true) {} } finally { f = 1; }"
        ),
        "terminated"
    );
    agent.set_interrupt(None);
    // The finally did not run, and the agent runs on.
    assert_eq!(run_in(&mut agent, "f"), "0");
}

#[test]
fn scripts_share_the_global_scope() {
    let mut agent = Agent::new(AgentOptions::default());
    assert_eq!(
        run_in(
            &mut agent,
            "let a = 1; const b = 2; var c = 3; function d() { return a + b + c; }"
        ),
        "undefined"
    );
    assert_eq!(run_in(&mut agent, "d() + globalThis.c"), "9");
    assert_eq!(
        run_in(&mut agent, "b = 5"),
        "throw TypeError: Assignment to constant variable."
    );
    assert_eq!(
        run_in(&mut agent, "let a = 2"),
        "throw SyntaxError: Identifier 'a' has already been declared"
    );
    assert_eq!(run_in(&mut agent, "typeof globalThis.a"), "\"undefined\"");
}

#[test]
fn the_micro_benches_compute_what_they_should() {
    // The bench programs (silver-work's silverjs-bench), smaller.
    let alloc = "function run(n) { let sum = 0; for (let i = 0; i < n; i++) { const p = { x: i, y: i + 1 }; sum += p.x + p.y; } return sum; } run(1000)";
    assert_eq!(run(alloc), "1000000");
    let push = "function run(n) { const a = []; for (let i = 0; i < n; i++) a.push(i); let s = 0; for (let i = 0; i < a.length; i++) s += a[i]; return s; } run(1000)";
    assert_eq!(run(push), "499500");
    let closures = "function make(k) { return function (x) { return x + k; }; } function run(n) { let sum = 0; for (let i = 0; i < n; i++) { const f = make(i & 7); sum = f(sum) | 0; } return sum; } run(1000)";
    assert_eq!(run(closures), "3500");
    let strings = "function run(n) { let t = 0; for (let j = 0; j < 3; j++) { let s = ''; for (let i = 0; i < n; i++) s += 'ab'; t += s.length; } return t; } run(100)";
    assert_eq!(run(strings), "600");
    let poly = "function run(n) { const os = [{ a: 1, x: 1 }, { b: 2, x: 2 }, { c: 3, d: 4, x: 3 }, { x: 4, e: 5 }]; let s = 0; for (let i = 0; i < n; i++) s += os[i & 3].x; return s; } run(8)";
    assert_eq!(run(poly), "20");
}

#[test]
fn collections_during_a_run_keep_what_the_frames_hold() {
    let mut agent = Agent::new(AgentOptions::default());
    agent.set_stress(true);
    let src = "function make(k) { let o = { k }; return () => o.k + k; } var fs = []; for (let i = 0; i < 40; i++) fs.push(make(i)); var s = ''; try { null.x; } catch (e) { s = '' + e; } fs[39]() + fs[1]() + s.length";
    assert_eq!(run_in(&mut agent, src), "135");
}

#[test]
fn edge_cases_the_sabotage_pass_named() {
    // A handler restores the environment of its try: a throw from a
    // block nested deeper leaves its environment behind.
    assert_eq!(
        run(
            "function f() { let x = 1; const h = () => x; { let w = 5; const g = () => w; try { { let z = 3; const q = () => z; throw q() + g(); } } catch (e) { return x + h() + w + e; } } } f()"
        ),
        "15"
    );
    assert_eq!(run("-1 >>> 0"), "4294967295");
    assert_eq!(run("NaN === NaN"), "false");
    assert_eq!(run("0 === -0"), "true");
    assert_eq!(run("1 / -0"), "-Infinity");
    // A key deleted while for-in walks is not visited.
    assert_eq!(
        run(
            "var o = { a: 1, b: 2, c: 3 }; var s = ''; for (var k in o) { if (k == 'a') delete o.b; s += k; } s"
        ),
        "\"ac\""
    );
    // A read-only property: ignored in sloppy code, a TypeError in strict.
    assert_eq!(run("function f() {} f.name = 'x'; f.name"), "\"f\"");
    assert_eq!(
        run("'use strict'; function f() {} f.name = 'x';"),
        "throw TypeError: Cannot assign to read only property 'name' of object '#<Object>'"
    );
    assert_eq!(run("var a = [1, 2]; a[1] = 5; a[0] + a[1] + a.length"), "8");
    assert_eq!(run("var a = []; a.push(1, 2); a[0] * 10 + a[1]"), "12");
}

#[test]
fn for_in_under_collection() {
    let mut agent = Agent::new(AgentOptions::default());
    agent.set_stress(true);
    let src = "var o = { a: 1, b: 2 }; var p = Object; var s = ''; for (var k in o) { var t = { k }; s += t.k; } s";
    assert_eq!(run_in(&mut agent, src), "\"ab\"");
    let src =
        "var o = { a: 1, b: 2, c: 3 }; var s = ''; for (var k in o) { var t = { k }; s += t.k; } s";
    assert_eq!(run_in(&mut agent, src), "\"abc\"");
}

/// The bytes of string units copied while `src` runs.
fn copies(agent: &mut Agent, src: &str) -> (String, usize) {
    let before = agent.heap.string_copies;
    let out = run_in(agent, src);
    (out, agent.heap.string_copies - before)
}

/// String building copies each unit a constant number of times: at two
/// sizes four times apart, the bytes copied stay under the same multiple
/// of the length built (J2.4b, the lead's conditions).
#[test]
fn building_a_string_copies_linearly() {
    let shapes = [
        (
            "append",
            "var s = ''; for (var i = 0; i < N; i++) s += 'ab'; s.length",
        ),
        (
            "prepend",
            "var s = ''; for (var i = 0; i < N; i++) s = 'ab' + s; s.length",
        ),
        (
            "alternating",
            "var s = ''; for (var i = 0; i < N; i++) { if (i & 1) s += 'ab'; else s = 'ab' + s; } s.length",
        ),
        (
            "right-leaning",
            "function r(i) { return i == 0 ? '' : 'ab' + r(i - 1); } var s = ''; for (var k = 0; k < N / 4000; k++) s = r(4000) + s; s.length",
        ),
    ];
    for (name, src) in shapes {
        for n in [20_000usize, 80_000] {
            let mut agent = Agent::new(AgentOptions::default());
            let (out, copied) = copies(&mut agent, &src.replace('N', &n.to_string()));
            assert_eq!(out, (2 * n).to_string(), "{name}");
            // Each unit a byte (Latin-1): at most 6 bytes copied per unit
            // built, whatever the size.
            assert!(
                copied <= 6 * 2 * n,
                "{name} at {n}: {copied} bytes copied for {} units",
                2 * n
            );
            // A buffer counted once, by its newest window: the heap does
            // not seem to grow by the whole string at every step.
            // (gc-stress builds collect at every allocation.)
            let collections = agent.heap_stats().collections;
            if !cfg!(feature = "gc-stress") {
                assert!(
                    collections < 100,
                    "{name} at {n}: {collections} collections"
                );
            }
        }
    }
}

#[test]
fn a_prefix_extended_twice_copies_the_second_time() {
    let mut agent = Agent::new(AgentOptions::default());
    let src = "var p = ''; for (var i = 0; i < 100; i++) p += 'ab'; var a = p + 'x'; var b = p + 'y'; \
               a[a.length - 1] + b[b.length - 1] + (a.length === b.length) + (p.length) + a.slice";
    let out = run_in(&mut agent, src);
    // Neither sees the other's unit; p sees neither.
    assert!(out.starts_with("\"xytrue200"), "{out}");
    let (out, copied) = copies(&mut agent, "var c = p + 'z'; c[c.length - 1]");
    assert_eq!(out, "\"z\"");
    // p no longer ends where its buffer is used to: c is a copy.
    assert!(copied >= 200, "{copied}");
}

#[test]
fn a_short_string_does_not_pin_a_long_buffer() {
    for stress in [false, true] {
        let mut agent = Agent::new(AgentOptions::default());
        agent.set_stress(stress);
        // 10 MB without stress; 100 KB under it, which collects at every
        // allocation.
        let doublings = if stress { 11 } else { 18 };
        let src = format!(
            "var base = ''; for (var i = 0; i < 40; i++) base += 'ab'; var keep = base + 'x'; \
             var big = keep; for (var i = 0; i < {doublings}; i++) big += big; big.length"
        );
        let out = run_in(&mut agent, &src);
        let n: usize = out.parse().unwrap();
        assert!(n >= 81 << doublings, "{out}");
        // While it lives, the heap counts it.
        agent.collect();
        let held = agent.heap_stats().bytes;
        assert!(
            held >= n,
            "stress {stress}: {held} bytes counted for {n} units held"
        );
        assert_eq!(run_in(&mut agent, "big = null; 0"), "0");
        agent.collect();
        agent.collect();
        let bytes = agent.heap_stats().bytes;
        assert!(
            bytes < 1 << 20,
            "stress {stress}: {bytes} bytes after dropping {n} units"
        );
        assert_eq!(run_in(&mut agent, "keep.length + keep[80]"), "\"81x\"");
    }
}

#[test]
fn building_under_collection_keeps_every_unit() {
    let mut agent = Agent::new(AgentOptions::default());
    agent.set_stress(true);
    let src = "var s = ''; var t = ''; for (var i = 0; i < 300; i++) { s += 'ab'; t = 'c' + t; if (i % 50 == 0) t = s + t; } \
               s.length + t.length + s[599] + t[0] + t[t.length - 1]";
    let expected = {
        let mut a = Agent::new(AgentOptions::default());
        a.set_stress(false);
        run_in(&mut a, src)
    };
    assert_eq!(run_in(&mut agent, src), expected);
}

#[test]
fn a_loop_of_continues_is_interrupted() {
    // `continue` to a loop's head jumps back, and charges the step budget
    // as the loop's own jump does: each of these ends at the hook's word.
    for src in [
        "var i = 0; while (true) { i++; continue; }",
        "var i = 0; outer: while (true) { while (true) { i++; continue outer; } }",
        "var i = 0; for (;;) { if (i++ >= 0) continue; }",
        "var i = 0; do { i++; continue; } while (true)",
        "function* g() { while (true) { i++; continue; } } var i = 0; g().next()",
    ] {
        let mut agent = Agent::new(AgentOptions::default());
        let mut calls = 0;
        agent.set_interrupt(Some(Box::new(move || {
            calls += 1;
            calls > 3
        })));
        assert_eq!(run_in(&mut agent, src), "terminated", "{src}");
        agent.set_interrupt(None);
        assert_eq!(run_in(&mut agent, "i > 0"), "true", "{src}");
    }
}

#[test]
fn a_large_generator_frame_resumed_charges_the_budget() {
    // J5.7b: a generator's registers come back to the stack at each
    // resume, charged as a frame's are when it starts. A unit read from
    // bytes whose generator has 640,000 registers and yields at every
    // step of a loop asks the interrupt hook at every resume (heavy's
    // fuzzing found one that ran 9,000 resumes of 20,000 in a budget).
    let mut unit = crate::compiler::compile(
        "function* g() { while (true) yield 1; } var it = g(), n = 0; while (true) { it.next(); n++; }",
        crate::parser::Goal::Script,
    )
    .expect("it compiles");
    unit.functions[1].register_count = 640_000;
    assert!(unit.validate().is_ok());
    let compiled = crate::embed::Compiled(std::sync::Arc::new(unit));
    let mut agent = Agent::new(AgentOptions::default());
    let mut calls = 0;
    agent.set_interrupt(Some(Box::new(move || {
        calls += 1;
        calls > 3
    })));
    agent.scope(|scope| {
        assert!(matches!(
            scope.run_compiled(&compiled, "https://example.com/g.js"),
            crate::Classic::Terminated
        ));
    });
    agent.set_interrupt(None);
    // 10,000 steps a resume: about one resume a call of the hook.
    let n: u32 = run_in(&mut agent, "n").parse().expect("a count");
    assert!(n <= 4, "{n} resumes");
}

/// Runs `source` compiled, its function `func` given `regs` registers,
/// then its jobs, the interrupt hook ending the run at its fourth call;
/// the global `n` after.
fn resumes_in_a_budget(source: &str, func: usize, regs: u32) -> u32 {
    let mut unit =
        crate::compiler::compile(source, crate::parser::Goal::Script).expect("it compiles");
    unit.functions[func].register_count = regs;
    assert!(unit.validate().is_ok());
    let compiled = crate::embed::Compiled(std::sync::Arc::new(unit));
    let mut agent = Agent::new(AgentOptions::default());
    let mut calls = 0;
    agent.set_interrupt(Some(Box::new(move || {
        calls += 1;
        calls > 3
    })));
    agent.scope(|scope| {
        let _ = scope.run_compiled(&compiled, "https://example.com/a.js");
        let _ = scope.run_jobs();
    });
    agent.set_interrupt(None);
    run_in(&mut agent, "n").parse().expect("a count")
}

#[test]
fn a_large_async_frame_resumed_charges_the_budget() {
    // J5.7b: an async function's registers come back at each resume
    // after an await, and an async generator's at each request, charged
    // as a generator's are (the lead's check of every path that puts a
    // saved frame back, 2026-12-08). 640,000 registers: 10,000 steps a
    // resume, about one resume a call of the hook.
    let awaits = resumes_in_a_budget(
        "var n = 0; async function f() { while (true) { await null; n++; } } f();",
        1,
        640_000,
    );
    assert!(awaits <= 4, "{awaits} resumes after an await");
}

#[test]
fn a_large_async_generator_frame_resumed_charges_the_budget() {
    // The same of an async generator's frame, resumed at each request.
    let requests = resumes_in_a_budget(
        "var n = 0; async function* g() { while (true) yield 1; }\n\
         var it = g(); function step() { n++; return it.next().then(step); } step();",
        1,
        640_000,
    );
    assert!(requests <= 5, "{requests} requests resumed");
}

#[test]
fn a_generator_resumed_past_the_stack_throws_and_can_run_again() {
    // J5.7b: a resume within another's that would pass the stack's bound
    // throws as a call past it does, the generator left as it was, and
    // its resume's own frame gone from the stack.
    let mut unit = crate::compiler::compile(
        "var b; function* g(x) { if (x) { try { b.next(); } catch (e) { yield e instanceof RangeError; } } yield 'b ran'; }
         b = g(false); var a = g(true); [a.next().value, b.next().value, new Error().stack.indexOf('next') < 0].join()",
        crate::parser::Goal::Script,
    )
    .expect("it compiles");
    unit.functions[1].register_count = (crate::interp::MAX_STACK_SLOTS / 2 + 1_000) as u32;
    assert!(unit.validate().is_ok());
    let compiled = crate::embed::Compiled(std::sync::Arc::new(unit));
    let mut agent = Agent::new(AgentOptions::default());
    let text =
        agent.scope(
            |scope| match scope.run_compiled(&compiled, "https://example.com/r.js") {
                crate::Classic::Value(v) => scope.to_text(v).unwrap_or_default(),
                crate::Classic::Threw(e) => {
                    format!("threw {}", scope.to_text(e).unwrap_or_default())
                }
                _ => "failed".to_owned(),
            },
        );
    assert_eq!(text, "true,b ran,true");
}

#[test]
fn a_large_frame_charges_the_budget() {
    // J5.7b: a frame's registers are filled as it starts, and charged as
    // steps (one for every 64): a function of a unit read from bytes may
    // say it needs nearly all the stack, and called in a loop must ask
    // the interrupt hook as often as the work it does, not once in ten
    // thousand calls.
    let mut unit = crate::compiler::compile(
        "var n = 0; function f() { n++; } while (true) f();",
        crate::parser::Goal::Script,
    )
    .expect("it compiles");
    // The stack's bound, less room for the script's own frame.
    unit.functions[1].register_count = (crate::interp::MAX_STACK_SLOTS - 64) as u32;
    assert!(unit.validate().is_ok());
    let compiled = crate::embed::Compiled(std::sync::Arc::new(unit));
    let mut agent = Agent::new(AgentOptions::default());
    let mut calls = 0;
    agent.set_interrupt(Some(Box::new(move || {
        calls += 1;
        calls > 3
    })));
    agent.scope(|scope| {
        assert!(matches!(
            scope.run_compiled(&compiled, "https://example.com/x.js"),
            crate::Classic::Terminated
        ));
    });
    agent.set_interrupt(None);
    // Each call reached the hook, the fourth ending the run as it began:
    // three calls ran, not thousands.
    assert_eq!(run_in(&mut agent, "n"), "3");
}

#[test]
fn a_plain_descriptor_reads_as_the_full_steps_do() {
    // J5.7c E: where ToPropertyDescriptor's fast path answers, its answer
    // is the full steps'; and it answers only for an ordinary object
    // whose prototypes hold no field, its own fields data properties no
    // step on which can throw.
    let source = "[
        {}, { value: 1 }, { value: undefined },
        { writable: true, value: 'x', enumerable: 1, configurable: '' },
        { get: function () {}, set: undefined }, { get: undefined },
        { set: function () {}, enumerable: true },
        { get: 1 }, { get: function () {}, value: 1 },
        { get value() { return 2; } },
        Object.create({ value: 1 }),
        Object.create(null, { value: { value: 3, enumerable: true } }),
        Object.create(null),
        Object.create({ get value() { return 1; } }),
        [1], function () {}, new Proxy({ value: 1 }, {}),
        { junk: 1, value: NaN, configurable: 0 },
        Object.create({ junk: 1 }),
        Object.assign(Object.create(Object.create({})), { value: 9 }),
    ]";
    let fast = [
        true, true, true, true, true, true, true, false, false, false, false, true, true, false,
        false, false, false, true, true, true,
    ];
    let mut agent = Agent::new(AgentOptions::default());
    let unit = crate::compiler::compile(source, crate::parser::Goal::Script).expect("it compiles");
    let crate::interp::Completion::Normal(list) =
        agent.run_compiled(unit, crate::interp::Origin::Script(std::rc::Rc::from("")))
    else {
        panic!("the list was not made");
    };
    agent.vm.temps.push(list);
    let o = list.as_object().expect("an array");
    for (i, &expected) in fast.iter().enumerate() {
        let index = u32::try_from(i).expect("small");
        let Some(crate::object::OwnProperty::Data { value: v, .. }) = agent
            .heap
            .get_own_property(o, crate::string::PropertyKey::Index(index))
        else {
            panic!("no candidate {i}");
        };
        let plain = agent.plain_descriptor(v);
        assert_eq!(plain.is_some(), expected, "candidate {i}");
        if let Some(plain) = plain {
            assert_eq!(
                Ok(plain),
                agent.full_descriptor(v).map_err(|_| ()),
                "candidate {i}"
            );
        }
    }
}

#[test]
fn a_descriptor_with_getters_proxies_or_inherited_fields_reads_them_all() {
    // J5.7c E: what the fast path leaves to the full steps is read as
    // they read it: a getter called, a proxy's traps in the fields'
    // order, a field inherited from Object.prototype or a prototype of
    // the object's own, and each error the steps throw.
    let out = run("var log = [];
        var o = {};
        Object.defineProperty(o, 'a', { get value() { log.push('getter'); return 1; }, writable: true });
        var handler = {
            has(t, k) { log.push('has ' + String(k)); return k in t; },
            get(t, k) { log.push('get ' + String(k)); return t[k]; },
        };
        Object.defineProperty(o, 'b', new Proxy({ value: 2, enumerable: true }, handler));
        Object.prototype.enumerable = true;
        Object.defineProperty(o, 'c', { value: 3 });
        delete Object.prototype.enumerable;
        Object.defineProperty(o, 'd', Object.create({ value: 4, writable: true }));
        Object.defineProperty(o, 'e', Object.create({ get value() { log.push('inherited'); return 5; } }));
        var errors = [];
        try { Object.defineProperty(o, 'f', { get: 1 }); } catch (e) { errors.push(e.message); }
        try { Object.defineProperty(o, 'g', { get: function () {}, value: 1 }); } catch (e) { errors.push(e.message); }
        var shown = ['a', 'b', 'c', 'd', 'e'].map(function (k) {
            var d = Object.getOwnPropertyDescriptor(o, k);
            return k + ':' + d.value + (d.writable ? 'w' : '') + (d.enumerable ? 'e' : '') + (d.configurable ? 'c' : '');
        });
        [log.join(), errors.join(' | '), shown.join()].join(' / ')");
    assert_eq!(
        out,
        "\"getter,has enumerable,get enumerable,has configurable,has value,get value,has writable,\
         has get,has set,inherited / Getter must be a function: 1 | Invalid property descriptor. \
         Cannot both specify accessors and a value or writable attribute / a:1w,b:2e,c:3e,d:4w,e:5\""
    );
}

#[test]
fn collections_held_while_a_realm_is_set_up_run_past_the_budget() {
    // J5.7c F: what a hold's code makes stays uncollected until the heap
    // is its budget past where the hold began; then a collection runs
    // anyway and the rest goes at the usual pace (the lead's condition:
    // no code in a hold grows the heap without bound).
    let mut agent = Agent::new(AgentOptions::default());
    // Under gc-stress, which collects at every allocation, hold or none,
    // fewer: the counts below would take an hour there.
    let (kept_n, garbage_n) = if cfg!(feature = "gc-stress") {
        (500, 2_000)
    } else {
        (20_000, 200_000)
    };
    // Kept: about 3 MB, past the first collection's 1 MB.
    let kept = format!(
        "var kept = []; for (var i = 0; i < {kept_n}; i++) kept.push({{ i: i, s: 'x' + i }}); kept.length"
    );
    let before = agent.heap.collections;
    let text = agent.scope(|scope| {
        scope.holding_collection(64 << 20, |scope| match scope.run_script(&kept) {
            Ok(Outcome::Value(v)) => scope.to_text(v).unwrap_or_default(),
            _ => "failed".to_owned(),
        })
    });
    assert_eq!(text, kept_n.to_string());
    if !cfg!(feature = "gc-stress") {
        assert_eq!(agent.heap.collections, before, "none within the budget");
    }
    assert_eq!(agent.held_until, None, "the hold ended with its code");
    // Garbage past a 1 MB budget: collected as it goes, the heap bounded.
    let garbage =
        format!("for (var i = 0; i < {garbage_n}; i++) {{ var o = {{ i: i, s: 'y' + i }}; }} i");
    let before = agent.heap.collections;
    let start = agent.heap.bytes();
    let text = agent.scope(|scope| {
        scope.holding_collection(1 << 20, |scope| {
            let text = match scope.run_script(&garbage) {
                Ok(Outcome::Value(v)) => scope.to_text(v).unwrap_or_default(),
                _ => "failed".to_owned(),
            };
            (text, scope.agent_ref().held_until)
        })
    });
    assert_eq!(text.0, garbage_n.to_string());
    // Under gc-stress the heap never grows a budget past the hold's
    // start, every allocation collecting: the hold is never spent there.
    if !cfg!(feature = "gc-stress") {
        assert_eq!(text.1, None, "the budget spent ends the hold");
    }
    assert!(
        agent.heap.collections > before + 1,
        "collected past the budget"
    );
    assert!(
        agent.heap.bytes() < start + (16 << 20),
        "{} bytes",
        agent.heap.bytes() - start
    );
    // Nested: an inner hold keeps within its outer's budget, and the
    // outer goes on after it.
    agent.scope(|scope| {
        scope.holding_collection(8 << 20, |scope| {
            let outer = scope.agent_ref().held_until;
            scope.holding_collection(64 << 20, |scope| {
                assert_eq!(scope.agent_ref().held_until, outer);
            });
            assert_eq!(scope.agent_ref().held_until, outer);
        });
    });
    assert_eq!(agent.held_until, None);
}

#[test]
fn a_hook_on_the_clock_ends_a_slow_loop_that_allocates() {
    // The fuzz targets' deadline (fuzz/fuzz_targets/deadline.rs): a hook
    // that stops a run by wall-clock time, not steps, ends even a loop
    // that makes a string and a key at every step (slow where the heap is
    // checked at every collection) as a terminated run, not a failure,
    // soon after the time it was given and well inside the targets' ten
    // seconds; and the agent runs on after it. Under gc-stress, where
    // each allocation collects the heap and ten thousand steps of this
    // loop (the hook is asked once each) take most of a minute, a loop
    // that allocates nothing, held to the same time.
    let src = if cfg!(feature = "gc-stress") {
        "var i = 0; for (;;) { i++; }"
    } else {
        "var o = {}, i = 0; for (;;) { o['k' + (i++ % 1000)] = 'x'.repeat(64) + i; }"
    };
    let mut agent = Agent::new(AgentOptions::default());
    let began = std::time::Instant::now();
    agent.set_interrupt(Some(Box::new(move || {
        began.elapsed() >= std::time::Duration::from_secs(1)
    })));
    assert_eq!(run_in(&mut agent, src), "terminated");
    let took = began.elapsed();
    assert!(
        took < std::time::Duration::from_secs(10),
        "ended after {took:?}"
    );
    agent.set_interrupt(None);
    assert_eq!(run_in(&mut agent, "i > 1000"), "true");
}

#[test]
fn the_interrupt_hook_is_asked_as_often_as_set_and_a_budget_stays_exact() {
    // Three calls of 10,000 steps or thirty of 1,000 stop the same loop
    // at the same step; the hook is asked ten times as often at the
    // shorter interval; an interval of 0 is taken as 1.
    let stopped_at = |every: Option<u32>, calls: u32| {
        let mut agent = Agent::new(AgentOptions::default());
        if let Some(every) = every {
            agent.set_interrupt_every(every);
        }
        let asked = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let count = std::rc::Rc::clone(&asked);
        agent.set_interrupt(Some(Box::new(move || {
            count.set(count.get() + 1);
            count.get() >= calls
        })));
        assert_eq!(
            run_in(&mut agent, "var i = 0; for (;;) { i++; }"),
            "terminated"
        );
        agent.set_interrupt(None);
        (run_in(&mut agent, "i"), asked.get())
    };
    let (by_default, asked) = stopped_at(None, 3);
    assert_eq!(asked, 3);
    assert_eq!(stopped_at(Some(10_000), 3).0, by_default);
    assert_eq!(stopped_at(Some(1_000), 30), (by_default.clone(), 30));
    assert_ne!(stopped_at(Some(1_000), 3).0, by_default);
    let (one, asked) = stopped_at(Some(0), 5);
    assert_eq!(asked, 5);
    assert!(one.parse::<u32>().is_ok_and(|i| i < 10), "{one}");
}

/// An agent whose hook counts its calls and stops the run at the first.
fn counting_hook(agent: &mut Agent) -> std::rc::Rc<std::cell::Cell<u32>> {
    let asked = std::rc::Rc::new(std::cell::Cell::new(0u32));
    let count = std::rc::Rc::clone(&asked);
    agent.set_interrupt(Some(Box::new(move || {
        count.set(count.get() + 1);
        true
    })));
    asked
}

#[test]
fn the_interrupt_deadline_stops_a_run_without_asking_the_hook() {
    // Past the deadline a run stops where the hook would be asked, and the
    // hook is not: a budget it counts in calls stays exact. Cleared, runs
    // go on as before.
    let mut agent = Agent::new(AgentOptions::default());
    run_in(&mut agent, "0");
    let asked = counting_hook(&mut agent);
    agent.set_deadline(Some(std::time::Instant::now()));
    assert_eq!(run_in(&mut agent, "for (;;) {}"), "terminated");
    assert_eq!(asked.get(), 0);
    agent.set_deadline(None);
    assert_eq!(run_in(&mut agent, "for (;;) {}"), "terminated");
    assert_eq!(asked.get(), 1);
}

#[test]
fn the_interrupt_deadline_is_checked_after_each_collection() {
    // A collection past the deadline stops the run at the next step, long
    // before the hook's next call: a run's time may go to collections
    // between two of them. Here one comes within 1,000 allocations, the
    // hook's call only after 100,000 steps.
    let mut agent = Agent::new(AgentOptions::default());
    run_in(&mut agent, "0");
    let asked = counting_hook(&mut agent);
    agent.set_interrupt_every(100_000);
    agent.set_stress_every(1_000);
    agent.set_deadline(Some(std::time::Instant::now()));
    assert_eq!(
        run_in(&mut agent, "var n = 0; for (;;) { n++; [n]; }"),
        "terminated"
    );
    assert_eq!(asked.get(), 0);
    agent.set_deadline(None);
    agent.set_interrupt(None);
    let turns: u32 = run_in(&mut agent, "n").parse().expect("a count");
    assert!(turns <= 1_000, "{turns} turns of the loop");
}
