//! The core built-ins (J2.5): their own keys in the reference browser's
//! order (docs/chrome-surface.md), their behaviour where Test262 alone
//! would not catch a slip, and the embedder's natives.

use crate::agent::{Agent, AgentOptions, Outcome, Scope};
use crate::embed::{ErrorKind, Thrown};

/// What a script came to, as text: its value's ToString, or
/// `throw Name: message`.
fn text_in(agent: &mut Agent, src: &str) -> String {
    agent.scope(|scope| match scope.run_script(src) {
        Ok(Outcome::Value(v)) => scope
            .to_text(v)
            .unwrap_or_else(|_| "(ToString threw)".into()),
        Ok(Outcome::Threw(e)) => thrown(scope, e),
        Ok(Outcome::Terminated) => "terminated".into(),
        Err(e) => format!("compile error: {e}"),
    })
}

fn thrown<'s>(scope: &mut Scope<'s>, e: crate::agent::Local<'s>) -> String {
    let key = scope.key("name");
    let name = scope
        .get_property(e, key)
        .ok()
        .and_then(|n| scope.to_text(n).ok())
        .unwrap_or_default();
    let key = scope.key("message");
    let message = scope
        .get_property(e, key)
        .ok()
        .and_then(|m| scope.to_text(m).ok())
        .unwrap_or_default();
    format!("throw {name}: {message}")
}

fn text(src: &str) -> String {
    let mut agent = Agent::new(AgentOptions::default());
    text_in(&mut agent, src)
}

/// Chrome 157's own keys of `expr` (the web-engine session's probe),
/// less `missing`, the names a later step brings: SilverJS's must be
/// those, in that order.
fn keys_as_chrome(expr: &str, chrome: &[&str], missing: &[&str]) {
    let want: Vec<&str> = chrome
        .iter()
        .copied()
        .filter(|k| !missing.contains(k))
        .collect();
    let got = text(&format!(
        "Reflect.ownKeys({expr}).map(function (k) {{ return String(k); }}).join()"
    ));
    assert_eq!(got, want.join(","), "own keys of {expr}");
}

#[test]
fn own_keys_are_in_the_reference_browsers_order() {
    keys_as_chrome(
        "Object",
        &[
            "length",
            "name",
            "prototype",
            "assign",
            "getOwnPropertyDescriptor",
            "getOwnPropertyDescriptors",
            "getOwnPropertyNames",
            "getOwnPropertySymbols",
            "hasOwn",
            "is",
            "preventExtensions",
            "seal",
            "create",
            "defineProperties",
            "defineProperty",
            "freeze",
            "getPrototypeOf",
            "setPrototypeOf",
            "isExtensible",
            "isFrozen",
            "isSealed",
            "keys",
            "entries",
            "fromEntries",
            "values",
            "groupBy",
        ],
        &[],
    );
    keys_as_chrome(
        "Object.prototype",
        &[
            "constructor",
            "__defineGetter__",
            "__defineSetter__",
            "hasOwnProperty",
            "__lookupGetter__",
            "__lookupSetter__",
            "isPrototypeOf",
            "propertyIsEnumerable",
            "toString",
            "valueOf",
            "__proto__",
            "toLocaleString",
        ],
        &[],
    );
    keys_as_chrome("Function", &["length", "name", "prototype"], &[]);
    keys_as_chrome(
        "Function.prototype",
        &[
            "length",
            "name",
            "constructor",
            "apply",
            "bind",
            "call",
            "toString",
            "arguments",
            "caller",
            "Symbol(Symbol.hasInstance)",
        ],
        &[],
    );
    keys_as_chrome(
        "Error",
        &[
            "length",
            "name",
            "prototype",
            "captureStackTrace",
            "isError",
            "stackTraceLimit",
        ],
        &[],
    );
    keys_as_chrome(
        "Error.prototype",
        &["constructor", "name", "message", "toString"],
        &[],
    );
    keys_as_chrome("TypeError", &["length", "name", "prototype"], &[]);
    keys_as_chrome(
        "TypeError.prototype",
        &["constructor", "name", "message"],
        &[],
    );
    keys_as_chrome(
        "Array",
        &[
            "length",
            "name",
            "prototype",
            "isArray",
            "from",
            "fromAsync",
            "of",
            "Symbol(Symbol.species)",
        ],
        &[],
    );
    keys_as_chrome(
        "Array.prototype",
        &[
            "length",
            "constructor",
            "at",
            "concat",
            "copyWithin",
            "fill",
            "find",
            "findIndex",
            "findLast",
            "findLastIndex",
            "lastIndexOf",
            "pop",
            "push",
            "reverse",
            "shift",
            "unshift",
            "slice",
            "sort",
            "splice",
            "includes",
            "indexOf",
            "join",
            "keys",
            "entries",
            "values",
            "forEach",
            "filter",
            "flat",
            "flatMap",
            "map",
            "every",
            "some",
            "reduce",
            "reduceRight",
            "toReversed",
            "toSorted",
            "toSpliced",
            "with",
            "toLocaleString",
            "toString",
            "Symbol(Symbol.iterator)",
            "Symbol(Symbol.unscopables)",
        ],
        &[],
    );
    keys_as_chrome(
        "String",
        &[
            "length",
            "name",
            "prototype",
            "fromCharCode",
            "fromCodePoint",
            "raw",
        ],
        &[],
    );
    keys_as_chrome(
        "String.prototype",
        &[
            "length",
            "constructor",
            "anchor",
            "at",
            "big",
            "blink",
            "bold",
            "charAt",
            "charCodeAt",
            "codePointAt",
            "concat",
            "endsWith",
            "fontcolor",
            "fontsize",
            "fixed",
            "includes",
            "indexOf",
            "isWellFormed",
            "italics",
            "lastIndexOf",
            "link",
            "localeCompare",
            "match",
            "matchAll",
            "normalize",
            "padEnd",
            "padStart",
            "repeat",
            "replace",
            "replaceAll",
            "search",
            "slice",
            "small",
            "split",
            "strike",
            "sub",
            "substr",
            "substring",
            "sup",
            "startsWith",
            "toString",
            "toWellFormed",
            "trim",
            "trimStart",
            "trimLeft",
            "trimEnd",
            "trimRight",
            "toLocaleLowerCase",
            "toLocaleUpperCase",
            "toLowerCase",
            "toUpperCase",
            "valueOf",
            "Symbol(Symbol.iterator)",
        ],
        &[],
    );
    keys_as_chrome(
        "Number",
        &[
            "length",
            "name",
            "prototype",
            "isFinite",
            "isInteger",
            "isNaN",
            "isSafeInteger",
            "parseFloat",
            "parseInt",
            "MAX_VALUE",
            "MIN_VALUE",
            "NaN",
            "NEGATIVE_INFINITY",
            "POSITIVE_INFINITY",
            "MAX_SAFE_INTEGER",
            "MIN_SAFE_INTEGER",
            "EPSILON",
        ],
        &[],
    );
    keys_as_chrome(
        "Number.prototype",
        &[
            "constructor",
            "toExponential",
            "toFixed",
            "toPrecision",
            "toString",
            "valueOf",
            "toLocaleString",
        ],
        &[],
    );
    keys_as_chrome("Boolean", &["length", "name", "prototype"], &[]);
    keys_as_chrome(
        "Boolean.prototype",
        &["constructor", "toString", "valueOf"],
        &[],
    );
    keys_as_chrome(
        "Symbol",
        &[
            "length",
            "name",
            "prototype",
            "for",
            "keyFor",
            "asyncIterator",
            "hasInstance",
            "isConcatSpreadable",
            "iterator",
            "match",
            "matchAll",
            "replace",
            "search",
            "species",
            "split",
            "toPrimitive",
            "toStringTag",
            "unscopables",
            "dispose",
            "asyncDispose",
        ],
        &[],
    );
    keys_as_chrome(
        "Symbol.prototype",
        &[
            "constructor",
            "toString",
            "valueOf",
            "description",
            "Symbol(Symbol.toStringTag)",
            "Symbol(Symbol.toPrimitive)",
        ],
        &[],
    );
    keys_as_chrome(
        "Math",
        &[
            "abs",
            "acos",
            "acosh",
            "asin",
            "asinh",
            "atan",
            "atanh",
            "atan2",
            "ceil",
            "cbrt",
            "expm1",
            "clz32",
            "cos",
            "cosh",
            "exp",
            "floor",
            "f16round",
            "fround",
            "hypot",
            "imul",
            "log",
            "log1p",
            "log2",
            "log10",
            "max",
            "min",
            "pow",
            "random",
            "round",
            "sign",
            "sin",
            "sinh",
            "sqrt",
            "sumPrecise",
            "tan",
            "tanh",
            "trunc",
            "E",
            "LN10",
            "LN2",
            "LOG10E",
            "LOG2E",
            "PI",
            "SQRT1_2",
            "SQRT2",
            "Symbol(Symbol.toStringTag)",
        ],
        &[],
    );
    keys_as_chrome(
        "Reflect",
        &[
            "defineProperty",
            "deleteProperty",
            "apply",
            "construct",
            "get",
            "getOwnPropertyDescriptor",
            "getPrototypeOf",
            "has",
            "isExtensible",
            "ownKeys",
            "preventExtensions",
            "set",
            "setPrototypeOf",
            "Symbol(Symbol.toStringTag)",
        ],
        &[],
    );
    keys_as_chrome(
        "Array.prototype[Symbol.unscopables]",
        &[
            "at",
            "copyWithin",
            "entries",
            "fill",
            "find",
            "findIndex",
            "findLast",
            "findLastIndex",
            "flat",
            "flatMap",
            "includes",
            "keys",
            "toReversed",
            "toSorted",
            "toSpliced",
            "values",
        ],
        &[],
    );
    keys_as_chrome("(function f() {})", &["length", "name", "prototype"], &[]);
    keys_as_chrome("(() => {})", &["length", "name"], &[]);
    keys_as_chrome("[]", &["length"], &[]);
    keys_as_chrome("new String('ab')", &["0", "1", "length"], &[]);
    keys_as_chrome("(function f() {}).bind(null)", &["length", "name"], &[]);
    keys_as_chrome(
        "(function () { return arguments; })(1)",
        &["0", "length", "callee", "Symbol(Symbol.iterator)"],
        &[],
    );
}

