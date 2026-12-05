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
