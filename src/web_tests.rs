//! J5.2b: the web platform's `DOMException`, `atob` and `btoa`, which a
//! browser's agent turns on (`AgentOptions::web_platform`), read as
//! Chrome 158.0.8127.108 gives them (the J5.2b probe; its two facts that
//! need a document or `structuredClone` wait for Silver's bindings).

use crate::agent::{Agent, AgentOptions, Outcome};
use crate::embed::Thrown;

fn web() -> Agent {
    Agent::new(AgentOptions {
        web_platform: Some("Window"),
        ..AgentOptions::default()
    })
}

fn run(agent: &mut Agent, src: &str) -> String {
    agent.scope(|scope| match scope.run_script(src) {
        Ok(Outcome::Value(v)) => scope.to_text(v).unwrap_or_default(),
        Ok(Outcome::Threw(e)) => format!("threw {}", scope.to_text(e).unwrap_or_default()),
        Ok(Outcome::Terminated) => "terminated".into(),
        Err(e) => format!("compile error: {e}"),
    })
}

/// The probe page's script, `window` its global object.
const PROBE: &str = r#"var facts = [];
function fact(name, f) { try { facts.push(name + ': ' + f()); } catch (e) { facts.push(name + ': threw ' + e.constructor.name + ': ' + e.message); } }
function desc(o, k) { var d = Object.getOwnPropertyDescriptor(o, k); if (!d) return 'none'; return ('value' in d ? 'data ' + (typeof d.value === 'function' ? 'fn' : JSON.stringify(d.value)) : 'accessor get=' + (d.get && d.get.name) + ' set=' + (d.set && d.set.name)) + ' ' + (d.writable ? 'w' : '-') + (d.enumerable ? 'e' : '-') + (d.configurable ? 'c' : '-'); }
var window = globalThis;
fact('global desc', function () { return desc(window, 'DOMException'); });
fact('length name', function () { return DOMException.length + ' ' + DOMException.name; });
fact('static keys', function () { return Reflect.ownKeys(DOMException).join(); });
fact('proto keys', function () { return Reflect.ownKeys(DOMException.prototype).map(String).join(); });
fact('proto chain', function () { return [Object.getPrototypeOf(DOMException.prototype) === Error.prototype, Object.getPrototypeOf(DOMException) === Function.prototype].join(); });
fact('codes', function () { return Reflect.ownKeys(DOMException).filter(function (k) { return /^[A-Z_]+$/.test(k); }).map(function (k) { return k + '=' + DOMException[k]; }).join(); });
fact('code desc', function () { return desc(DOMException, 'INDEX_SIZE_ERR') + ' | ' + desc(DOMException.prototype, 'INDEX_SIZE_ERR'); });
fact('accessors', function () { return ['name', 'message', 'code'].map(function (k) { return k + ' ' + desc(DOMException.prototype, k); }).join(' | '); });
fact('toStringTag', function () { return desc(DOMException.prototype, Symbol.toStringTag) + ' ' + Object.prototype.toString.call(new DOMException('m')); });
fact('default', function () { var e = new DOMException(); return [JSON.stringify(e.message), e.name, e.code, String(e), Object.getOwnPropertyNames(e).join()].join(' | '); });
fact('named', function () { var e = new DOMException('bad', 'NotFoundError'); return [e.message, e.name, e.code, String(e), e instanceof Error, Object.getOwnPropertyNames(e).join(), typeof e.stack].join(' | '); });
fact('unknown name', function () { var e = new DOMException('x', 'MadeUpError'); return [e.name, e.code].join(); });
fact('options object', function () { var e = new DOMException('x', { name: 'AbortError', cause: 1 }); return [e.name, e.code, 'cause' in e ? e.cause : 'no cause'].join(); });
fact('call without new', function () { return String(DOMException('x')); });
fact('getter on other', function () { return Object.getOwnPropertyDescriptor(DOMException.prototype, 'name').get.call({}); });
fact('stack head', function () { var e = new DOMException('m', 'SyntaxError'); return e.stack.split('\n')[0]; });
fact('atob desc', function () { return desc(window, 'atob') + ' ' + atob.length + ' ' + desc(window, 'btoa') + ' ' + btoa.length; });
fact('atob', function () { return [atob('aGk='), atob(' aGk= '), atob('aGk'), atob(''), JSON.stringify(atob('/w==')), atob(null)].join('|'); });
fact('atob bad', function () { try { atob('a'); } catch (e) { return [e.constructor.name, e.name, e.code, e.message].join(' | '); } });
fact('atob bad char', function () { try { atob('a*b='); } catch (e) { return e.message; } });
fact('btoa', function () { return [btoa('hi'), btoa(''), btoa('\xff'), btoa(undefined), btoa(12)].join('|'); });
fact('btoa bad', function () { try { btoa(String.fromCharCode(256)); } catch (e) { return [e.constructor.name, e.name, e.code, e.message].join(' | '); } });
fact('atob no arg', function () { try { atob(); } catch (e) { return e.constructor.name + ': ' + e.message; } });
facts.join('\n')"#;