#[test]
fn the_global_objects_built_ins_are_in_the_reference_browsers_order() {
    // Chrome 157's global object, its ECMAScript names (its web APIs
    // follow), less those later steps bring.
    let chrome = [
        "Object",
        "Function",
        "Array",
        "Number",
        "parseFloat",
        "parseInt",
        "Infinity",
        "NaN",
        "undefined",
        "Boolean",
        "String",
        "Symbol",
        "Date",
        "Promise",
        "RegExp",
        "Error",
        "AggregateError",
        "EvalError",
        "RangeError",
        "ReferenceError",
        "SyntaxError",
        "TypeError",
        "URIError",
        "SuppressedError",
        "globalThis",
        "JSON",
        "Math",
        "Intl",
        "ArrayBuffer",
        "Atomics",
        "Uint8Array",
        "Int8Array",
        "Uint16Array",
        "Int16Array",
        "Uint32Array",
        "Int32Array",
        "BigUint64Array",
        "BigInt64Array",
        "Uint8ClampedArray",
        "Float32Array",
        "Float64Array",
        "Float16Array",
        "DataView",
        "Map",
        "BigInt",
        "Set",
        "Iterator",
        "WeakMap",
        "WeakSet",
        "Proxy",
        "Reflect",
        "FinalizationRegistry",
        "WeakRef",
        "DisposableStack",
        "AsyncDisposableStack",
        "decodeURI",
        "decodeURIComponent",
        "encodeURI",
        "encodeURIComponent",
        "escape",
        "unescape",
        "eval",
        "isFinite",
        "isNaN",
    ];
    let got = text("Reflect.ownKeys(globalThis).join()");
    let got: Vec<&str> = got.split(',').collect();
    let ours: Vec<&str> = chrome.iter().copied().filter(|k| got.contains(k)).collect();
    assert_eq!(got, ours, "the global object's keys, in Chrome's order");
    for k in [
        "Object",
        "Function",
        "Array",
        "Error",
        "Math",
        "Reflect",
        "globalThis",
        "eval",
    ] {
        assert!(got.contains(&k), "the global object has {k}");
    }
}

#[test]
fn natives_and_bound_functions_print_as_the_reference_browser_shows_them() {
    assert_eq!(
        text("Object.prototype.hasOwnProperty.toString()"),
        "function hasOwnProperty() { [native code] }"
    );
    assert_eq!(
        text("Object.getOwnPropertyDescriptor(Object.prototype, '__proto__').get.toString()"),
        "function get __proto__() { [native code] }"
    );
    assert_eq!(
        text("Object.getOwnPropertyDescriptor(Symbol.prototype, 'description').get.name"),
        "get description"
    );
    assert_eq!(
        text("(function f(a) { return a; }).bind(null).toString()"),
        "function () { [native code] }"
    );
    assert_eq!(
        text("Function.prototype[Symbol.hasInstance].toString()"),
        "function [Symbol.hasInstance]() { [native code] }"
    );
    assert_eq!(
        text("(function f(a) { return a; }).toString()"),
        "function f(a) { return a; }"
    );
    // `new Function`'s source text, as the reference browser writes it.
    assert_eq!(
        text("new Function('a', 'b', 'return a + b').toString()"),
        "function anonymous(a,b\n) {\nreturn a + b\n}"
    );
}

#[test]
fn bound_functions_call_and_construct_their_target() {
    assert_eq!(
        text(
            "function f(a, b, c) { return [this.x, a, b, c].join(); } var g = f.bind({ x: 1 }, 2); g(3, 4)"
        ),
        "1,2,3,4"
    );
    assert_eq!(
        text("function f(a, b) {} var g = f.bind(null, 1); [g.name, g.length].join()"),
        "bound f,1"
    );
    assert_eq!(
        text(
            "function P(a, b) { this.s = a + b; } var B = P.bind(null, 1); var o = new B(2); [o.s, o instanceof P, o instanceof B].join()"
        ),
        "3,true,true"
    );
    assert_eq!(text("var b = Math.max.bind(null, 5); b(1, 9)"), "9");
    assert_eq!(
        text("new (Math.max.bind(null))()"),
        "throw TypeError: (Math.max.bind(null)) is not a constructor"
    );
}

#[test]
fn the_function_constructor_refuses_text_that_leaves_its_part() {
    // Parameters that close the function would run code at once.
    assert_eq!(
        text(
            "var leaked = 0; try { Function('a = 1) {}; leaked = 1; (function (b', ''); } catch (e) {} leaked"
        ),
        "0"
    );
    assert_eq!(
        text("try { Function('a, a', '\"use strict\";'); 'made' } catch (e) { e.name }"),
        "SyntaxError"
    );
    assert_eq!(
        text(
            "try { Function('a) { return 1 }, function (b', 'return 2'); 'made' } catch (e) { e.name }"
        ),
        "SyntaxError"
    );
    assert_eq!(
        text("try { Function('/*', '*/){'); 'made' } catch (e) { e.name }"),
        "SyntaxError"
    );
    assert_eq!(
        text("try { Function('}), (function () {'); 'made' } catch (e) { e.name }"),
        "SyntaxError"
    );
    assert_eq!(text("Function('a', 'b', 'return a * b')(6, 7)"), "42");
}

#[test]
fn arguments_objects_map_to_sloppy_parameters_only() {
    assert_eq!(
        text("function f(a) { arguments[0] = 9; return a; } f(1)"),
        "9"
    );
    assert_eq!(
        text("function f(a) { a = 9; return arguments[0]; } f(1)"),
        "9"
    );
    assert_eq!(
        text("function f(a) { 'use strict'; arguments[0] = 9; return a; } f(1)"),
        "1"
    );
    // A repeated name maps its last parameter only.
    assert_eq!(
        text("function f(a, a) { a = 9; return [arguments[0], arguments[1]].join(); } f(1, 2)"),
        "1,9"
    );
    // Deleting, or defining as not writable, ends the mapping.
    assert_eq!(
        text("function f(a) { delete arguments[0]; arguments[0] = 5; return a; } f(1)"),
        "1"
    );
    assert_eq!(
        text(
            "function f(a) { Object.defineProperty(arguments, '0', { writable: false }); a = 3; return arguments[0]; } f(1)"
        ),
        "1"
    );
    assert_eq!(
        text("function f() { return Object.prototype.toString.call(arguments); } f()"),
        "[object Arguments]"
    );
    assert_eq!(
        text("function f() { return arguments.callee === f; } f()"),
        "true"
    );
    assert_eq!(
        text(
            "function f() { 'use strict'; try { arguments.callee; } catch (e) { return e.name; } } f()"
        ),
        "TypeError"
    );
    // Arguments past the parameters are not mapped.
    assert_eq!(
        text("function f(a) { arguments[1] = 4; return arguments.length + ':' + a; } f(1, 2)"),
        "2:1"
    );
}

