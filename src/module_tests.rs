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

// J4.7c: `import()` through the embedder's hook, `import.meta` filled by
// its hook, JSON and text modules.

/// Runs `main` (a module, or a script when `script`) of `sources`, as a
/// host would: static requests given as each module links, each
/// `import()` queued by the hook and finished after the jobs run (a JSON
/// or text module for `type: 'json'` or `'text'`), `import.meta.url` the
/// module's name. What the global `out` holds after, or how it ended.
fn run_dynamic(sources: &[(&str, &str)], main: &str, script: bool) -> String {
    use crate::embed::{ImportId, ModuleRequest};
    use std::cell::RefCell;
    use std::rc::Rc;
    let mut agent = Agent::new(AgentOptions::default());
    agent.scope(|scope| {
        let text = |scope: &mut Scope<'_>, e: Local<'_>| scope.to_text(e).unwrap_or_default();
        let queue: Rc<RefCell<Vec<(ImportId, ModuleRequest)>>> = Rc::default();
        let q = Rc::clone(&queue);
        scope.set_import_hook(move |_, r| {
            q.borrow_mut().push((r.id, r.request));
            Ok(())
        });
        scope.set_import_meta_hook(|scope, m, meta| {
            let url = scope.module_url(m);
            let url = scope.string(&url).map_err(|_| Thrown::Terminated)?;
            let key = scope.key("url");
            scope.set_property(meta, key, url)
        });
        let mut made: Vec<(String, Local<'_>)> = Vec::new();
        // The module a request names, made the first time (not linked).
        fn fetch<'s>(
            scope: &mut Scope<'s>,
            made: &mut Vec<(String, Local<'s>)>,
            find: &dyn Fn(&str) -> Option<&'static str>,
            request: &ModuleRequest,
        ) -> Result<Local<'s>, Thrown<'s>> {
            if let Some((_, m)) = made.iter().find(|(n, _)| *n == request.specifier) {
                return Ok(*m);
            }
            let Some(src) = find(&request.specifier) else {
                let e = scope.new_error(crate::embed::ErrorKind::TypeError, "not found")?;
                return Err(Thrown::Value(e));
            };
            let kind = request
                .attributes
                .iter()
                .find(|(k, _)| k == "type")
                .map(|(_, v)| v.as_str());
            let m = match kind {
                Some("json") => scope.json_module(src, &request.specifier)?,
                Some("text") => {
                    let s = scope.string(src).map_err(|_| Thrown::Terminated)?;
                    scope.default_export_module(s, &request.specifier)?
                }
                _ => scope.compile_module(src, &request.specifier)?,
            };
            made.push((request.specifier.clone(), m));
            Ok(m)
        }
        // The same, linked: what it reaches fetched as it links.
        fn load<'s>(
            scope: &mut Scope<'s>,
            made: &mut Vec<(String, Local<'s>)>,
            find: &dyn Fn(&str) -> Option<&'static str>,
            request: &ModuleRequest,
        ) -> Result<Local<'s>, Thrown<'s>> {
            let m = fetch(scope, made, find, request)?;
            scope.link_module(m, |scope, _, r| fetch(scope, made, find, r))?;
            Ok(m)
        }
        let leaked: &'static [(&'static str, &'static str)] = Box::leak(
            sources
                .iter()
                .map(|(n, s)| {
                    let n: &'static str = Box::leak(n.to_string().into_boxed_str());
                    let s: &'static str = Box::leak(s.to_string().into_boxed_str());
                    (n, s)
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        );
        let find = move |name: &str| leaked.iter().find(|(n, _)| *n == name).map(|(_, s)| *s);
        let Some(src) = find(main) else {
            return "no main".into();
        };
        if script {
            match scope.run_script(src) {
                Ok(Outcome::Threw(e)) => return format!("threw {}", text(scope, e)),
                Ok(_) => {}
                Err(_) => return "did not compile".into(),
            }
        } else {
            let request = ModuleRequest {
                specifier: main.into(),
                attributes: Vec::new(),
            };
            let m = match load(scope, &mut made, &find, &request) {
                Ok(m) => m,
                Err(Thrown::Value(e)) => return format!("did not load: {}", text(scope, e)),
                Err(Thrown::Terminated) => return "terminated".into(),
            };
            if let Err(e) = scope.evaluate_module(m) {
                return match e {
                    Thrown::Value(e) => format!("threw {}", text(scope, e)),
                    Thrown::Terminated => "terminated".into(),
                };
            }
        }
        loop {
            let pending = std::mem::take(&mut *queue.borrow_mut());
            if pending.is_empty() {
                break;
            }
            // A collection while the imports wait: the engine keeps
            // their promises.
            scope.collect();
            for (id, request) in pending {
                let r = match load(scope, &mut made, &find, &request) {
                    Ok(m) => Ok(m),
                    Err(Thrown::Value(e)) => Err(e),
                    Err(Thrown::Terminated) => return "terminated".into(),
                };
                if scope.finish_import(id, r).is_err() {
                    return "finish failed".into();
                }
            }
            if scope.run_jobs().is_err() {
                return "terminated".into();
            }
        }
        match scope.run_script("typeof out === 'undefined' ? 'no out' : String(out)") {
            Ok(Outcome::Value(v)) => text(scope, v),
            Ok(Outcome::Threw(e)) => format!("threw {}", text(scope, e)),
            _ => "?".into(),
        }
    })
}

#[test]
fn import_gives_the_namespace_a_static_import_gives() {
    let lib = "export var a = 1; export function inc() { a++; }";
    assert_eq!(
        run_dynamic(
            &[
                (
                    "main",
                    "import * as s from 'lib'; import('lib').then(ns => { ns.inc(); globalThis.out = [ns === s, s.a, Object.keys(ns)].join(); });"
                ),
                ("lib", lib),
            ],
            "main",
            false
        ),
        "true,2,a,inc"
    );
    assert_eq!(
        run_dynamic(
            &[
                (
                    "main",
                    "import({ toString() { return 'lib'; } }).then(ns => { out = ns.a; });"
                ),
                ("lib", lib)
            ],
            "main",
            true
        ),
        "1"
    );
}

#[test]
fn an_imported_module_runs_in_a_later_job_and_once() {
    assert_eq!(
        run_dynamic(
            &[
                (
                    "main",
                    "globalThis.log = []; const p = import('lib'); log.push('sync'); const q = import('lib'); const [a, b] = await Promise.all([p, q]); globalThis.out = [log, a === b, p === q].join();"
                ),
                ("lib", "log.push('lib');"),
            ],
            "main",
            false
        ),
        "sync,lib,true,false"
    );
}

#[test]
fn import_options_are_checked_before_the_embedder_is_asked() {
    let cases = [
        (
            "1",
            "TypeError: The second argument to import() must be an object",
        ),
        (
            "null",
            "TypeError: The second argument to import() must be an object",
        ),
        (
            "{ with: 1 }",
            "TypeError: The 'with' option must be an object",
        ),
        (
            "{ with: { type: 1 } }",
            "TypeError: Import attribute value must be a string",
        ),
        (
            "{ with: { foo: 'bar' } }",
            "TypeError: Invalid attribute key \"foo\".",
        ),
        (
            "{ get with() { throw new RangeError('w'); } }",
            "RangeError: w",
        ),
    ];
    for (options, want) in cases {
        let main = format!(
            "globalThis.asked = 0; import('lib', {options}).then(() => {{ out = 'fulfilled'; }}, e => {{ out = String(e); }});"
        );
        assert_eq!(
            run_dynamic(
                &[("main", &main), ("lib", "globalThis.asked = 1;")],
                "main",
                true
            ),
            want,
            "{options}"
        );
    }
    assert_eq!(
        run_dynamic(
            &[(
                "main",
                "import({ toString() { throw new SyntaxError('s'); } }).catch(e => { out = String(e); });"
            )],
            "main",
            true
        ),
        "SyntaxError: s"
    );
    assert_eq!(
        run_dynamic(
            &[
                (
                    "main",
                    "import('lib', { with: undefined }).then(ns => { out = ns.x; });"
                ),
                ("lib", "export var x = 'x';")
            ],
            "main",
            true
        ),
        "x"
    );
}

#[test]
fn a_module_that_throws_rejects_every_import_of_it() {
    assert_eq!(
        run_dynamic(
            &[
                (
                    "main",
                    "globalThis.runs = 0; const e1 = await import('bad').catch(e => e); const e2 = await import('bad').catch(e => e); globalThis.out = [e1 === e2, String(e1), runs].join();"
                ),
                ("bad", "runs++; throw new RangeError('boom');"),
            ],
            "main",
            false
        ),
        "true,RangeError: boom,1"
    );
    assert_eq!(
        run_dynamic(
            &[(
                "main",
                "import('missing').catch(e => { out = String(e); });"
            )],
            "main",
            true
        ),
        "TypeError: not found"
    );
}

#[test]
fn json_and_text_modules_export_their_value_as_default() {
    assert_eq!(
        run_dynamic(
            &[
                (
                    "main",
                    "import d from 'data' with { type: 'json' }; const ns = await import('data', { with: { type: 'json' } }); const t = await import('t', { with: { type: 'text' } }); globalThis.out = [JSON.stringify(d), ns.default === d, Object.keys(ns), typeof t.default, t.default].join(' ');"
                ),
                ("data", "{\"x\": [1, 2], \"__proto__\": null}"),
                ("t", "plain text"),
            ],
            "main",
            false
        ),
        "{\"x\":[1,2],\"__proto__\":null} true default string plain text"
    );
    assert_eq!(
        run_dynamic(
            &[
                (
                    "main",
                    "import('bad', { with: { type: 'json' } }).catch(e => { out = e.name; });"
                ),
                ("bad", "{x: 1}")
            ],
            "main",
            true
        ),
        "SyntaxError"
    );
}

#[test]
fn import_meta_is_one_object_per_module_with_no_prototype() {
    assert_eq!(
        run_dynamic(
            &[
                (
                    "main",
                    "import { meta } from 'lib'; globalThis.out = [Object.getPrototypeOf(import.meta) === null, import.meta === import.meta, import.meta.url, meta.url, meta === import.meta, Reflect.ownKeys(import.meta)].join();"
                ),
                ("lib", "export const meta = import.meta;"),
            ],
            "main",
            false
        ),
        "true,true,main,lib,false,url"
    );
}

#[test]
fn import_without_a_hook_is_rejected() {
    let mut agent = Agent::new(AgentOptions::default());
    let out = agent.scope(|scope| {
        let _ = scope.run_script("import('x').catch(e => { globalThis.out = String(e); });");
        match scope.run_script("out") {
            Ok(Outcome::Value(v)) => scope.to_text(v).unwrap_or_default(),
            _ => String::new(),
        }
    });
    assert_eq!(
        out,
        "TypeError: Cannot import a module: the embedder loads none"
    );
}

#[test]
fn a_hook_may_finish_at_once_and_the_module_still_runs_in_a_later_job() {
    let mut agent = Agent::new(AgentOptions::default());
    let out = agent.scope(|scope| {
        scope.set_import_hook(|scope, r| {
            let m = scope.compile_module("log.push('lib'); export var x = 1;", &r.request.specifier)?;
            scope.link_module(m, |scope, _, _| {
                let e = scope.new_error(crate::embed::ErrorKind::TypeError, "no requests")?;
                Err(Thrown::Value(e))
            })?;
            scope.finish_import(r.id, Ok(m))
        });
        let _ = scope.run_script(
            "globalThis.log = []; import('x').then(ns => { log.push('then ' + ns.x); globalThis.out = log.join(); }); log.push('sync');",
        );
        match scope.run_script("out") {
            Ok(Outcome::Value(v)) => scope.to_text(v).unwrap_or_default(),
            _ => String::new(),
        }
    });
    assert_eq!(out, "sync,lib,then 1");
}

/// A value the embedder's hooks throw is the engine's exception: thrown
/// at `import.meta` by its hook, and the rejection of `import()` by the
/// import hook's.
#[test]
fn what_the_embedders_hooks_throw_is_what_the_script_sees() {
    let mut agent = Agent::new(AgentOptions::default());
    let out = agent.scope(|scope| {
        scope.set_import_hook(|scope, _| {
            let e = scope.new_error(crate::embed::ErrorKind::TypeError, "refused by the host")?;
            Err(Thrown::Value(e))
        });
        scope.set_import_meta_hook(|scope, _, _| {
            let e = scope.new_error(crate::embed::ErrorKind::RangeError, "no meta here")?;
            Err(Thrown::Value(e))
        });
        let src = "var log = [];\n\
                   try { import.meta; log.push('meta read'); }\n\
                   catch (e) { log.push('meta threw ' + e.name + ': ' + e.message); }\n\
                   import('x').then(() => log.push('imported'),\n\
                     e => log.push('import rejected ' + e.name + ': ' + e.message))\n\
                     .then(() => { globalThis.out = log.join(); });";
        let text = |scope: &mut Scope<'_>, e: Local<'_>| scope.to_text(e).unwrap_or_default();
        let m = match scope.compile_module(src, "main") {
            Ok(m) => m,
            Err(Thrown::Value(e)) => return format!("did not compile: {}", text(scope, e)),
            Err(Thrown::Terminated) => return "terminated".into(),
        };
        if scope
            .link_module(m, |scope, _, _| {
                let e = scope.new_error(crate::embed::ErrorKind::TypeError, "no requests")?;
                Err(Thrown::Value(e))
            })
            .is_err()
        {
            return "did not link".into();
        }
        if scope.evaluate_module(m).is_err() || scope.run_jobs().is_err() {
            return "did not run".into();
        }
        match scope.run_script("String(globalThis.out)") {
            Ok(Outcome::Value(v)) => text(scope, v),
            _ => "?".into(),
        }
    });
    assert_eq!(
        out,
        "meta threw RangeError: no meta here,import rejected TypeError: refused by the host"
    );
}