const CODES: &str = "INDEX_SIZE_ERR,DOMSTRING_SIZE_ERR,HIERARCHY_REQUEST_ERR,WRONG_DOCUMENT_ERR,INVALID_CHARACTER_ERR,NO_DATA_ALLOWED_ERR,NO_MODIFICATION_ALLOWED_ERR,NOT_FOUND_ERR,NOT_SUPPORTED_ERR,INUSE_ATTRIBUTE_ERR,INVALID_STATE_ERR,SYNTAX_ERR,INVALID_MODIFICATION_ERR,NAMESPACE_ERR,INVALID_ACCESS_ERR,VALIDATION_ERR,TYPE_MISMATCH_ERR,SECURITY_ERR,NETWORK_ERR,ABORT_ERR,URL_MISMATCH_ERR,QUOTA_EXCEEDED_ERR,TIMEOUT_ERR,INVALID_NODE_TYPE_ERR,DATA_CLONE_ERR";

#[test]
fn dom_exception_atob_and_btoa_read_as_the_reference_browser_gives_them() {
    let codes_numbered: Vec<String> = CODES
        .split(',')
        .enumerate()
        .map(|(i, c)| format!("{c}={}", i + 1))
        .collect();
    let want = [
        "global desc: data fn w-c".to_owned(),
        "length name: 0 DOMException".to_owned(),
        format!("static keys: length,name,prototype,{CODES}"),
        format!("proto keys: code,name,message,{CODES},constructor,Symbol(Symbol.toStringTag)"),
        "proto chain: true,true".to_owned(),
        format!("codes: {}", codes_numbered.join(",")),
        "code desc: data 1 -e- | data 1 -e-".to_owned(),
        "accessors: name accessor get=get name set=undefined -ec | message accessor get=get message set=undefined -ec | code accessor get=get code set=undefined -ec".to_owned(),
        "toStringTag: data \"DOMException\" --c [object DOMException]".to_owned(),
        "default: \"\" | Error | 0 | Error | ".to_owned(),
        "named: bad | NotFoundError | 8 | NotFoundError: bad | true |  | undefined".to_owned(),
        "unknown name: MadeUpError,0".to_owned(),
        "options object: [object Object],0,no cause".to_owned(),
        "call without new: threw TypeError: Failed to construct 'DOMException': Please use the 'new' operator, this DOM object constructor cannot be called as a function.".to_owned(),
        "getter on other: threw TypeError: Illegal invocation".to_owned(),
        "stack head: threw TypeError: Cannot read properties of undefined (reading 'split')".to_owned(),
        "atob desc: data fn wec 1 data fn wec 1".to_owned(),
        "atob: hi|hi|hi||\"\u{ff}\"|\u{9e}\u{e9}e".to_owned(),
        "atob bad: DOMException | InvalidCharacterError | 5 | Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.".to_owned(),
        "atob bad char: Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.".to_owned(),
        "btoa: aGk=||/w==|dW5kZWZpbmVk|MTI=".to_owned(),
        "btoa bad: DOMException | InvalidCharacterError | 5 | Failed to execute 'btoa' on 'Window': The string to be encoded contains characters outside of the Latin1 range.".to_owned(),
        "atob no arg: TypeError: Failed to execute 'atob' on 'Window': 1 argument required, but only 0 present.".to_owned(),
    ];
    let got = run(&mut web(), PROBE);
    let got: Vec<&str> = got.split('\n').collect();
    assert_eq!(got.len(), want.len(), "{got:#?}");
    for (g, w) in got.iter().zip(&want) {
        assert_eq!(g, w);
    }
}