#[test]
fn primitives_are_wrapped_where_the_spec_wraps_them() {
    assert_eq!(
        text("function f() { return typeof this; } f.call(1) + ',' + f.call('s')"),
        "object,object"
    );
    assert_eq!(
        text("function f() { 'use strict'; return typeof this; } f.call(1)"),
        "number"
    );
    assert_eq!(
        text("var s = new String('ab'); [s.length, s[1], s instanceof String, typeof s].join()"),
        "2,b,true,object"
    );
    assert_eq!(
        text("var s = new String('ab'); s[0] = 'z'; s.x = 1; [s[0], s.x, Object.keys(s)].join()"),
        "a,1,0,1,x"
    );
    assert_eq!(
        text("'use strict'; var s = new String('ab'); try { s[0] = 'z'; } catch (e) { e.name }"),
        "TypeError"
    );
    assert_eq!(text("Object(1) + Object(2)"), "3");
    assert_eq!(
        text("new Boolean(false) ? 'object is truthy' : ''"),
        "object is truthy"
    );
    assert_eq!(text("typeof Object(Symbol('x'))"), "object");
    assert_eq!(text("Object('ab').hasOwnProperty('1')"), "true");
}

#[test]
fn conversions_reach_the_well_known_symbols() {
    assert_eq!(
        text(
            "var o = { [Symbol.toPrimitive](hint) { return hint; } }; `${o}` + ',' + (o + '') + ',' + (+{ [Symbol.toPrimitive]() { return 7; } })"
        ),
        "string,default,7"
    );
    assert_eq!(
        text("var o = { [Symbol.toStringTag]: 'Thing' }; Object.prototype.toString.call(o)"),
        "[object Thing]"
    );
    assert_eq!(
        text(
            "var C = { [Symbol.hasInstance](v) { return v === 1; } }; (1 instanceof C) + ',' + (2 instanceof C)"
        ),
        "true,false"
    );
    assert_eq!(text("Symbol.for('k') === Symbol.for('k')"), "true");
    assert_eq!(
        text("Symbol.keyFor(Symbol.for('k')) + typeof Symbol.keyFor(Symbol('k'))"),
        "kundefined"
    );
    assert_eq!(text("Symbol('d').toString()"), "Symbol(d)");
    assert_eq!(
        text("try { new Symbol(); } catch (e) { e.message }"),
        "Symbol is not a constructor"
    );
}

#[test]
fn numbers_print_as_the_spec_says() {
    assert_eq!(
        text("(255).toString(16) + ',' + (0.5).toString(2)"),
        "ff,0.1"
    );
    assert_eq!(
        text("(1.005).toFixed(2) + ',' + (2.5).toFixed(0)"),
        "1.00,3"
    );
    assert_eq!(
        text("(123.456).toPrecision(4) + ',' + (0.00001).toPrecision(1)"),
        "123.5,0.00001"
    );
    assert_eq!(text("(123456).toExponential(2)"), "1.23e+5");
    assert_eq!(text("(1234567.891).toLocaleString()"), "1,234,567.891");
    assert_eq!(
        text("try { (1).toFixed(101) } catch (e) { e.message }"),
        "toFixed() digits argument must be between 0 and 100"
    );
    assert_eq!(
        text("parseInt('  0x1F') + parseInt('08') + parseFloat('3.5e1x')"),
        "74"
    );
    assert_eq!(
        text("Number.isSafeInteger(2 ** 53) + ',' + Number.isInteger(5.0)"),
        "false,true"
    );
    assert_eq!(
        text("Math.round(-0.5) === 0 && 1 / Math.round(-0.5)"),
        "-Infinity"
    );
    assert_eq!(
        text("Math.max() + ',' + Math.min() + ',' + Math.max(1, NaN, 3)"),
        "-Infinity,Infinity,NaN"
    );
    assert_eq!(text("Math.f16round(1.337)"), "1.3369140625");
}

#[test]
fn strings_methods_work_on_units() {
    assert_eq!(
        text("'abcabc'.indexOf('c', 3) + ',' + 'abcabc'.lastIndexOf('b')"),
        "5,4"
    );
    assert_eq!(text("'a-b-c'.split('-', 2).join('|')"), "a|b");
    assert_eq!(
        text("'aXbX'.replace('X', '[$&]') + 'aXbX'.replaceAll('X', '$$')"),
        "a[X]bXa$b$"
    );
    assert_eq!(
        text("'abc'.replace('b', function (m, i, s) { return m + i + s; })"),
        "ab1abcc"
    );
    assert_eq!(text("'Stra\u{df}e'.toUpperCase()"), "STRASSE");
    assert_eq!(text("'\u{3a3}A\u{3a3}'.toLowerCase()"), "\u{3c3}a\u{3c2}");
    assert_eq!(text("'abc'.padStart(6, '12') + 'x'.repeat(3)"), "121abcxxx");
    assert_eq!(text("'  x '.trim() + '|' + ' x'.trimLeft()"), "x|x");
    assert_eq!(
        text("String.prototype.trimLeft === String.prototype.trimStart"),
        "true"
    );
    assert_eq!(
        text("'\u{1f600}'.codePointAt(0) + ',' + String.fromCodePoint(128512).length"),
        "128512,2"
    );
    assert_eq!(
        text("'ab'.at(-1) + 'ab'.charAt(5) + 'ab'.substring(2, 0)"),
        "bab"
    );
    assert_eq!(text("'x'.anchor('a\"b')"), "<a name=\"a&quot;b\">x</a>");
    assert_eq!(text("String.raw({ raw: ['a', 'b', 'c'] }, 1, 2)"), "a1b2c");
    assert_eq!(
        text("try { 'x'.repeat(-1) } catch (e) { e.message }"),
        "Invalid count value: -1"
    );
}

#[test]
fn array_methods_follow_the_spec() {
    assert_eq!(
        text("var a = [3, 1, 2]; a.sort(); a.join() + '|' + [10, 9, 1].sort().join()"),
        "1,2,3|1,10,9"
    );
    // Stable, and undefined last.
    assert_eq!(
        text(
            "[{k:1,v:'a'},{k:0,v:'b'},{k:1,v:'c'},{k:0,v:'d'}].sort(function (x, y) { return x.k - y.k; }).map(function (o) { return o.v; }).join()"
        ),
        "b,d,a,c"
    );
    assert_eq!(text("[undefined, 2, , 1].sort().length"), "4");
    assert_eq!(
        text("var a = [1, 2, 3, 4]; a.splice(1, 2, 'x').join() + '|' + a.join()"),
        "2,3|1,x,4"
    );
    assert_eq!(text("[1, [2, [3, [4]]]].flat(Infinity).join()"), "1,2,3,4");
    assert_eq!(
        text("[1, 2].flatMap(function (x) { return [x, [x]]; }).length"),
        "4"
    );
    assert_eq!(
        text("[1, 2, 3].reduce(function (a, b) { return a + b; })"),
        "6"
    );
    assert_eq!(
        text("try { [].reduce(function () {}); } catch (e) { e.message }"),
        "Reduce of empty array with no initial value"
    );
    assert_eq!(
        text("[NaN].includes(NaN) + ',' + [NaN].indexOf(NaN)"),
        "true,-1"
    );
    // A cycle joins as the empty string, as in the reference browser.
    assert_eq!(text("var a = [1]; a.push(a); a.join()"), "1,");
    assert_eq!(
        text("try { [].length = -1; } catch (e) { e.constructor.name + ': ' + e.message }"),
        "RangeError: Invalid array length"
    );
    assert_eq!(
        text("var a = [1, 2, 3]; a.length = { valueOf: function () { return 1; } }; a.join()"),
        "1"
    );
    assert_eq!(
        text("Array.from({ length: 3 }, function (v, i) { return i * 2; }).join()"),
        "0,2,4"
    );
    assert_eq!(text("Array.of(7).length + Array(3).length"), "4");
    assert_eq!(
        text("[1, 2, 3].with(-1, 9).join() + [3, 1, 2].toSorted().join()"),
        "1,2,91,2,3"
    );
    assert_eq!(
        text("Object.keys(Array.prototype[Symbol.unscopables]).length"),
        "16"
    );
}

#[test]
fn object_statics_follow_the_spec() {
    assert_eq!(
        text(
            "var o = Object.freeze({ a: 1 }); o.a = 2; [o.a, Object.isFrozen(o), Object.isSealed(o)].join()"
        ),
        "1,true,true"
    );
    assert_eq!(
        text(
            "var o = Object.create({ p: 1 }, { q: { value: 2, enumerable: true } }); [o.p, o.q, Object.keys(o)].join()"
        ),
        "1,2,q"
    );
    assert_eq!(
        text(
            "JSONless = Object.entries({ a: 1, b: 2 }).map(function (e) { return e.join('='); }).join('&')"
        ),
        "a=1&b=2"
    );
    assert_eq!(
        text(
            "var d = Object.getOwnPropertyDescriptor({ get x() { return 1; } }, 'x'); [typeof d.get, d.set, d.enumerable].join()"
        ),
        "function,,true"
    );
    assert_eq!(
        text("try { Object.defineProperty({}, 'x', { get: 1 }); } catch (e) { e.message }"),
        "Getter must be a function: 1"
    );
    assert_eq!(
        text("try { Object.setPrototypeOf(Object.prototype, {}); 'set' } catch (e) { e.name }"),
        "TypeError"
    );
    assert_eq!(
        text("Object.assign({}, { a: 1 }, null, 'xy').a + Object.assign({}, 'xy')[1]"),
        "1y"
    );
    assert_eq!(
        text("Object.is(NaN, NaN) + ',' + Object.is(0, -0)"),
        "true,false"
    );
    // Built-in methods and constants are not enumerable.
    assert_eq!(
        text(
            "(function () { var n = 0; for (var k in {}) n++; for (var k in []) n++; return n + Object.keys(Math).length + Object.keys(Array.prototype).length + Object.keys(globalThis).length; })()"
        ),
        "0"
    );
    assert_eq!(
        text(
            "var o = {}; o.__defineGetter__('g', function () { return 5; }); o.g + typeof o.__lookupGetter__('g')"
        ),
        "5function"
    );
    assert_eq!(
        text("Reflect.ownKeys({ b: 1, 1: 1, a: 1, [Symbol.iterator]: 1, 0: 1 }).length"),
        "5"
    );
    assert_eq!(
        text(
            "function C() {} var o = Reflect.construct(C, [], Object); Object.getPrototypeOf(o) === Object.prototype"
        ),
        "true"
    );
}

