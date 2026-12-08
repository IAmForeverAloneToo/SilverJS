//! A compiled unit's bytes, mutated (J5.7b): bytes are a trust boundary,
//! so `Compiled::from_bytes` refuses them, or the unit it accepts runs to
//! a value, a throw or the end of its step budget, never panicking and
//! never reading out of bounds. Input that begins with the format's magic
//! is taken as bytes as it is; any other picks one of the programs below
//! by its first byte, compiled and written as bytes once, and overwrites
//! those bytes by the rest, four at a time: three of an offset, one of a
//! value. So the bytes stay near a real unit's whatever the format.

#![no_main]

use std::cell::Cell;
use std::rc::Rc;
use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;
use silverjs::Compiled;
use silverjs::agent::{Agent, AgentOptions};

/// The interrupt hook's calls a run may take (each 10,000 steps): as few
/// as `silverjs_gc`'s, since a mutated loop allocates as it likes, and
/// these builds verify the heap at every collection.
const BUDGET: u32 = 8;
/// The heap's limit.
const HEAP_LIMIT: usize = 64 << 20;

/// Programs whose units the mutations start from: each kind of function,
/// constant, handler, scope and closure the compiler makes.
const PROGRAMS: &[&str] = &[
    "var a = 1.5, b = 'two', c = 10n; function f(x, y) { return x + y + a; } f(1, 2) + b + c;",
    "let t = (s, ...v) => s.raw.join('|') + v.length; t`a${1}b${2}c`;",
    "try { throw new Error('e'); } catch (e) { e.message } finally { 2 }",
    "function* g() { yield 1; yield* [2, 3]; return 4; } [...g()].join();",
    "class C extends Array { #p = 1; static s = 2; m() { return this.#p + C.s; } } new C().m();",
    "async function h(a = 1, { b } = {}) { await null; return arguments.length + a; } h(); 1;",
    "var o = { get x() { return 1; }, set x(v) {}, [Symbol.iterator]: function* () { yield 1; } }; o.x;",
    "label: for (let i = 0; i < 3; i++) { for (const j of [1, 2]) { if (j > i) continue label; } }",
    "with ({ w: 1 }) { w; } eval('var e = 2'); (function () { 'use strict'; return this; })();",
    "var s = 0; for (var k in { a: 1, b: 2 }) s += k.length; switch (s) { case 2: s++; default: s; }",
    "function m(a, b) { arguments[0] = 9; return a; } m(1, 2); new Function('x', 'return x')(3);",
    "var r = /a(b)?c/g; 'abcac'.replace(r, (m, p) => p || '-'); [1, 2, 3].map((x) => x * 2).at(-1);",
];

fn units() -> &'static [Vec<u8>] {
    static UNITS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    UNITS.get_or_init(|| {
        PROGRAMS
            .iter()
            .map(|p| {
                Compiled::script(p)
                    .expect("the program compiles")
                    .to_bytes()
            })
            .collect()
    })
}

fuzz_target!(|data: &[u8]| {
    let bytes = if data.starts_with(b"SJSU") {
        data.to_vec()
    } else {
        let Some((&pick, rest)) = data.split_first() else {
            return;
        };
        let units = units();
        let mut bytes = units[pick as usize % units.len()].clone();
        for change in rest.chunks_exact(4) {
            let at = u32::from_le_bytes([change[0], change[1], change[2], 0]) as usize;
            let at = at % bytes.len();
            bytes[at] = change[3];
        }
        bytes
    };
    let Ok(compiled) = Compiled::from_bytes(&bytes) else {
        return;
    };
    let mut agent = Agent::new(AgentOptions {
        heap_limit: HEAP_LIMIT,
        ..AgentOptions::default()
    });
    let calls = Rc::new(Cell::new(0u32));
    let hook = Rc::clone(&calls);
    agent.set_interrupt(Some(Box::new(move || {
        hook.set(hook.get() + 1);
        hook.get() > BUDGET
    })));
    agent.scope(|scope| {
        let _ = scope.run_compiled(&compiled, "https://example.com/fuzz.js");
        let _ = scope.run_jobs();
    });
});
