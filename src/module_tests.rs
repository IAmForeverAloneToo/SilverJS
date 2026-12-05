//! J4.7a: modules, linked through the embedder's resolver (here a map of
//! sources by specifier) and evaluated in dependency order; their
//! imports live bindings, their namespaces exotic objects.

use crate::agent::{Agent, AgentOptions, Local, Outcome, Scope};
use crate::embed::{PromiseState, Thrown};

/// Runs the module `main` of `sources` (specifier, source), each other
/// module compiled the first time a request names it: what the global
/// `out` holds after, or how its evaluation ended otherwise.
fn run(sources: &[(&str, &str)], main: &str) -> String {
    let mut agent = Agent::new(AgentOptions::default());
    agent.scope(|scope| {
        let find = |name: &str| sources.iter().find(|(n, _)| *n == name).map(|(_, s)| *s);
        let Some(src) = find(main) else {
            return "no main".into();
        };
        let text = |scope: &mut Scope<'_>, e: Local<'_>| scope.to_text(e).unwrap_or_default();
        let m = match scope.compile_module(src, main) {
            Ok(m) => m,
            Err(Thrown::Value(e)) => return format!("did not compile: {}", text(scope, e)),
            Err(Thrown::Terminated) => return "terminated".into(),
        };
        let mut made: Vec<(String, Local<'_>)> = vec![(main.into(), m)];
        let linked = scope.link_module(m, |scope, _referrer, request| {
            if let Some((_, m)) = made.iter().find(|(n, _)| *n == request.specifier) {
                return Ok(*m);
            }
            let Some(src) = find(&request.specifier) else {
                let e = scope.new_error(crate::embed::ErrorKind::TypeError, "not found")?;
                return Err(Thrown::Value(e));
            };
            let m = scope.compile_module(src, &request.specifier)?;
            made.push((request.specifier.clone(), m));
            Ok(m)
        });
        if let Err(e) = linked {
            return match e {
                Thrown::Value(e) => format!("did not link: {}", text(scope, e)),
                Thrown::Terminated => "terminated".into(),
            };
        }
        let p = match scope.evaluate_module(m) {
            Ok(p) => p,
            Err(Thrown::Value(e)) => return format!("threw {}", text(scope, e)),
            Err(Thrown::Terminated) => return "terminated".into(),
        };
        match scope.promise_state(p) {
            Some((PromiseState::Rejected, e)) => return format!("rejected: {}", text(scope, e)),
            Some((PromiseState::Pending, _)) => return "pending".into(),
            _ => {}
        }
        match scope.run_script("typeof out === 'undefined' ? 'no out' : String(out)") {
            Ok(Outcome::Value(v)) => text(scope, v),
            Ok(Outcome::Threw(e)) => format!("threw {}", text(scope, e)),
            _ => "?".into(),
        }
    })
}

#[test]
fn a_module_imports_what_another_exports() {
    assert_eq!(
        run(
            &[
                (
                    "main",
                    "import d, { a, b as c } from 'lib'; globalThis.out = [d, a, c, typeof f].join();"
                ),
                (
                    "lib",
                    "export default 'D'; export var a = 1; let b = 2; export { b }; function f() {}"
                ),
            ],
            "main"
        ),
        "D,1,2,undefined"
    );
}

#[test]
fn an_import_is_a_live_binding() {
    assert_eq!(
        run(
            &[
                (
                    "main",
                    "import { n, inc } from 'lib'; var a = n; inc(); inc(); globalThis.out = [a, n].join();"
                ),
                ("lib", "export let n = 0; export function inc() { n++; }"),
            ],
            "main"
        ),
        "0,2"
    );
}

#[test]
fn modules_run_in_dependency_order_each_once() {
    assert_eq!(
        run(
            &[
                (
                    "main",
                    "import 'a'; import 'b'; globalThis.log.push('main'); globalThis.out = log.join();"
                ),
                ("a", "import 'c'; globalThis.log.push('a');"),
                ("b", "import 'c'; import 'a'; globalThis.log.push('b');"),
                ("c", "globalThis.log = ['c'];"),
            ],
            "main"
        ),
        "c,a,b,main"
    );
}

#[test]
fn a_cycle_sees_functions_before_it_runs_and_lets_in_their_tdz() {
    assert_eq!(
        run(
            &[
                // b runs first (main, its importer, is in the cycle above
                // it): main's function is there, its `let` not yet.
                (
                    "main",
                    "import { f, early } from 'b'; export function g() { return f(); } \
                     export let x = 1; globalThis.out = [f(), early].join();"
                ),
                (
                    "b",
                    "import { g, x } from 'main'; export function f() { return 'f'; } \
                     var r; try { r = x; } catch (e) { r = e.constructor.name; } export var early = g() + r;"
                ),
            ],
            "main"
        ),
        "f,fReferenceError"
    );
}

#[test]
fn a_namespace_object_is_sorted_live_and_frozen_in_shape() {
    assert_eq!(
        run(
            &[
                (
                    "main",
                    "import * as ns from 'lib'; import { set } from 'lib'; \
                     var d = Object.getOwnPropertyDescriptor(ns, 'z'); set(5); \
                     var w; try { ns.z = 1; w = 'no throw'; } catch (e) { w = e.constructor.name; } \
                     globalThis.out = [Object.keys(ns).join(' '), ns.z, d.writable, d.enumerable, \
                     d.configurable, Object.getPrototypeOf(ns), Object.isExtensible(ns), \
                     ns[Symbol.toStringTag], 'nope' in ns, delete ns.nope, w].join();"
                ),
                (
                    "lib",
                    "export var z = 1; export var a = 2; export function set(v) { z = v; } export default 3;"
                ),
            ],
            "main"
        ),
        "a default set z,5,true,true,false,,false,Module,false,true,TypeError"
    );
}

#[test]
fn star_exports_and_their_ambiguity() {
    assert_eq!(
        run(
            &[
                (
                    "main",
                    "import * as ns from 'all'; import { x } from 'all'; globalThis.out = [Object.keys(ns).join(' '), x].join();"
                ),
                (
                    "all",
                    "export * from 'p'; export * from 'q'; export * as inner from 'p';"
                ),
                ("p", "export var x = 1, y = 2; export default 'pd';"),
                ("q", "export var y = 3, w = 4;"),
            ],
            "main"
        ),
        "inner w x,1"
    );
    assert_eq!(
        run(
            &[
                ("main", "import { y } from 'all';"),
                ("all", "export * from 'p'; export * from 'q';"),
                ("p", "export var y = 2;"),
                ("q", "export var y = 3;"),
            ],
            "main"
        ),
        "did not link: SyntaxError: The requested module 'all' contains conflicting star exports for name 'y'"
    );
}

#[test]
fn an_import_nothing_exports_is_a_syntax_error_at_link() {
    assert_eq!(
        run(
            &[
                ("main", "import { nope } from 'lib';"),
                ("lib", "export var a = 1;")
            ],
            "main"
        ),
        "did not link: SyntaxError: The requested module 'lib' does not provide an export named 'nope'"
    );
}

#[test]
fn an_evaluation_error_is_thrown_again_for_each_importer() {
    assert_eq!(
        run(
            &[
                ("main", "import 'bad';"),
                (
                    "bad",
                    "globalThis.count = (globalThis.count || 0) + 1; throw new RangeError('once');"
                ),
            ],
            "main"
        ),
        "rejected: RangeError: once"
    );
}

#[test]
fn a_modules_this_is_undefined_and_its_code_strict() {
    assert_eq!(
        run(
            &[(
                "main",
                "var t = this; var s; try { undeclared = 1; s = 'sloppy'; } catch (e) { s = e.constructor.name; } globalThis.out = [t, s].join();"
            )],
            "main"
        ),
        ",ReferenceError"
    );
}

#[test]
fn an_import_cannot_be_assigned() {
    assert_eq!(
        run(
            &[
                (
                    "main",
                    "import { a } from 'lib'; var r; try { a = 2; } catch (e) { r = e.message; } globalThis.out = r;"
                ),
                ("lib", "export var a = 1;"),
            ],
            "main"
        ),
        "Assignment to constant variable."
    );
}

#[test]
fn export_default_names_its_anonymous_function_and_class() {
    assert_eq!(
        run(
            &[
                (
                    "main",
                    "import f from 'f'; import C from 'c'; import e from 'e'; globalThis.out = [f.name, C.name, e.name].join();"
                ),
                ("f", "export default function () {}"),
                ("c", "export default class {}"),
                ("e", "export default (function () {});"),
            ],
            "main"
        ),
        "default,default,default"
    );
}

#[test]
fn a_direct_eval_in_a_module_reads_its_imports_live_and_cannot_assign_them() {
    assert_eq!(
        run(
            &[
                (
                    "main",
                    "import { n, inc } from 'lib'; function f() { return eval('n'); } inc(); \
                     var r; try { (function () { eval('n = 5'); })(); } catch (e) { r = e.message; } \
                     globalThis.out = [f(), r].join();"
                ),
                ("lib", "export let n = 0; export function inc() { n++; }"),
            ],
            "main"
        ),
        "1,Assignment to constant variable."
    );
}

/// A module record keeps its unit (J4.7a, the units' sixth referrer):
/// one the embedder still holds after a collection is linked against by a
/// later importer, which reads its exports from that unit.
#[test]
fn a_module_kept_by_the_embedder_keeps_its_code_for_later_importers() {
    let mut agent = Agent::new(AgentOptions::default());
    let text = agent.scope(|scope| {
        let lib = scope
            .compile_module("export var a = 'A'; export let b = 'B';", "lib")
            .map_err(|_| "lib")?;
        scope
            .link_module(lib, |_, _, _| unreachable!())
            .map_err(|_| "link lib")?;
        scope.evaluate_module(lib).map_err(|_| "evaluate lib")?;
        // Nothing but the record refers to lib's unit now.
        scope.collect();
        for i in 0..300 {
            scope
                .run_script(&format!("eval('{i}')"))
                .map_err(|_| "churn")?;
        }
        scope.collect();
        let main = scope
            .compile_module(
                "import { a, b } from 'lib'; globalThis.out = a + b;",
                "main",
            )
            .map_err(|_| "main")?;
        scope
            .link_module(main, |_, _, _| Ok(lib))
            .map_err(|_| "link main")?;
        scope.evaluate_module(main).map_err(|_| "evaluate main")?;
        match scope.run_script("out") {
            Ok(Outcome::Value(v)) => scope.to_text(v).map_err(|_| "text"),
            _ => Err("out"),
        }
    });
    assert_eq!(text, Ok("AB".to_owned()));
}

/// The J4.7 modules probe (Chrome 158.0.8127.108): what a module's code
/// sees of its imports and namespaces, and the errors a link throws.
const PROBE: &[(&str, &str)] = &[
    (
        "./lib.js",
        r#"export var a = 1;
export let n = 0;
export function inc() { n++; }
export default 'D';"#,
    ),
    ("./p.js", r#"export var y = 2;"#),
    ("./q.js", r#"export var y = 3;"#),
    (
        "./star.js",
        r#"export * from './p.js';
export * from './q.js';"#,
    ),
    ("./missing.js", r#"import { nope } from './lib.js';"#),
    ("./ambiguous.js", r#"import { y } from './star.js';"#),
    (
        "./tdz.js",
        r#"import * as self from './tdz.js';
let r;
try { self.later; r = 'no throw'; } catch (e) { r = e.constructor.name + ': ' + e.message; }
globalThis.facts.push('namespace tdz: ' + r);
try { Object.keys(self); r = 'no throw'; } catch (e) { r = e.constructor.name + ': ' + e.message; }
globalThis.facts.push('namespace keys tdz: ' + r);
export let later = 1;"#,
    ),
    (
        "./main.js",
        r#"import * as ns from './lib.js';
import { a, n, inc } from './lib.js';
const f = globalThis.facts;
try { a = 2; f.push('assign import: no throw'); } catch (e) { f.push('assign import: ' + e.constructor.name + ': ' + e.message); }
try { ns.a = 2; f.push('assign ns: no throw'); } catch (e) { f.push('assign ns: ' + e.constructor.name + ': ' + e.message); }
try { delete ns.a; f.push('delete ns: no throw'); } catch (e) { f.push('delete ns: ' + e.constructor.name + ': ' + e.message); }
try { Object.defineProperty(ns, 'a', { value: 9 }); f.push('define ns: no throw'); } catch (e) { f.push('define ns: ' + e.constructor.name + ': ' + e.message); }
f.push('keys: ' + Object.keys(ns).join(' '));
f.push('tag: ' + Object.prototype.toString.call(ns));
f.push('this: ' + typeof this);
inc(); f.push('live: ' + n);"#,
    ),
];

fn probe(main: &str) -> String {
    let mut sources: Vec<(&str, &str)> = PROBE.to_vec();
    // Imports run first, in order: the list is made before the probe's.
    let start = format!("import 'init'; import '{main}'; globalThis.out = facts.join('\\n');");
    sources.push(("init", "globalThis.facts = [];"));
    sources.push(("start", &start));
    run(&sources, "start")
}

#[test]
fn modules_read_as_the_reference_browser_gives_them() {
    assert_eq!(
        probe("./main.js"),
        r#"assign import: TypeError: Assignment to constant variable.
assign ns: TypeError: Cannot assign to property 'a' of [object Module]
delete ns: TypeError: Cannot delete property 'a' of [object Module]
define ns: TypeError: Cannot redefine property: a
keys: a default inc n
tag: [object Module]
this: undefined
live: 1"#
    );
    assert_eq!(
        probe("./tdz.js"),
        r#"namespace tdz: ReferenceError: Failed to read the 'later' property from 'Module': Cannot access 'later' before initialization
namespace keys tdz: ReferenceError: Cannot access 'later' before initialization"#
    );
    assert_eq!(
        probe("./missing.js"),
        concat!(
            "did not link: ",
            r#"SyntaxError: The requested module './lib.js' does not provide an export named 'nope'"#
        )
    );
    assert_eq!(
        probe("./ambiguous.js"),
        concat!(
            "did not link: ",
            r#"SyntaxError: The requested module './star.js' contains conflicting star exports for name 'y'"#
        )
    );
}

#[test]
fn a_module_that_awaits_holds_its_importers_until_it_is_done() {
    assert_eq!(
        run(
            &[
                (
                    "main",
                    "import 'a'; import { check } from 'sib'; globalThis.out = [x, check].join();"
                ),
                ("a", "globalThis.x = 1; await 0; globalThis.x = 2;"),
                ("sib", "export const check = globalThis.x;"),
            ],
            "main"
        ),
        "2,1"
    );
}

/// The model of module evaluation the fuzz target `silverjs_modules`
/// checks the engine against (fuzz/fuzz_targets/module_model.rs).
#[path = "../fuzz/fuzz_targets/module_model.rs"]
#[allow(dead_code, clippy::indexing_slicing)]
mod model;

/// A graph of the model's run by the engine, modules named `./m<i>.js`:
/// its log, and how each evaluation's promise ended.
fn engine(g: &[model::Module]) -> (Vec<String>, Vec<String>) {
    let mut agent = Agent::new(AgentOptions::default());
    agent.scope(|scope| {
        let _ = scope.run_script("globalThis.log = [];");
        let mut mods = Vec::new();
        for i in 0..g.len() {
            match scope.compile_module(&model::source(g, i), &format!("./m{i}.js")) {
                Ok(m) => mods.push(m),
                Err(_) => return (vec!["did not compile".to_owned()], Vec::new()),
            }
        }
        let mut ends = Vec::new();
        for &m in &mods {
            let linked = scope.link_module(m, |_, _, request| {
                let j: usize = request
                    .specifier
                    .trim_start_matches("./m")
                    .trim_end_matches(".js")
                    .parse()
                    .unwrap_or(0);
                Ok(mods[j])
            });
            if linked.is_err() {
                ends.push("did not link".to_owned());
                continue;
            }
            let end = match scope.evaluate_module(m) {
                Ok(p) => match scope.promise_state(p) {
                    Some((PromiseState::Fulfilled, _)) => "fulfilled".to_owned(),
                    Some((PromiseState::Rejected, e)) => {
                        format!("rejected {}", scope.to_text(e).unwrap_or_default())
                    }
                    _ => "pending".to_owned(),
                },
                Err(_) => "threw".to_owned(),
            };
            ends.push(end);
        }
        let log = match scope.run_script("log.join()") {
            Ok(Outcome::Value(v)) => scope.to_text(v).unwrap_or_default(),
            _ => String::new(),
        };
        let log = log
            .split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        (log, ends)
    })
}

/// Module graphs with cycles, awaits and throws (J4.7b, the lead's): the
/// engine runs each as the specification's algorithm, modelled apart,
/// does: the same log, the same ends. Bytes from a fixed generator, as
/// the fuzz target's would be.
#[test]
fn module_graphs_with_awaits_and_cycles_run_as_the_model_does() {
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let count = if cfg!(feature = "gc-stress") {
        60
    } else {
        2_000
    };
    for _ in 0..count {
        let mut bytes = [0u8; 13];
        for b in &mut bytes {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *b = (seed >> 24) as u8;
        }
        let g = model::graph(&bytes);
        assert_eq!(engine(&g), model::run(&g), "graph {g:?}");
    }
}

/// A cycle one of whose modules awaits (J4.7b): the cycle finishes as a
/// whole before its importer runs, and a module outside it that only
/// waits on it runs then, synchronously.
#[test]
fn a_cycle_that_awaits_finishes_before_its_importers() {
    assert_eq!(
        run(
            &[
                (
                    "main",
                    "import 'a'; import 'c'; log.push('main'); globalThis.out = log.join();"
                ),
                ("a", "import 'b'; log.push('a');"),
                (
                    "b",
                    "import 'a'; globalThis.log = ['b0']; await 0; log.push('b1');"
                ),
                ("c", "import 'b'; log.push('c');"),
            ],
            "main"
        ),
        "b0,b1,a,c,main"
    );
}

/// A throw after an await inside a cycle rejects the cycle and every
/// module waiting on it, none of which runs.
#[test]
fn a_throw_in_a_cycle_that_awaits_rejects_every_importer() {
    assert_eq!(
        run(
            &[
                ("main", "import 'a'; globalThis.out = 'main ran';"),
                ("a", "import 'b'; globalThis.out = 'a ran';"),
                (
                    "b",
                    "import 'a'; await 0; throw new SyntaxError('b failed');"
                ),
            ],
            "main"
        ),
        "rejected: SyntaxError: b failed"
    );
}