#[test]
fn errors_and_globals_follow_the_spec() {
    assert_eq!(
        text(
            "var e = new TypeError('m', { cause: 1 }); [e.name, e.message, e.cause, e instanceof Error, Error.isError(e)].join()"
        ),
        "TypeError,m,1,true,true"
    );
    assert_eq!(text("Error('x') instanceof Error"), "true");
    assert_eq!(text("Object.getPrototypeOf(RangeError) === Error"), "true");
    assert_eq!(
        text("Object.prototype.toString.call(new Error())"),
        "[object Error]"
    );
    assert_eq!(text("Error.stackTraceLimit"), "10");
    assert_eq!(
        text("encodeURIComponent('a b&\u{e9}') + encodeURI('/a b#')"),
        "a%20b%26%C3%A9/a%20b#"
    );
    assert_eq!(
        text("decodeURIComponent('%C3%A9%26') + decodeURI('%26%41')"),
        "\u{e9}&%26A"
    );
    assert_eq!(
        text("try { decodeURI('%E9'); } catch (e) { e.name + ': ' + e.message }"),
        "URIError: URI malformed"
    );
    assert_eq!(
        text("escape('a b\u{100}') + unescape('%u0100%41')"),
        "a%20b%u0100\u{100}A"
    );
    // Indirect eval runs in the global scope.
    assert_eq!(
        text("var x = 'global'; function f() { var x = 'local'; return (0, eval)('x'); } f()"),
        "global"
    );
    assert_eq!(
        text("try { (0, eval)('{'); } catch (e) { e.name }"),
        "SyntaxError"
    );
}

#[test]
fn legacy_caller_answers_null_for_sloppy_functions_and_throws_for_strict() {
    assert_eq!(text("String((function () {}).caller)"), "null");
    assert_eq!(
        text("try { (function () { 'use strict'; }).caller; } catch (e) { e.name }"),
        "TypeError"
    );
    assert_eq!(
        text(
            "var d = Object.getOwnPropertyDescriptor(Function.prototype, 'caller'); var a = Object.getOwnPropertyDescriptor(Function.prototype, 'arguments'); [d.get === d.set, d.get === a.get].join()"
        ),
        "false,false"
    );
    // The reference browser's accessors: four functions, named.
    assert_eq!(
        text(
            "var d = Object.getOwnPropertyDescriptor(Function.prototype, 'caller'); d.get.name + ',' + d.set.name"
        ),
        "get caller,set caller"
    );
}

#[test]
fn the_embedder_makes_and_reads_booleans_null_and_their_conversions() {
    // What Silver's natives answer with (J5.2): about 360 of them.
    let mut agent = Agent::new(AgentOptions::default());
    agent.scope(|scope| {
        let Ok(global) = scope.global_object() else {
            panic!("no global object");
        };
        let f = scope
            .native_function("kinds", 1, |scope, _, args| {
                let a = args.first().copied().unwrap_or_else(|| scope.undefined());
                let truthy = scope.to_boolean(a);
                let n = scope.to_number(a)?;
                let parts = [
                    scope.as_bool(a).map_or("-".to_owned(), |b| b.to_string()),
                    scope.is_null(a).to_string(),
                    scope.is_undefined(a).to_string(),
                    truthy.to_string(),
                    n.to_string(),
                ];
                if parts[0] == "-" && n == 7.0 {
                    return Ok(scope.null());
                }
                scope
                    .string(&parts.join(" "))
                    .map_err(|_| Thrown::Terminated)
            })
            .unwrap_or_else(|_| panic!("native_function"));
        let key = scope.key("kinds");
        assert!(scope.define_property(global, key, crate::agent::PropertyDescriptor::data(f)));
        let t = scope.boolean(true);
        let key = scope.key("yes");
        assert!(scope.define_property(global, key, crate::agent::PropertyDescriptor::data(t)));
    });
    assert_eq!(
        text_in(
            &mut agent,
            "[kinds(true), kinds(false), kinds(null), kinds(undefined), kinds('3'), \
             kinds({ valueOf() { return 7; } }), yes === true].join(' | ')"
        ),
        "true false false true 1 | false false false false 0 | - true false false 0 | \
         - false true false NaN | - false false true 3 |  | true"
    );
    assert_eq!(
        text_in(
            &mut agent,
            "try { kinds({ valueOf() { throw new RangeError('v'); } }); } catch (e) { e.message }"
        ),
        "v"
    );
}

#[test]
fn the_embedder_hands_over_bytes_and_reads_them_in_place() {
    // J5.2d: a host's bytes become an ArrayBuffer without a copy, and a
    // buffer's bytes are read and written where they are.
    let mut agent = Agent::new(AgentOptions::default());
    agent.scope(|scope| {
        let Ok(global) = scope.global_object() else {
            panic!("no global object");
        };
        let b = scope
            .array_buffer_from(vec![1, 2, 3])
            .unwrap_or_else(|_| panic!("array_buffer_from"));
        let key = scope.key("b");
        assert!(scope.define_property(global, key, crate::agent::PropertyDescriptor::data(b)));
    });
    assert_eq!(
        text_in(
            &mut agent,
            "var u = new Uint8Array(b); u[0] = 9; [b.byteLength, u.join(), b instanceof ArrayBuffer].join()"
        ),
        "3,9,2,3,true"
    );
    agent.scope(|scope| {
        let Ok(global) = scope.global_object() else {
            panic!("no global object");
        };
        let key = scope.key("b");
        let b = scope
            .get_property(global, key)
            .unwrap_or_else(|_| panic!("b"));
        let read = scope.with_array_buffer_bytes(b, |bytes| {
            let before = bytes.to_vec();
            if let Some(x) = bytes.get_mut(1) {
                *x = 8;
            }
            before
        });
        assert_eq!(read, Some(vec![9, 2, 3]));
        let key = scope.key("u");
        let u = scope
            .get_property(global, key)
            .unwrap_or_else(|_| panic!("u"));
        assert_eq!(scope.with_array_buffer_bytes(u, |_| ()), None);
    });
    assert_eq!(text_in(&mut agent, "u.join()"), "9,8,3");
    assert_eq!(
        text_in(&mut agent, "var c = b.transfer(); c.byteLength"),
        "3"
    );
    agent.scope(|scope| {
        let Ok(global) = scope.global_object() else {
            panic!("no global object");
        };
        let key = scope.key("b");
        let b = scope
            .get_property(global, key)
            .unwrap_or_else(|_| panic!("b"));
        assert_eq!(scope.with_array_buffer_bytes(b, |bytes| bytes.len()), None);
    });
}

#[test]
fn the_embedder_makes_and_reads_bigints_of_64_bits() {
    // J5.6c: a WebAssembly `i64` crosses as a BigInt each way.
    let mut agent = Agent::new(AgentOptions::default());
    agent.scope(|scope| {
        for (name, n) in [
            ("max", i64::MAX),
            ("min", i64::MIN),
            ("zero", 0),
            ("neg", -5),
        ] {
            let b = scope
                .bigint_from_i64(n)
                .unwrap_or_else(|_| panic!("bigint_from_i64"));
            assert!(scope.is_bigint(b));
            assert_eq!(scope.bigint_to_i64(b), Some(n));
            set_global(scope, name, b);
        }
    });
    assert_eq!(
        text_in(
            &mut agent,
            "var big = 2n ** 63n; var small = -(2n ** 63n) - 1n; \
             [typeof max, max, min, zero, neg, max === 2n ** 63n - 1n].join(' ')"
        ),
        "bigint 9223372036854775807 -9223372036854775808 0 -5 true"
    );
    agent.scope(|scope| {
        for name in ["big", "small"] {
            let b = get_global(scope, name);
            assert!(scope.is_bigint(b));
            assert_eq!(scope.bigint_to_i64(b), None, "{name}");
        }
        let n = scope.number(5.0);
        assert!(!scope.is_bigint(n));
        assert_eq!(scope.bigint_to_i64(n), None);
        let b = get_global(scope, "min");
        assert_eq!(scope.bigint_to_i64(b), Some(i64::MIN));
    });
}