#[test]
fn an_embedders_native_throws_a_dom_exception_with_its_stack() {
    let mut agent = web();
    agent.scope(|scope| {
        let Ok(global) = scope.global_object() else {
            panic!("no global object");
        };
        let f = scope
            .native_function("select", 1, |scope, _, _| {
                let e = scope.new_dom_exception(
                    "SyntaxError",
                    "Failed to execute 'querySelector' on 'Document': '[' is not a valid selector.",
                )?;
                Err(Thrown::Value(e))
            })
            .unwrap_or_else(|_| panic!("native_function"));
        let key = scope.key("select");
        assert!(scope.define_property(global, key, crate::agent::PropertyDescriptor::data(f)));
    });
    assert_eq!(
        run(
            &mut agent,
            "try { select('['); } catch (e) { [e.constructor.name, e.name, e.code, e.message, \
             e instanceof DOMException, e.stack.split('\\n')[0]].join(' | ') }"
        ),
        "DOMException | SyntaxError | 12 | Failed to execute 'querySelector' on 'Document': \
         '[' is not a valid selector. | true | SyntaxError: Failed to execute 'querySelector' \
         on 'Document': '[' is not a valid selector."
    );
}

#[test]
fn an_agent_not_a_browsers_has_ecmascripts_globals_alone() {
    let mut agent = Agent::new(AgentOptions::default());
    assert_eq!(
        run(
            &mut agent,
            "[typeof DOMException, typeof atob, typeof btoa, \
             Object.getOwnPropertyNames(globalThis).includes('DOMException')].join()"
        ),
        "undefined,undefined,undefined,false"
    );
}

/// What `run_classic` gave, as text.
fn classic(agent: &mut Agent, source: &str) -> String {
    agent.scope(
        |scope| match scope.run_classic(source, "https://example.com/page.html") {
            crate::embed::Classic::Value(v) => {
                format!("value {}", scope.to_text(v).unwrap_or_default())
            }
            crate::embed::Classic::Threw(e) => {
                format!("threw {}", scope.to_text(e).unwrap_or_default())
            }
            crate::embed::Classic::Unparsed {
                error,
                line,
                column,
            } => {
                let key = scope.key("stack");
                let stack = scope
                    .get_property(error, key)
                    .and_then(|s| scope.to_text(s))
                    .unwrap_or_default();
                format!(
                    "unparsed {} at {line}:{column}, stack {stack:?}",
                    scope.to_text(error).unwrap_or_default()
                )
            }
            crate::embed::Classic::Terminated => "terminated".into(),
        },
    )
}

#[test]
fn a_script_that_does_not_parse_says_where_as_the_reference_browser_does() {
    // The J5.2c probe's three scripts, Chrome's places in the document
    // made places in each source (the first two scripts start on the line
    // after their tag, the second one 8 columns into its line).
    let mut agent = web();
    assert_eq!(
        classic(&mut agent, "\nvar a = 1;\n  var b = };\n"),
        "unparsed SyntaxError: Unexpected token '}' at 3:11, stack \"SyntaxError: Unexpected token '}'\""
    );
    assert_eq!(
        classic(&mut agent, "var x = 'caf\u{e9}'; var y = ;"),
        "unparsed SyntaxError: Unexpected token ';' at 1:25, stack \"SyntaxError: Unexpected token ';'\""
    );
    assert_eq!(
        classic(
            &mut agent,
            "\n// two lines down, in a template\nvar t = `a\nb` + ;\n"
        ),
        "unparsed SyntaxError: Unexpected token ';' at 4:6, stack \"SyntaxError: Unexpected token ';'\""
    );
}

