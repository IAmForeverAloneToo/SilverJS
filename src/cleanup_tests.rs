//! J4.8, the cleanup after modules: the Test262 failures Chrome 158
//! passes (each run in Chrome with its harness, the J4.8 Test262 page),
//! and `Function.prototype.caller` and `arguments` as the reference
//! browser gives them (the J4.8 caller probe, Chrome 158.0.8127.108).

use crate::agent::{Agent, AgentOptions, Outcome};

fn run(src: &str) -> String {
    let mut agent = Agent::new(AgentOptions::default());
    agent.scope(|scope| match scope.run_script_named(src, "c.js") {
        Ok(Outcome::Value(v)) => scope.to_text(v).unwrap_or_default(),
        Ok(Outcome::Threw(e)) => format!("throw {}", scope.to_text(e).unwrap_or_default()),
        Ok(Outcome::Terminated) => "terminated".into(),
        Err(e) => format!("compile error: {e}"),
    })
}

/// Runs `body`, whose jobs push to `log`, then reads `log`.
fn logged(body: &str) -> String {
    let mut agent = Agent::new(AgentOptions::default());
    agent.scope(|scope| {
        let _ = scope.run_script(&format!("var log = [];\n{body}"));
        match scope.run_script("log.join()") {
            Ok(Outcome::Value(v)) => scope.to_text(v).unwrap_or_default(),
            _ => String::new(),
        }
    })
}

/// The J4.8 caller probe's page script, run as it ran in Chrome.
const CALLER_PROBE: &str = r#"var facts = [];
function fact(name, f) { try { facts.push(name + ': ' + f()); } catch (e) { facts.push(name + ': threw ' + e.constructor.name + ': ' + e.message); } }
function show(v) { return v === null ? 'null' : typeof v === 'function' ? 'fn ' + v.name : typeof v === 'object' ? Object.prototype.toString.call(v) + ' len ' + v.length + ' [' + Array.prototype.join.call(v) + ']' : String(v); }
function target() { return show(target.caller); }
function sloppyCaller() { return target(); }
function strictCaller() { 'use strict'; return target(); }
var arrowCaller = () => target();
function* genCaller() { yield target(); }
async function asyncCaller() { return target(); }
class K { m() { return target(); } }
var obj = { meth() { return target(); } };
function viaCall() { return target.call(null); }
function viaMap() { return [1].map(target)[0]; }
function viaApply() { return Function.prototype.apply.call(target, null, []); }
function recur(n) { return n ? recur(n - 1) : show(recur.caller); }
function argsTarget(a, b) { return show(argsTarget.arguments); }
function argsCaller() { return argsTarget(1, 2); }
fact('top level', function () { return show(target.caller); });
fact('sloppy caller', sloppyCaller);
fact('strict caller', strictCaller);
fact('arrow caller', arrowCaller);
fact('generator caller', function () { return genCaller().next().value; });
fact('async caller', function () { var r; asyncCaller().then(function (v) { r = v; }); return 'sync part'; });
fact('method caller', function () { return new K().m(); });
fact('object method caller', function () { return obj.meth(); });
fact('via call', viaCall);
fact('via map', viaMap);
fact('via apply', viaApply);
fact('recursion', function () { return recur(2); });
fact('from eval', function () { return eval('target()'); });
fact('from indirect eval', function () { return (0, eval)('target()'); });
fact('from Function', function () { return Function('return target()')(); });
fact('arguments while running', argsCaller);
fact('arguments not running', function () { return show(argsTarget.arguments); });
fact('caller set', function () { target.caller = 5; return show(target.caller) + ' ' + Object.getOwnPropertyNames(target).join(); });
facts.join('\n')"#;

#[test]
fn caller_and_arguments_read_as_the_reference_browser_gives_them() {
    assert_eq!(
        run(CALLER_PROBE),
        "top level: null\n\
         sloppy caller: fn sloppyCaller\n\
         strict caller: null\n\
         arrow caller: fn arrowCaller\n\
         generator caller: fn genCaller\n\
         async caller: sync part\n\
         method caller: null\n\
         object method caller: fn meth\n\
         via call: fn viaCall\n\
         via map: null\n\
         via apply: fn viaApply\n\
         recursion: fn recur\n\
         from eval: fn \n\
         from indirect eval: fn \n\
         from Function: fn anonymous\n\
         arguments while running: [object Arguments] len 2 [1,2]\n\
         arguments not running: null\n\
         caller set: null length,name,prototype"
    );
}

#[test]
fn a_functions_var_arguments_is_its_arguments_object() {
    assert_eq!(
        run(
            "function f(){ return typeof arguments; var arguments = 1; } \
             function g(a){ var arguments; return arguments.length + ':' + arguments[0]; } \
             function h(){ var arguments = 5; return arguments; } \
             function m(){ function arguments(){} return typeof arguments; } \
             function n(x){ arguments[0] = 9; var arguments; return x; } \
             [f(1, 2), g(7), h(), m(), n(1)].join()"
        ),
        "object,1:7,5,function,9"
    );
}

#[test]
fn a_try_statements_value_is_never_empty() {
    assert_eq!(
        run(
            "[eval('99; do { -99; try { 39 } catch (e) { -1 } finally { break; -2 }; } while (false);'), \
              eval('99; do { -99; try { 39 } catch (e) { -1 } finally { 42; break; -2 }; } while (false);'), \
              eval('99; try {} finally {}'), eval('99; try { 1 } finally { 2 }'), \
              eval('99; try { throw 1 } catch (e) {}')].map(String).join()"
        ),
        "undefined,42,undefined,1,undefined"
    );
}