/// An embedder's bytes, as a wasm memory's store keeps them: shared
/// with the test, and declining to lend them while `busy`.
struct Store {
    bytes: std::cell::RefCell<Vec<u8>>,
    busy: std::cell::Cell<bool>,
}

impl crate::ExternalStore for Store {
    fn lend(&self, f: &mut dyn FnMut(&mut [u8])) {
        if !self.busy.get() {
            f(&mut self.bytes.borrow_mut());
        }
    }
}

/// Sets global `name` to `v`.
fn set_global(scope: &mut Scope<'_>, name: &str, v: crate::agent::Local<'_>) {
    let Ok(global) = scope.global_object() else {
        panic!("no global object");
    };
    let key = scope.key(name);
    assert!(scope.define_property(global, key, crate::agent::PropertyDescriptor::data(v)));
}

/// Global `name`.
fn get_global<'s>(scope: &mut Scope<'s>, name: &str) -> crate::agent::Local<'s> {
    let Ok(global) = scope.global_object() else {
        panic!("no global object");
    };
    let key = scope.key(name);
    scope
        .get_property(global, key)
        .unwrap_or_else(|_| panic!("{name}"))
}

#[test]
fn an_embedders_store_is_read_and_written_in_place() {
    // J5.6a: an ArrayBuffer over an embedder's store (a wasm memory's):
    // typed arrays and DataViews read and write its bytes where they
    // are, as far as the buffer's length, which is fixed.
    let store = std::rc::Rc::new(Store {
        bytes: std::cell::RefCell::new(vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10]),
        busy: std::cell::Cell::new(false),
    });
    let mut agent = Agent::new(AgentOptions::default());
    let given: std::rc::Rc<dyn crate::ExternalStore> = store.clone();
    agent.scope(|scope| {
        let b = scope
            .array_buffer_external(given, 8)
            .unwrap_or_else(|_| panic!("array_buffer_external"));
        assert!(scope.is_external_array_buffer(b));
        set_global(scope, "b", b);
    });
    assert_eq!(
        text_in(
            &mut agent,
            "var u = new Uint8Array(b); u[0] = 99; u[9] = 5; \
             var d = new DataView(b, 4); d.setUint16(0, 0x0102); \
             new Uint8Array(b, 6).set([70, 80]); u.copyWithin(1, 6, 8); \
             [b.byteLength, b.resizable, b.maxByteLength, b.detached, u.length, \
              u.join(), d.getUint8(2), new Uint8Array(b.slice(2, 4)).join(), \
              b instanceof ArrayBuffer, Object.prototype.toString.call(b)].join(' ')"
        ),
        "8 false 8 false 8 99,70,80,4,1,2,70,80 70 80,4 true [object ArrayBuffer]"
    );
    // The store's bytes are the buffer's, past its length untouched.
    assert_eq!(*store.bytes.borrow(), [99, 70, 80, 4, 1, 2, 70, 80, 9, 10]);
    store.bytes.borrow_mut()[3] = 44;
    assert_eq!(text_in(&mut agent, "u[3]"), "44");
    // A store that cannot lend its bytes now: nothing read, nothing written.
    store.busy.set(true);
    assert_eq!(text_in(&mut agent, "u[3] = 1; String(u[3])"), "undefined");
    store.busy.set(false);
    assert_eq!(text_in(&mut agent, "u[3]"), "44");
    // A script cannot detach it, nor can a host's transfer: as the
    // reference browser refuses a wasm memory's (the j56a probe).
    assert_eq!(
        text_in(
            &mut agent,
            "var t = []; for (var f of ['transfer', 'transferToFixedLength']) \
             { try { b[f](); t.push('no'); } catch (e) { t.push(e.name + ': ' + e.message); } } \
             try { b.resize(4); } catch (e) { t.push(e.name); } \
             t.concat([b.detached, b.byteLength]).join(' | ')"
        ),
        "TypeError: ArrayBuffer is not detachable and could not be cloned. | \
         TypeError: ArrayBuffer is not detachable and could not be cloned. | \
         TypeError | false | 8"
    );
    agent.scope(|scope| {
        let b = get_global(scope, "b");
        assert!(!scope.detach_array_buffer(b));
        assert_eq!(
            scope.with_array_buffer_bytes(b, |bytes| bytes.len()),
            Some(8)
        );
    });
    // The embedder detaches it, as `grow` does: the store let go.
    assert_eq!(std::rc::Rc::strong_count(&store), 2);
    agent.scope(|scope| {
        let b = get_global(scope, "b");
        assert!(scope.detach_external_array_buffer(b));
        assert!(!scope.is_external_array_buffer(b));
        let u = get_global(scope, "u");
        assert!(!scope.detach_external_array_buffer(u));
    });
    assert_eq!(std::rc::Rc::strong_count(&store), 1);
    assert_eq!(
        text_in(
            &mut agent,
            "[b.detached, b.byteLength, u.length, String(u[0])].join(' ')"
        ),
        "true 0 0 undefined"
    );
    assert_eq!(*store.bytes.borrow(), [99, 70, 80, 44, 1, 2, 70, 80, 9, 10]);
}

#[test]
fn an_embedders_store_goes_with_its_buffer() {
    // A collected buffer lets its store go, and an ordinary buffer is not
    // an embedder's.
    let store = std::rc::Rc::new(Store {
        bytes: std::cell::RefCell::new(vec![0; 16]),
        busy: std::cell::Cell::new(false),
    });
    let mut agent = Agent::new(AgentOptions::default());
    let given: std::rc::Rc<dyn crate::ExternalStore> = store.clone();
    agent.scope(|scope| {
        let b = scope
            .array_buffer_external(given, 16)
            .unwrap_or_else(|_| panic!("array_buffer_external"));
        set_global(scope, "b", b);
        let own = scope
            .array_buffer_from(vec![1])
            .unwrap_or_else(|_| panic!("array_buffer_from"));
        assert!(!scope.is_external_array_buffer(own));
        assert!(!scope.detach_external_array_buffer(own));
        assert!(scope.detach_array_buffer(own));
    });
    assert_eq!(std::rc::Rc::strong_count(&store), 2);
    assert_eq!(text_in(&mut agent, "b = null; 'gone'"), "gone");
    // Swept lazily: dropped by the next collection at the latest.
    agent.collect();
    agent.collect();
    assert_eq!(std::rc::Rc::strong_count(&store), 1);
}

/// The text a compiled script ends with, run in a fresh agent.
fn run_compiled_in_new_agent(compiled: &crate::Compiled) -> String {
    let mut agent = Agent::new(AgentOptions::default());
    agent.scope(
        |scope| match scope.run_compiled(compiled, "https://example.com/bindings.js") {
            crate::Classic::Value(v) => scope.string_text(v).unwrap_or_default(),
            crate::Classic::Threw(e) => {
                format!("threw {}", scope.string_text(e).unwrap_or_default())
            }
            crate::Classic::Unparsed { .. } => "unparsed".to_owned(),
            crate::Classic::Terminated => "terminated".to_owned(),
        },
    )
}

#[test]
fn a_script_compiled_once_runs_in_many_agents_and_threads() {
    // J5.7a: an embedder's bindings compiled as it starts, run in each
    // realm it makes, on any thread, the code shared.
    let source = "var made = (function f(a, b) { return a + b; }); \
                  var o = { g() { return made(2, 3); } }; \
                  [o.g(), typeof made, String(made).length > 0, made.name].join(' ')";
    let compiled = crate::Compiled::script(source).expect("it compiles");
    assert_eq!(run_compiled_in_new_agent(&compiled), "5 function true f");
    assert_eq!(run_compiled_in_new_agent(&compiled), "5 function true f");
    let elsewhere = compiled.clone();
    let on_a_thread = std::thread::spawn(move || run_compiled_in_new_agent(&elsewhere))
        .join()
        .expect("the thread ends");
    assert_eq!(on_a_thread, "5 function true f");
    // The same as compiling it in the agent.
    let mut agent = Agent::new(AgentOptions::default());
    let fresh = agent.scope(
        |scope| match scope.run_classic(source, "https://example.com/x.js") {
            crate::Classic::Value(v) => scope.string_text(v).unwrap_or_default(),
            _ => String::new(),
        },
    );
    assert_eq!(fresh, "5 function true f");
}