#[test]
fn a_classic_script_leaves_its_jobs_to_the_caller() {
    let mut agent = web();
    assert_eq!(
        classic(
            &mut agent,
            "globalThis.log = []; Promise.resolve().then(() => log.push('job')); log.push('script'); log.join()"
        ),
        "value script"
    );
    // The job still waits: the log read through the API, no script run.
    let pending = |agent: &mut Agent| {
        agent.scope(|scope| {
            let global = scope.global_object().unwrap_or_else(|_| panic!("global"));
            let key = scope.key("log");
            let log = scope
                .get_property(global, key)
                .unwrap_or_else(|_| panic!("log"));
            let key = scope.key("length");
            let n = scope
                .get_property(log, key)
                .unwrap_or_else(|_| panic!("length"));
            scope.as_number(n)
        })
    };
    assert_eq!(pending(&mut agent), Some(1.0));
    agent.scope(|scope| assert!(scope.run_jobs().is_ok()));
    assert_eq!(pending(&mut agent), Some(2.0));
    assert_eq!(classic(&mut agent, "log.join()"), "value script,job");
    // A throw, and a run from inside a native.
    assert_eq!(
        classic(&mut agent, "null.x"),
        "threw TypeError: Cannot read properties of null (reading 'x')"
    );
    agent.scope(|scope| {
        let Ok(global) = scope.global_object() else {
            panic!("no global object");
        };
        let f = scope
            .native_function("evaluate", 1, |scope, _, args| {
                let src = args
                    .first()
                    .map(|&a| scope.to_text(a))
                    .transpose()?
                    .unwrap_or_default();
                match scope.run_classic(&src, "https://example.com/handler.js") {
                    crate::embed::Classic::Value(v) => Ok(v),
                    crate::embed::Classic::Threw(e)
                    | crate::embed::Classic::Unparsed { error: e, .. } => Err(Thrown::Value(e)),
                    crate::embed::Classic::Terminated => Err(Thrown::Terminated),
                }
            })
            .unwrap_or_else(|_| panic!("native_function"));
        let key = scope.key("evaluate");
        assert!(scope.define_property(global, key, crate::agent::PropertyDescriptor::data(f)));
    });
    assert_eq!(
        classic(
            &mut agent,
            "[evaluate('6 * 7'), (function () { try { evaluate('}'); } catch (e) { return e.name; } })()].join()"
        ),
        "value 42,SyntaxError"
    );
}

#[test]
fn the_rejection_tracker_hears_of_each_unhandled_rejection_and_its_handling() {
    use crate::embed::RejectionOperation;
    use std::cell::RefCell;
    use std::rc::Rc;
    let mut agent = web();
    let heard: Rc<RefCell<Vec<String>>> = Rc::default();
    let h = Rc::clone(&heard);
    agent.scope(|scope| {
        scope.set_rejection_hook(move |scope, p, op| {
            let reason = scope
                .promise_state(p)
                .map(|(_, r)| scope.to_text(r).unwrap_or_default())
                .unwrap_or_default();
            let op = match op {
                RejectionOperation::Reject => "reject",
                RejectionOperation::Handle => "handle",
            };
            h.borrow_mut().push(format!("{op} {reason}"));
        });
    });
    run(
        &mut agent,
        "var p = Promise.reject('a'); p.catch(() => {}); \
         new Promise((_, r) => r('b')); \
         Promise.reject('c').then(null, () => {}); \
         (async () => { throw 'd'; })(); \
         Promise.resolve('e').then(() => {});",
    );
    assert_eq!(
        *heard.borrow(),
        [
            "reject a", "handle a", "reject b", "reject c", "handle c", "reject d"
        ]
    );
}