#[test]
fn a_catch_blocks_names_are_not_seen_by_its_parameters_initializers() {
    assert_eq!(
        run("var probeParam, probeBlock; let x = 'outside'; \
             try { throw []; } catch ([_ = probeParam = function () { return x; }]) { \
               probeBlock = function () { return x; }; let x = 'inside'; } \
             [probeParam(), probeBlock()].join()"),
        "outside,inside"
    );
}

#[test]
fn a_parenthesized_optional_call_keeps_its_receiver() {
    assert_eq!(
        run(
            "const a = { b() { return this._b; }, _b: { c: 42 } }; var n = null; \
             var r = [(a?.b)().c, (a?.b)?.().c, String((n?.b)?.())]; \
             try { (n?.b)(); } catch (e) { r.push(e.constructor.name); } r.join()"
        ),
        "42,42,undefined,TypeError"
    );
}

#[test]
fn a_call_as_a_for_in_or_of_target_runs_then_throws() {
    assert_eq!(
        run(
            "var calls = 0; function f() { calls++; return {}; } var r = []; \
             try { for (f() in [1]) {} } catch (e) { r.push(e.constructor.name); } \
             try { for (f() of [1]) {} } catch (e) { r.push(e.constructor.name); } \
             r.push(calls); r.join()"
        ),
        "ReferenceError,ReferenceError,2"
    );
}

#[test]
fn an_async_yield_star_gets_the_sync_iterator_once_and_awaits_a_return() {
    assert_eq!(
        logged(
            "var obj = { get [Symbol.iterator]() { log.push('get'); return function () { log.push('call'); \
               return { next() { return { value: 1, done: false }; } }; }; }, \
               get [Symbol.asyncIterator]() { log.push('async'); return null; } }; \
             async function* g() { yield* obj; } g().next().then(() => log.push('next'));"
        ),
        "async,get,call,next"
    );
    // A return sent into it is awaited before the inner iterator's
    // `return` is looked up (Test262's yield-star-return-then-getter-ticks).
    assert_eq!(
        logged(
            "var it = { [Symbol.asyncIterator]() { return this; }, next() { return { done: false }; }, \
               get return() { log.push('get return'); } }; \
             async function* f() { yield* it; } \
             Promise.resolve().then(() => log.push('tick 1')).then(() => log.push('tick 2')).then(() => log.push('tick 3')); \
             var g = f(); g.next(); g.return({ get then() { log.push('get then'); } });"
        ),
        "tick 1,get then,tick 2,get return,get then,tick 3"
    );
}

#[test]
fn a_derived_constructors_return_check_is_past_its_own_catch() {
    assert_eq!(
        run(
            "class C extends class {} { constructor() { super(); try { return 0; } catch (e) { return; } } } \
             class D extends class {} { constructor() { try { return 0; } catch (e) { super(); } } } \
             var r = []; for (const K of [C, D]) { try { new K(); r.push('none'); } catch (e) { r.push(e.constructor.name); } } \
             r.join()"
        ),
        "TypeError,TypeError"
    );
}

#[test]
fn a_class_field_is_defined_through_a_proxy_receiver() {
    assert_eq!(
        run(
            "var log = []; function B() { return new Proxy(this, { defineProperty(t, k, d) { \
               log.push(k + '=' + d.value + ' ' + d.writable + d.enumerable + d.configurable); \
               return Reflect.defineProperty(t, k, d); } }); } \
             class T extends B { f = 3; g = 'x'; } var t = new T(); log.push(t.f, t.g); log.join()"
        ),
        "f=3 truetruetrue,g=x truetruetrue,3,x"
    );
}

#[test]
fn built_ins_follow_the_spec_where_chrome_does() {
    assert_eq!(
        run(
            "var r = []; function t(f) { try { r.push(String(f())); } catch (e) { r.push(e.constructor.name + ': ' + e.message); } } \
             t(() => JSON.stringify(Object(1n))); \
             t(() => { var h = Proxy.revocable(function () {}, { get() { h.revoke(); } }); return new h.proxy(); }); \
             t(() => { var b = new ArrayBuffer(24, { maxByteLength: 24 }); var s = new BigInt64Array(b); \
               return s.with({ valueOf() { b.resize(8); return 0; } }, 9n); }); \
             t(() => { var b = new ArrayBuffer(24, { maxByteLength: 24 }); var s = new Float64Array(b); \
               return s.with({ valueOf() { b.resize(8); return 0; } }, 9); }); \
             t(() => { var a = [1, 2]; Object.defineProperty(a, 'length', { writable: false }); \
               Object.defineProperty(a, 'length', { value: 2, writable: true }); }); \
             t(() => 'o\\u0308'.localeCompare('\\u00f6')); \
             r.join('\\n')"
        ),
        "TypeError: Do not know how to serialize a BigInt\n\
         TypeError: Cannot perform 'GetFunctionRealm' on a proxy that has been revoked\n\
         TypeError: Cannot convert undefined to a BigInt\n\
         9,NaN,NaN\n\
         TypeError: Cannot redefine property: length\n\
         0"
    );
}