#[test]
fn a_compiled_scripts_code_is_shared_and_let_go() {
    let compiled =
        crate::Compiled::native("(function bound() { return 1; })").expect("it compiles");
    assert_eq!(std::sync::Arc::strong_count(&compiled.0), 1);
    let mut agent = Agent::new(AgentOptions::default());
    agent.scope(|scope| {
        let crate::Classic::Value(f) = scope.run_compiled(&compiled, "https://example.com/b.js")
        else {
            panic!("it runs")
        };
        set_global(scope, "f", f);
    });
    // Installed in the agent: shared, not copied.
    assert_eq!(std::sync::Arc::strong_count(&compiled.0), 2);
    // Native text, as run_classic_native's.
    assert_eq!(
        text_in(&mut agent, "[String(f), f()].join(' ')"),
        "function bound() { [native code] } 1"
    );
    drop(agent);
    assert_eq!(std::sync::Arc::strong_count(&compiled.0), 1);
}

#[test]
fn a_source_that_does_not_compile_says_why_and_where() {
    let failed = crate::Compiled::script("var a = 1;\n  let let = 2;").expect_err("it fails");
    let mut agent = Agent::new(AgentOptions::default());
    let unparsed = agent.scope(|scope| {
        match scope.run_classic("var a = 1;\n  let let = 2;", "https://example.com/x.js") {
            crate::Classic::Unparsed {
                error,
                line,
                column,
            } => {
                let key = scope.key("message");
                let message = scope
                    .get_property(error, key)
                    .ok()
                    .and_then(|m| scope.string_text(m))
                    .unwrap_or_default();
                (message, line, column)
            }
            _ => panic!("it does not parse"),
        }
    });
    assert_eq!((failed.message, failed.line, failed.column), unparsed);
}

#[test]
fn the_embedders_natives_run_and_throw_through_the_api() {
    let mut agent = Agent::new(AgentOptions::default());
    agent.scope(|scope| {
        let Ok(global) = scope.global_object() else {
            panic!("no global object");
        };
        let add = scope
            .native_function("add", 2, |scope, _, args| {
                let mut sum = 0.0;
                for &a in args {
                    match scope.as_number(a) {
                        Some(n) => sum += n,
                        None => {
                            let e = scope.new_error(ErrorKind::TypeError, "add wants numbers")?;
                            return Err(Thrown::Value(e));
                        }
                    }
                }
                Ok(scope.number(sum))
            })
            .unwrap_or_else(|_| panic!("native_function"));
        let key = scope.key("add");
        assert!(scope.define_property(global, key, crate::agent::PropertyDescriptor::data(add)));
    });
    assert_eq!(text_in(&mut agent, "add(1, 2, 3)"), "6");
    assert_eq!(
        text_in(
            &mut agent,
            "try { add(1, 'x'); } catch (e) { e.constructor.name + ': ' + e.message }"
        ),
        "TypeError: add wants numbers"
    );
    assert_eq!(
        text_in(&mut agent, "add.toString() + add.length + add.name"),
        "function add() { [native code] }2add"
    );
    // A native calling script calling the native, through `call`.
    agent.scope(|scope| {
        let Ok(global) = scope.global_object() else {
            panic!("no global object");
        };
        let twice = scope
            .native_function("twice", 1, |scope, _, args| {
                let f = args.first().copied().unwrap_or_else(|| scope.undefined());
                let u = scope.undefined();
                let a = scope.call(f, u, &[])?;
                let b = scope.call(f, u, &[])?;
                let a = scope.as_number(a).unwrap_or(0.0);
                let b = scope.as_number(b).unwrap_or(0.0);
                Ok(scope.number(a + b))
            })
            .unwrap_or_else(|_| panic!("native_function"));
        let key = scope.key("twice");
        assert!(scope.define_property(global, key, crate::agent::PropertyDescriptor::data(twice)));
    });
    assert_eq!(
        text_in(
            &mut agent,
            "var n = 0; twice(function () { return add(++n, 10); })"
        ),
        "23"
    );
    assert_eq!(
        text_in(
            &mut agent,
            "try { twice(function () { throw new RangeError('r'); }); } catch (e) { e.message }"
        ),
        "r"
    );
}

#[test]
fn the_realm_survives_a_collection_at_every_allocation() {
    let mut agent = Agent::new(AgentOptions::default());
    agent.set_stress(true);
    assert_eq!(
        text_in(
            &mut agent,
            "var a = [3, 1, 2].map(function (x) { return x * 2; }).sort(); a.join() + Object.keys({ p: 1 }) + 'xy'.toUpperCase() + new String('q')[0]"
        ),
        "2,4,6pXYq"
    );
    assert_eq!(
        text_in(
            &mut agent,
            "function f(a) { a = 2; return arguments[0]; } f(1) + String(Symbol.for('s').description)"
        ),
        "2s"
    );
}

#[test]
fn a_seeded_math_random_repeats() {
    let draw = |seed: u64| {
        let mut agent = Agent::new(AgentOptions::default());
        agent.set_random_seed(seed);
        text_in(
            &mut agent,
            "[Math.random(), Math.random(), Math.random()].every(function (x) { return x >= 0 && x < 1; }) + ':' + Math.random()",
        )
    };
    let a = draw(7);
    assert!(a.starts_with("true:0."), "{a}");
    assert_eq!(a, draw(7));
    assert_ne!(a, draw(8));
}

#[test]
fn the_iterator_prototypes_keys_are_in_the_reference_browsers_order() {
    // The iterator probe (Chrome 157), less what J4's iterator helpers
    // bring.
    keys_as_chrome(
        "Object.getPrototypeOf([].values())",
        &["next", "Symbol(Symbol.toStringTag)"],
        &[],
    );
    keys_as_chrome(
        "Object.getPrototypeOf(''[Symbol.iterator]())",
        &["next", "Symbol(Symbol.toStringTag)"],
        &[],
    );
    keys_as_chrome(
        "Object.getPrototypeOf(Object.getPrototypeOf([].values()))",
        &[
            "constructor",
            "reduce",
            "toArray",
            "forEach",
            "some",
            "every",
            "find",
            "map",
            "filter",
            "take",
            "drop",
            "flatMap",
            "join",
            "includes",
            "Symbol(Symbol.iterator)",
            "Symbol(Symbol.toStringTag)",
            "Symbol(Symbol.dispose)",
        ],
        &[],
    );
}

#[test]
fn the_generator_objects_keys_are_in_the_reference_browsers_order() {
    // The generator probe (Chrome 157).
    let gp = "Object.getPrototypeOf(function* () {}).prototype";
    keys_as_chrome(
        gp,
        &[
            "constructor",
            "next",
            "return",
            "throw",
            "Symbol(Symbol.toStringTag)",
        ],
        &[],
    );
    keys_as_chrome(
        "Object.getPrototypeOf(function* () {})",
        &["prototype", "constructor", "Symbol(Symbol.toStringTag)"],
        &[],
    );
    keys_as_chrome(
        "Object.getPrototypeOf(function* () {}).constructor",
        &["length", "name", "prototype"],
        &[],
    );
    keys_as_chrome(
        "(function* g(a, b) {})",
        &["length", "name", "prototype"],
        &[],
    );
    keys_as_chrome("(function* g() {}).prototype", &[], &[]);
    keys_as_chrome("(function* g() {})()", &[], &[]);
    keys_as_chrome("({ *m() {} }).m", &["length", "name", "prototype"], &[]);
    // Their descriptors: next, return and throw of length 1; a generator
    // function's prototype writable only.
    assert_eq!(
        text(&format!(
            "var p = {gp}; var d = Object.getOwnPropertyDescriptor(function* () {{}}, 'prototype'); \
             [p.next.length, p.return.length, p.throw.length, d.writable, d.enumerable, d.configurable].join()"
        )),
        "1,1,1,true,false,false"
    );
}

/// A string in radix 2, 4, 8, 16 or 32 is read exactly and rounded
/// once, as a literal is: added digit by digit in a double, 2^53 + 1
/// rounds to 2^53 before the last digits and the sum ends a unit off.
#[test]
fn power_of_two_radix_strings_round_once() {
    assert_eq!(
        text(
            "[Number('0x200000000000011') === 2 ** 57 + 32, \
             parseInt('200000000000011', 16) === 2 ** 57 + 32, \
             Number('0b1' + '0'.repeat(52) + '11') === 2 ** 54 + 4, \
             parseInt('1' + '0'.repeat(52) + '11', 2) === 2 ** 54 + 4, \
             parseInt('8' + '0'.repeat(9) + '11', 32) === 2 ** 58 + 64, \
             Number('0x1_0'), Number('0x10') + parseInt('-vv', 32)].join()"
        ),
        "true,true,true,true,true,NaN,-1007"
    );
}