#[test]
fn the_embedder_makes_settles_and_checks_promises_and_runs_jobs_one_at_a_time() {
    let mut agent = web();
    agent.scope(|scope| {
        let global = scope.global_object().unwrap_or_else(|_| panic!("global"));
        for name in ["q", "r"] {
            let p = scope
                .new_promise()
                .unwrap_or_else(|_| panic!("new_promise"));
            let key = scope.key(name);
            assert!(scope.define_property(global, key, crate::agent::PropertyDescriptor::data(p)));
        }
    });
    run(
        &mut agent,
        "globalThis.log = []; q.then(v => log.push('q ' + v)); r.catch(e => log.push('r ' + e)); \
         globalThis.t = { then(f) { f('via then'); } };",
    );
    agent.scope(|scope| {
        let (q, r, t) = (named(scope, "q"), named(scope, "r"), named(scope, "t"));
        assert!(scope.resolve_promise(q, t).is_ok());
        let no = scope.string("no").unwrap_or_else(|_| panic!("string"));
        assert!(scope.reject_promise(r, no).is_ok());
        // Settled already: left as it is.
        let again = scope.string("again").unwrap_or_else(|_| panic!("string"));
        assert!(scope.reject_promise(r, again).is_ok());
        let reason = scope.promise_state(r).map(|(_, v)| v);
        let reason = reason.map(|v| scope.to_text(v).unwrap_or_default());
        assert_eq!(reason.as_deref(), Some("no"));
        assert!(scope.is_promise(q) && !scope.is_promise(t));
        assert!(scope.has_jobs());
        let mut ran = 0;
        while let Some(done) = scope.run_job() {
            assert!(done.is_ok());
            ran += 1;
        }
        // The thenable's job, then r's reaction, then the one it queued.
        assert_eq!(ran, 3);
        assert!(!scope.has_jobs());
    });
    assert_eq!(run(&mut agent, "log.join()"), "r no,q via then");
    assert_eq!(
        run(
            &mut agent,
            "globalThis.px = new Proxy({}, {}); globalThis.er = new RangeError('x'); \
             globalThis.fake = { name: 'Error', message: 'x' }; 1"
        ),
        "1"
    );
    agent.scope(|scope| {
        let (px, er, fake) = (named(scope, "px"), named(scope, "er"), named(scope, "fake"));
        assert!(scope.is_proxy(px) && !scope.is_proxy(er));
        assert!(scope.is_error(er) && !scope.is_error(fake) && !scope.is_error(px));
    });
}

/// The global object's property `name`.
fn named<'s>(scope: &mut crate::agent::Scope<'s>, name: &str) -> crate::agent::Local<'s> {
    let global = scope.global_object().unwrap_or_else(|_| panic!("global"));
    let key = scope.key(name);
    scope
        .get_property(global, key)
        .unwrap_or_else(|_| panic!("{name}"))
}

/// `source` run as the classic script at `url`, its value as text.
fn classic_at(agent: &mut Agent, source: &str, url: &str) -> String {
    agent.scope(|scope| match scope.run_classic(source, url) {
        crate::embed::Classic::Value(v) => scope.to_text(v).unwrap_or_default(),
        crate::embed::Classic::Threw(e) => {
            format!("threw {}", scope.to_text(e).unwrap_or_default())
        }
        crate::embed::Classic::Unparsed { .. } => "unparsed".into(),
        crate::embed::Classic::Terminated => "terminated".into(),
    })
}

#[test]
fn a_native_reads_the_script_running_at_each_level_of_the_stack() {
    let mut agent = web();
    agent.scope(|scope| {
        // Each level's script from 0 up, `-` for a native's, then the
        // active script (HTML's: the first script's level).
        let levels = scope
            .native_function("levels", 0, |scope, _, _| {
                let stack = scope.stack();
                let mut out: Vec<String> = (0..stack.depth())
                    .map(|l| stack.script_at(l).unwrap_or("-").to_owned())
                    .collect();
                assert_eq!(stack.script_at(stack.depth()), None);
                let active = (0..stack.depth()).find_map(|l| stack.script_at(l));
                out.push(format!("active {}", active.unwrap_or("none")));
                let text = out.join(" ");
                scope
                    .string(&text)
                    .map_err(|_| crate::embed::Thrown::Terminated)
            })
            .unwrap_or_else(|_| panic!("native"));
        let global = scope.global_object().unwrap_or_else(|_| panic!("global"));
        let key = scope.key("levels");
        assert!(scope.define_property(global, key, crate::agent::PropertyDescriptor::data(levels)));
    });
    let (a, b) = ("https://a.test/a.js", "https://b.test/b.js");
    assert_eq!(
        classic_at(&mut agent, "levels()", a),
        format!("- {a} active {a}")
    );
    // A function's code is its script's, whoever calls it.
    classic_at(&mut agent, "function f() { return levels(); }", a);
    assert_eq!(
        classic_at(&mut agent, "f()", b),
        format!("- {a} {b} active {a}")
    );
    // Through a built-in: a level of its own.
    assert_eq!(
        classic_at(&mut agent, "[0].map(levels)[0]", b),
        format!("- - {b} active {b}")
    );
    // A built-in below a script's function: still a level of its own.
    assert_eq!(
        classic_at(
            &mut agent,
            "[0].map(function () { return levels(); })[0]",
            a
        ),
        format!("- {a} - {a} active {a}")
    );
    // An eval's code and a `Function`'s are their maker's.
    assert_eq!(
        classic_at(&mut agent, "eval('levels()')", b),
        format!("- {b} {b} active {b}")
    );
    classic_at(
        &mut agent,
        "globalThis.g = new Function('return levels()')",
        a,
    );
    assert_eq!(
        classic_at(&mut agent, "g()", b),
        format!("- {a} {b} active {a}")
    );
    // A script given no URL.
    assert_eq!(classic_at(&mut agent, "levels()", ""), "-  active ");
}

#[test]
fn the_interrupt_hook_reads_whose_script_runs() {
    use std::cell::RefCell;
    use std::rc::Rc;
    let mut agent = web();
    let seen: Rc<RefCell<Vec<String>>> = Rc::default();
    let s = Rc::clone(&seen);
    agent.set_interrupt_reading_stack(Some(Box::new(move |stack| {
        let mut seen = s.borrow_mut();
        let found: Vec<&str> = (0..stack.depth())
            .filter_map(|l| stack.script_at(l))
            .collect();
        let found = found.join(" ");
        if seen.last() != Some(&found) {
            seen.push(found);
        }
        false
    })));
    let (a, b) = ("https://a.test/a.js", "https://b.test/b.js");
    classic_at(
        &mut agent,
        "function spin() { for (var i = 0; i < 30000; i++); }",
        a,
    );
    classic_at(&mut agent, "spin(); for (var i = 0; i < 30000; i++);", b);
    // A regexp's long match asks too.
    classic_at(&mut agent, "/(a+)+b/.test('a'.repeat(22))", a);
    assert_eq!(
        *seen.borrow(),
        [format!("{a} {b}"), b.to_owned(), a.to_owned()]
    );
    // The plain hook stops a run as before.
    agent.set_interrupt(Some(Box::new(|| true)));
    assert_eq!(classic_at(&mut agent, "for (;;);", a), "terminated");
}

#[test]
fn the_heap_limit_changes_while_the_agent_lives() {
    let mut agent = Agent::new(AgentOptions {
        heap_limit: 64 << 20,
        ..AgentOptions::default()
    });
    agent.set_heap_limit(4 << 20);
    assert_eq!(agent.heap_limit(), 4 << 20);
    let fill = "var a = []; try { for (var i = 0; i < 4096; i++) a.push(new Array(1024).fill(i)); \
                'held ' + a.length } catch (e) { a = null; (e instanceof RangeError) + ' ' + i }";
    let refused = run(&mut agent, fill);
    assert!(refused.starts_with("true "), "{refused}");
    agent.set_heap_limit(64 << 20);
    assert_eq!(run(&mut agent, fill), "held 4096");
    assert!(agent.heap_stats().bytes > 4 << 20);
}