/// Strings of 53 to 60 bits in each radix 2^k, `parseInt` and (in 2, 8
/// and 16) `Number`, against exact values rounded once (ties to even,
/// just below and above a tie, and one at random per length; the values
/// from a correctly rounding integer-to-double conversion).
const RADIX_ROWS: &str = r#"var rows = [
    [2, '10000000000000000000000000000000000000000000000000001', 4503599627370497.0],
    [2, '11101101001101011101110011101111111001111101111010100', 8346099064306644.0],
    [2, '11111111111111111111111111111111111111111111111111111', 9007199254740991.0],
    [2, '100000000000000000000000000000000000000000000000000001', 9007199254740992.0],
    [2, '100000000000000000000000000000000000000000000000000011', 9007199254740996.0],
    [2, '100110111010011110100011100011111000000001111011011010', 1.0953235579805402e+16],
    [2, '1000000000000000000000000000000000000000000000000000001', 1.8014398509481984e+16],
    [2, '1000000000000000000000000000000000000000000000000000010', 1.8014398509481984e+16],
    [2, '1000000000000000000000000000000000000000000000000000011', 1.8014398509481988e+16],
    [2, '1000000000000000000000000000000000000000000000000000101', 1.8014398509481988e+16],
    [2, '1000000000000000000000000000000000000000000000000000110', 1.801439850948199e+16],
    [2, '1000000000000000000000000000000000000000000000000000111', 1.801439850948199e+16],
    [2, '1100000001000011100111101110100110111000101100010110000', 2.7058772666767536e+16],
    [2, '10000000000000000000000000000000000000000000000000000011', 3.602879701896397e+16],
    [2, '10000000000000000000000000000000000000000000000000000100', 3.602879701896397e+16],
    [2, '10000000000000000000000000000000000000000000000000000101', 3.6028797018963976e+16],
    [2, '10000000000000000000000000000000000000000000000000001011', 3.6028797018963976e+16],
    [2, '10000000000000000000000000000000000000000000000000001100', 3.602879701896398e+16],
    [2, '10000000000000000000000000000000000000000000000000001101', 3.602879701896398e+16],
    [2, '10111101110010001111101010110110000111101001111101010110', 5.341974972115337e+16],
    [2, '100000000000000000000000000000000000000000000000000000111', 7.205759403792794e+16],
    [2, '100000000000000000000000000000000000000000000000000001000', 7.205759403792794e+16],
    [2, '100000000000000000000000000000000000000000000000000001001', 7.205759403792795e+16],
    [2, '100000000000000000000000000000000000000000000000000010111', 7.205759403792795e+16],
    [2, '100000000000000000000000000000000000000000000000000011000', 7.205759403792797e+16],
    [2, '100000000000000000000000000000000000000000000000000011001', 7.205759403792797e+16],
    [2, '110110111110010001010000111101111110111100000000110110110', 1.2378811261557189e+17],
    [2, '1000000000000000000000000000000000000000000000000000001111', 1.4411518807585587e+17],
    [2, '1000000000000000000000000000000000000000000000000000010000', 1.4411518807585587e+17],
    [2, '1000000000000000000000000000000000000000000000000000010001', 1.441151880758559e+17],
    [2, '1000000000000000000000000000000000000000000000000000101111', 1.441151880758559e+17],
    [2, '1000000000000000000000000000000000000000000000000000110000', 1.4411518807585594e+17],
    [2, '1000000000000000000000000000000000000000000000000000110001', 1.4411518807585594e+17],
    [2, '1010111000101011100110101110000101010000110110100010111000', 1.9609836061113773e+17],
    [2, '10000000000000000000000000000000000000000000000000000011111', 2.8823037615171174e+17],
    [2, '10000000000000000000000000000000000000000000000000000100000', 2.8823037615171174e+17],
    [2, '10000000000000000000000000000000000000000000000000000100001', 2.882303761517118e+17],
    [2, '10000000000000000000000000000000000000000000000000001011111', 2.882303761517118e+17],
    [2, '10000000000000000000000000000000000000000000000000001100000', 2.882303761517119e+17],
    [2, '10000000000000000000000000000000000000000000000000001100001', 2.882303761517119e+17],
    [2, '10111010001100011011011000110111011110111001111001100010001', 4.192720348227141e+17],
    [2, '100000000000000000000000000000000000000000000000000000111111', 5.764607523034235e+17],
    [2, '100000000000000000000000000000000000000000000000000001000000', 5.764607523034235e+17],
    [2, '100000000000000000000000000000000000000000000000000001000001', 5.764607523034236e+17],
    [2, '100000000000000000000000000000000000000000000000000010111111', 5.764607523034236e+17],
    [2, '100000000000000000000000000000000000000000000000000011000000', 5.764607523034237e+17],
    [2, '100000000000000000000000000000000000000000000000000011000001', 5.764607523034237e+17],
    [2, '100000111111111011100000010110111010011000000101010101101001', 5.944553842053175e+17],
    [4, '100000000000000000000000001', 4503599627370497.0],
    [4, '132313120203123230201320321', 8687829172493881.0],
    [4, '133333333333333333333333333', 9007199254740991.0],
    [4, '200000000000000000000000001', 9007199254740992.0],
    [4, '200000000000000000000000003', 9007199254740996.0],
    [4, '331022120100021122303222032', 1.721562064979419e+16],
    [4, '1000000000000000000000000001', 1.8014398509481984e+16],
    [4, '1000000000000000000000000002', 1.8014398509481984e+16],
    [4, '1000000000000000000000000003', 1.8014398509481988e+16],
    [4, '1000000000000000000000000011', 1.8014398509481988e+16],
    [4, '1000000000000000000000000012', 1.801439850948199e+16],
    [4, '1000000000000000000000000013', 1.801439850948199e+16],
    [4, '1332210001210223111223232023', 3.5624284841229196e+16],
    [4, '2000000000000000000000000003', 3.602879701896397e+16],
    [4, '2000000000000000000000000010', 3.602879701896397e+16],
    [4, '2000000000000000000000000011', 3.6028797018963976e+16],
    [4, '2000000000000000000000000023', 3.6028797018963976e+16],
    [4, '2000000000000000000000000030', 3.602879701896398e+16],
    [4, '2000000000000000000000000031', 3.602879701896398e+16],
    [4, '2230000012113333032130332100', 4.84141340679085e+16],
    [4, '10000000000000000000000000013', 7.205759403792794e+16],
    [4, '10000000000000000000000000020', 7.205759403792794e+16],
    [4, '10000000000000000000000000021', 7.205759403792795e+16],
    [4, '10000000000000000000000000113', 7.205759403792795e+16],
    [4, '10000000000000000000000000120', 7.205759403792797e+16],
    [4, '10000000000000000000000000121', 7.205759403792797e+16],
    [4, '10201320222232333023212230333', 8.159549554415494e+16],
    [4, '20000000000000000000000000033', 1.4411518807585587e+17],
    [4, '20000000000000000000000000100', 1.4411518807585587e+17],
    [4, '20000000000000000000000000101', 1.441151880758559e+17],
    [4, '20000000000000000000000000233', 1.441151880758559e+17],
    [4, '20000000000000000000000000300', 1.4411518807585594e+17],
    [4, '20000000000000000000000000301', 1.4411518807585594e+17],
    [4, '33003000200131002310030101011', 2.7106263278136634e+17],
    [4, '100000000000000000000000000133', 2.8823037615171174e+17],
    [4, '100000000000000000000000000200', 2.8823037615171174e+17],
    [4, '100000000000000000000000000201', 2.882303761517118e+17],
    [4, '100000000000000000000000001133', 2.882303761517118e+17],
    [4, '100000000000000000000000001200', 2.882303761517119e+17],
    [4, '100000000000000000000000001201', 2.882303761517119e+17],
    [4, '100321123013312332010023301112', 3.0439373713969875e+17],
    [4, '200000000000000000000000000333', 5.764607523034235e+17],
    [4, '200000000000000000000000001000', 5.764607523034235e+17],
    [4, '200000000000000000000000001001', 5.764607523034236e+17],
    [4, '200000000000000000000000002333', 5.764607523034236e+17],
    [4, '200000000000000000000000003000', 5.764607523034237e+17],
    [4, '200000000000000000000000003001', 5.764607523034237e+17],
    [4, '201200000303020223110301323200', 6.034858640777623e+17],
    [8, '200000000000000001', 4503599627370497.0],
    [8, '235246753416100004', 5535419822800900.0],
    [8, '377777777777777777', 9007199254740991.0],
    [8, '400000000000000001', 9007199254740992.0],
    [8, '400000000000000003', 9007199254740996.0],
    [8, '462573216067762167', 1.0792481614455928e+16],
    [8, '1000000000000000001', 1.8014398509481984e+16],
    [8, '1000000000000000002', 1.8014398509481984e+16],
    [8, '1000000000000000003', 1.8014398509481988e+16],
    [8, '1000000000000000005', 1.8014398509481988e+16],
    [8, '1000000000000000006', 1.801439850948199e+16],
    [8, '1000000000000000007', 1.801439850948199e+16],
    [8, '1100621107244715422', 2.0293764406024976e+16],
    [8, '2000000000000000003', 3.602879701896397e+16],
    [8, '2000000000000000004', 3.602879701896397e+16],
    [8, '2000000000000000005', 3.6028797018963976e+16],
    [8, '2000000000000000013', 3.6028797018963976e+16],
    [8, '2000000000000000014', 3.602879701896398e+16],
    [8, '2000000000000000015', 3.602879701896398e+16],
    [8, '2547502404330174713', 4.8682149223659976e+16],
    [8, '4000000000000000007', 7.205759403792794e+16],
    [8, '4000000000000000010', 7.205759403792794e+16],
    [8, '4000000000000000011', 7.205759403792795e+16],
    [8, '4000000000000000027', 7.205759403792795e+16],
    [8, '4000000000000000030', 7.205759403792797e+16],
    [8, '4000000000000000031', 7.205759403792797e+16],
    [8, '7037340460173423232', 1.2720693909849053e+17],
    [8, '10000000000000000017', 1.4411518807585587e+17],
    [8, '10000000000000000020', 1.4411518807585587e+17],
    [8, '10000000000000000021', 1.441151880758559e+17],
    [8, '10000000000000000057', 1.441151880758559e+17],
    [8, '10000000000000000060', 1.4411518807585594e+17],
    [8, '10000000000000000061', 1.4411518807585594e+17],
    [8, '16641507724550730074', 2.6689599647119366e+17],
    [8, '20000000000000000037', 2.8823037615171174e+17],
    [8, '20000000000000000040', 2.8823037615171174e+17],
    [8, '20000000000000000041', 2.882303761517118e+17],
    [8, '20000000000000000137', 2.882303761517118e+17],
    [8, '20000000000000000140', 2.882303761517119e+17],
    [8, '20000000000000000141', 2.882303761517119e+17],
    [8, '30136600752136272661', 4.356793492744084e+17],
    [8, '40000000000000000077', 5.764607523034235e+17],
    [8, '40000000000000000100', 5.764607523034235e+17],
    [8, '40000000000000000101', 5.764607523034236e+17],
    [8, '40000000000000000277', 5.764607523034236e+17],
    [8, '40000000000000000300', 5.764607523034237e+17],
    [8, '40000000000000000301', 5.764607523034237e+17],
    [8, '54716470225101701004', 8.089101748147e+17],
    [16, '10000000000001', 4503599627370497.0],
    [16, '1f0f7ffb627be1', 8742766630829025.0],
    [16, '1fffffffffffff', 9007199254740991.0],
    [16, '20000000000001', 9007199254740992.0],
    [16, '20000000000003', 9007199254740996.0],
    [16, '2aa21a0e1a1471', 1.2000181811287152e+16],
    [16, '40000000000001', 1.8014398509481984e+16],
    [16, '40000000000002', 1.8014398509481984e+16],
    [16, '40000000000003', 1.8014398509481988e+16],
    [16, '40000000000005', 1.8014398509481988e+16],
    [16, '40000000000006', 1.801439850948199e+16],
    [16, '40000000000007', 1.801439850948199e+16],
    [16, '49ce5e47406491', 2.077457761752795e+16],
    [16, '80000000000003', 3.602879701896397e+16],
    [16, '80000000000004', 3.602879701896397e+16],
    [16, '80000000000005', 3.6028797018963976e+16],
    [16, '8000000000000b', 3.6028797018963976e+16],
    [16, '8000000000000c', 3.602879701896398e+16],
    [16, '8000000000000d', 3.602879701896398e+16],
    [16, 'e48d63172ba0f6', 6.433175142004351e+16],
    [16, '100000000000007', 7.205759403792794e+16],
    [16, '100000000000008', 7.205759403792794e+16],
    [16, '100000000000009', 7.205759403792795e+16],
    [16, '100000000000017', 7.205759403792795e+16],
    [16, '100000000000018', 7.205759403792797e+16],
    [16, '100000000000019', 7.205759403792797e+16],
    [16, '18d93b1ad622840', 1.119079570815161e+17],
    [16, '20000000000000f', 1.4411518807585587e+17],
    [16, '200000000000010', 1.4411518807585587e+17],
    [16, '200000000000011', 1.441151880758559e+17],
    [16, '20000000000002f', 1.441151880758559e+17],
    [16, '200000000000030', 1.4411518807585594e+17],
    [16, '200000000000031', 1.4411518807585594e+17],
    [16, '2c631c0699fc1c3', 1.9990193594012512e+17],
    [16, '40000000000001f', 2.8823037615171174e+17],
    [16, '400000000000020', 2.8823037615171174e+17],
    [16, '400000000000021', 2.882303761517118e+17],
    [16, '40000000000005f', 2.882303761517118e+17],
    [16, '400000000000060', 2.882303761517119e+17],
    [16, '400000000000061', 2.882303761517119e+17],
    [16, '7f52d7c707e3053', 5.73414540046119e+17],
    [16, '80000000000003f', 5.764607523034235e+17],
    [16, '800000000000040', 5.764607523034235e+17],
    [16, '800000000000041', 5.764607523034236e+17],
    [16, '8000000000000bf', 5.764607523034236e+17],
    [16, '8000000000000c0', 5.764607523034237e+17],
    [16, '8000000000000c1', 5.764607523034237e+17],
    [16, 'd418aec3f43f093', 9.551973432575878e+17],
    [32, '40000000001', 4503599627370497.0],
    [32, '4jrvj3elg4o', 5202875180040344.0],
    [32, '7vvvvvvvvvv', 9007199254740991.0],
    [32, '80000000001', 9007199254740992.0],
    [32, '80000000003', 9007199254740996.0],
    [32, '8d89b14ff5r', 9473713271979196.0],
    [32, 'g0000000001', 1.8014398509481984e+16],
    [32, 'g0000000002', 1.8014398509481984e+16],
    [32, 'g0000000003', 1.8014398509481988e+16],
    [32, 'g0000000005', 1.8014398509481988e+16],
    [32, 'g0000000006', 1.801439850948199e+16],
    [32, 'g0000000007', 1.801439850948199e+16],
    [32, 'qaucdp8h7rq', 2.965865377094847e+16],
    [32, '100000000003', 3.602879701896397e+16],
    [32, '100000000004', 3.602879701896397e+16],
    [32, '100000000005', 3.6028797018963976e+16],
    [32, '10000000000b', 3.6028797018963976e+16],
    [32, '10000000000c', 3.602879701896398e+16],
    [32, '10000000000d', 3.602879701896398e+16],
    [32, '1fbgkv9itc3n', 5.3322636703215736e+16],
    [32, '200000000007', 7.205759403792794e+16],
    [32, '200000000008', 7.205759403792794e+16],
    [32, '200000000009', 7.205759403792795e+16],
    [32, '20000000000n', 7.205759403792795e+16],
    [32, '20000000000o', 7.205759403792797e+16],
    [32, '20000000000p', 7.205759403792797e+16],
    [32, '3qc6igtiopug', 1.3778923481755848e+17],
    [32, '40000000000f', 1.4411518807585587e+17],
    [32, '40000000000g', 1.4411518807585587e+17],
    [32, '40000000000h', 1.441151880758559e+17],
    [32, '40000000001f', 1.441151880758559e+17],
    [32, '40000000001g', 1.4411518807585594e+17],
    [32, '40000000001h', 1.4411518807585594e+17],
    [32, '6bpjglc1svva', 2.294587538212454e+17],
    [32, '80000000000v', 2.8823037615171174e+17],
    [32, '800000000010', 2.8823037615171174e+17],
    [32, '800000000011', 2.882303761517118e+17],
    [32, '80000000002v', 2.882303761517118e+17],
    [32, '800000000030', 2.882303761517119e+17],
    [32, '800000000031', 2.882303761517119e+17],
    [32, 'emndarqitln5', 5.299968639059126e+17],
    [32, 'g0000000001v', 5.764607523034235e+17],
    [32, 'g00000000020', 5.764607523034235e+17],
    [32, 'g00000000021', 5.764607523034236e+17],
    [32, 'g0000000005v', 5.764607523034236e+17],
    [32, 'g00000000060', 5.764607523034237e+17],
    [32, 'g00000000061', 5.764607523034237e+17],
    [32, 'u9dtikt6b5vd', 1.0914869333347267e+18]
];
var prefix = { 2: '0b', 8: '0o', 16: '0x' }, bad = [];
rows.forEach(function (row) {
  var r = row[0], s = row[1], v = row[2];
  if (parseInt(s, r) !== v) bad.push('parseInt ' + r + ' ' + s);
  if (prefix[r] && Number(prefix[r] + s) !== v) bad.push('Number ' + prefix[r] + s);
});
rows.length + ' ' + bad.slice(0, 3).join('; ')"#;

#[test]
fn power_of_two_radix_strings_of_53_to_60_bits_round_once() {
    assert_eq!(text(RADIX_ROWS), "240 ");
}