#[test]
fn the_stack_limit_bounds_native_code_starting_nested_runs() {
    // Unbounded, 256 nested runs take more than a test thread's 2 MiB in
    // a debug build: the reason for the limit.
    let big = std::thread::Builder::new().stack_size(256 << 20);
    let joined = big.spawn(|| {
        let mut agent = web();
        // How deep a native's callback and an indirect eval go before the
        // RangeError; a direct eval's code runs in the caller's loop.
        let deep = |agent: &mut Agent| {
            [
                "function f() { n++; return [0].map(f); }",
                "function f() { n++; return (0, eval)('f()'); }",
                "function f() { n++; return eval('f()'); }",
            ]
            .map(|f| {
                let src = format!(
                    "var n = 0; {f} try {{ f(); 'none' }} catch (e) {{ e.constructor.name + ': ' + e.message + ' ' + n }}"
                );
                let out = run(agent, &src);
                let (message, n) = out.rsplit_once(' ').unwrap_or_else(|| panic!("{out}"));
                assert_eq!(message, "RangeError: Maximum call stack size exceeded");
                n.parse::<u32>().unwrap_or_else(|_| panic!("{out}"))
            })
        };
        let unbounded = deep(&mut agent);
        assert_eq!(unbounded[..2], [257, 257]);
        agent.set_stack_limit(Some(96 << 10));
        let bounded = deep(&mut agent);
        for (b, u) in bounded[..2].iter().zip(&unbounded) {
            assert!(*b >= 1 && b < u, "{bounded:?} {unbounded:?}");
        }
        assert_eq!(bounded[2], unbounded[2]);
        agent.set_stack_limit(None);
        assert_eq!(deep(&mut agent), unbounded);
    });
    assert!(joined.map(|t| t.join().is_ok()).unwrap_or(false));
}

/// J5.2h: where an uncaught exception was thrown, as Chrome
/// 158.0.8127.108 places it in the window's `error` event (the j54e
/// probe, each script its own file): a property of null at the property,
/// an error made and thrown at its `throw`, one thrown in a built-in's
/// callback at that `throw`, a rethrow at the rethrow, and code a string
/// compiled at its own line and column.
#[test]
fn an_uncaught_exception_is_placed_where_it_was_thrown() {
    let mut agent = web();
    for (file, source, line, column) in [
        ("one.js", "null.x", 1, 6),
        ("two.js", "\nthrow new RangeError('r')", 2, 1),
        (
            "three.js",
            "[1].map(function () { throw new TypeError('m'); });",
            1,
            23,
        ),
        (
            "four.js",
            "try { throw new Error('a'); } catch (e) {\n  throw e;\n}",
            2,
            3,
        ),
        ("five.js", "eval('1 +\\n  null.y');\n", 2, 8),
    ] {
        let url = format!("http://127.0.0.1:PORT/{file}");
        let placed = agent.scope(|scope| match scope.run_classic(source, &url) {
            crate::embed::Classic::Threw(e) => scope.thrown_at(e),
            _ => panic!("{file} threw"),
        });
        assert_eq!(placed, Some((url.clone(), line, column)), "{file}");
    }
    // A value not the last thrown has no place.
    agent.scope(|scope| {
        let other = scope.number(1.0);
        assert_eq!(scope.thrown_at(other), None);
    });
}

/// J5.2i: an embedder's bindings run so that their functions' text is
/// native code's, by each one's own name, as the reference browser shows
/// a platform function's; a page's own functions keep their source.
#[test]
fn a_bindings_functions_read_as_native_code() {
    let mut agent = web();
    agent.scope(|scope| {
        let ran = scope.run_classic_native(
            "globalThis.made = (function () { \
               function TextEncoder() {} \
               class Node { get nodeName() { return 'x'; } } \
               return { TextEncoder, Node, arrow: () => 1, \
                 getter: Object.getOwnPropertyDescriptor(Node.prototype, 'nodeName').get }; \
             })(); 1",
            "bootstrap",
        );
        assert!(matches!(ran, crate::embed::Classic::Value(_)));
    });
    assert_eq!(
        classic(
            &mut agent,
            "function own(a) { return a; } \
             [String(made.TextEncoder), String(made.Node), String(made.arrow), \
              Function.prototype.toString.call(made.getter), String(own)].join('|')"
        ),
        "value function TextEncoder() { [native code] }|function Node() { [native code] }|\
         function arrow() { [native code] }|function get nodeName() { [native code] }|\
         function own(a) { return a; }"
    );
}
