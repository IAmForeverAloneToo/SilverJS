//! The web platform's `DOMException` (Web IDL section 2.8.1) and the
//! global `atob` and `btoa` (HTML section 8.3), which an embedder that is
//! a browser turns on (`AgentOptions::web_platform`, J5.2b): Silver's
//! natives throw `DOMException`s by name, and its bindings load only with
//! the constructor there. As Chrome 158 has them (the J5.2b probe): the
//! constructor not callable without `new`; `name`, `message` and `code`
//! accessors on the prototype, which inherits from `Error.prototype`; the
//! 25 legacy codes on the constructor and on the prototype; no stack for
//! one a script makes, a stack for one the embedder throws.

use super::{CONFIGURABLE, CONSTRUCTOR, Call, ENUMERABLE, Entry, Name, WRITABLE, What, Wk, entry};
use crate::agent::Agent;
use crate::heap::ObjectCell;
use crate::interp::Res;
use crate::object::ObjectKind;
use crate::value::Value;

/// Read-only and enumerable: a legacy code (`DOMException.NOT_FOUND_ERR`).
const CODE: u8 = ENUMERABLE;

const fn code(name: &'static str, n: f64) -> Entry {
    entry(Name::Str(name), What::Number(n), CODE)
}

/// The legacy codes, in the reference browser's order.
macro_rules! codes {
    () => {
        [
            code("INDEX_SIZE_ERR", 1.0),
            code("DOMSTRING_SIZE_ERR", 2.0),
            code("HIERARCHY_REQUEST_ERR", 3.0),
            code("WRONG_DOCUMENT_ERR", 4.0),
            code("INVALID_CHARACTER_ERR", 5.0),
            code("NO_DATA_ALLOWED_ERR", 6.0),
            code("NO_MODIFICATION_ALLOWED_ERR", 7.0),
            code("NOT_FOUND_ERR", 8.0),
            code("NOT_SUPPORTED_ERR", 9.0),
            code("INUSE_ATTRIBUTE_ERR", 10.0),
            code("INVALID_STATE_ERR", 11.0),
            code("SYNTAX_ERR", 12.0),
            code("INVALID_MODIFICATION_ERR", 13.0),
            code("NAMESPACE_ERR", 14.0),
            code("INVALID_ACCESS_ERR", 15.0),
            code("VALIDATION_ERR", 16.0),
            code("TYPE_MISMATCH_ERR", 17.0),
            code("SECURITY_ERR", 18.0),
            code("NETWORK_ERR", 19.0),
            code("ABORT_ERR", 20.0),
            code("URL_MISMATCH_ERR", 21.0),
            code("QUOTA_EXCEEDED_ERR", 22.0),
            code("TIMEOUT_ERR", 23.0),
            code("INVALID_NODE_TYPE_ERR", 24.0),
            code("DATA_CLONE_ERR", 25.0),
        ]
    };
}

const CODES: [Entry; 25] = codes!();

/// `DOMException`'s own properties past `length`, `name` and
/// `prototype`: the codes.
pub(crate) const DOM_EXCEPTION: &[Entry] = &CODES;

const ACCESSOR: u8 = ENUMERABLE | CONFIGURABLE;

/// `DOMException.prototype`: `code`, `name`, `message`, the codes, then
/// `constructor` and `@@toStringTag` (the probe's order). Built at
/// compile time, where an index out of range fails the build.
#[allow(clippy::indexing_slicing)]
pub(crate) const DOM_EXCEPTION_PROTO: &[Entry] = &{
    let mut all = [CONSTRUCTOR; 30];
    all[0] = entry(Name::Str("code"), What::Getter(code_get), ACCESSOR);
    all[1] = entry(Name::Str("name"), What::Getter(name_get), ACCESSOR);
    all[2] = entry(Name::Str("message"), What::Getter(message_get), ACCESSOR);
    let mut i = 0;
    while i < CODES.len() {
        all[3 + i] = CODES[i];
        i += 1;
    }
    all[28] = CONSTRUCTOR;
    all[29] = entry(
        Name::Sym(Wk::ToStringTag),
        What::Str("DOMException"),
        CONFIGURABLE,
    );
    all
};

/// What the global object of a browser's agent has besides ECMAScript's:
/// `DOMException`, then `atob` and `btoa` (enumerable, as Web IDL's
/// operations on a global are).
pub(crate) const WEB_GLOBAL: &[Entry] = &[
    entry(
        Name::Str("DOMException"),
        What::Intrinsic("DOMException"),
        WRITABLE | CONFIGURABLE,
    ),
    entry(
        Name::Str("atob"),
        What::Method(1, atob),
        WRITABLE | ENUMERABLE | CONFIGURABLE,
    ),
    entry(
        Name::Str("btoa"),
        What::Method(1, btoa),
        WRITABLE | ENUMERABLE | CONFIGURABLE,
    ),
];

/// Web IDL's error names with a legacy code (section 2.8.1, its table):
/// any other name's code is 0.
fn legacy_code(name: &str) -> u16 {
    match name {
        "IndexSizeError" => 1,
        "HierarchyRequestError" => 3,
        "WrongDocumentError" => 4,
        "InvalidCharacterError" => 5,
        "NoModificationAllowedError" => 7,
        "NotFoundError" => 8,
        "NotSupportedError" => 9,
        "InUseAttributeError" => 10,
        "InvalidStateError" => 11,
        "SyntaxError" => 12,
        "InvalidModificationError" => 13,
        "NamespaceError" => 14,
        "InvalidAccessError" => 15,
        "TypeMismatchError" => 17,
        "SecurityError" => 18,
        "NetworkError" => 19,
        "AbortError" => 20,
        "URLMismatchError" => 21,
        "QuotaExceededError" => 22,
        "TimeoutError" => 23,
        "InvalidNodeTypeError" => 24,
        "DataCloneError" => 25,
        _ => 0,
    }
}

/// `new DOMException(message, name)`: its message `""` and its name
/// `"Error"` when not given; a call without `new` refused.
pub(crate) fn construct(agent: &mut Agent, c: Call) -> Res<Value> {
    if c.new_target.is_undefined() {
        return Err(agent.type_error(
            "Failed to construct 'DOMException': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        ));
    }
    let (m, n) = (agent.arg(c, 0), agent.arg(c, 1));
    let message = if m.is_undefined() {
        agent.new_string("")?
    } else {
        agent.string_value(m)?
    };
    agent.vm.temps.push(message);
    let name = if n.is_undefined() {
        agent.new_string("Error")
    } else {
        agent.string_value(n)
    };
    let r = name.and_then(|name| {
        agent.vm.temps.push(name);
        let proto = agent.prototype_from(c.new_target, |r| r.intrinsics.dom_exception_prototype);
        let o = proto.and_then(|proto| {
            agent.alloc_object(ObjectCell::with_internal(
                proto,
                ObjectKind::DomException,
                vec![name, message],
            ))
        });
        agent.vm.temps.pop();
        o
    });
    agent.vm.temps.pop();
    r
}

impl Agent {
    /// A `DOMException` the embedder throws (`Scope::new_dom_exception`),
    /// with a stack where it was thrown, as Blink gives one.
    pub(crate) fn new_dom_exception(&mut self, name: &str, message: &str) -> Res<Value> {
        let message = self.new_string(message)?;
        self.vm.temps.push(message);
        let r = self.new_string(name).and_then(|name| {
            self.vm.temps.push(name);
            let proto = self.realm().intrinsics.dom_exception_prototype;
            let o = self.alloc_object(ObjectCell::with_internal(
                proto,
                ObjectKind::DomException,
                vec![name, message],
            ));
            let r = o.and_then(|o| {
                self.vm.temps.push(o);
                let r = self.capture_stack(o, message, true, Value::UNDEFINED);
                self.vm.temps.pop();
                r.map(|()| o)
            });
            self.vm.temps.pop();
            r
        });
        self.vm.temps.pop();
        r
    }

    /// The name and message of a `DOMException`; an "Illegal invocation"
    /// for anything else, as Web IDL's attribute getters answer.
    fn dom_exception_slots(&mut self, this: Value) -> Res<(Value, Value)> {
        let slots = this
            .as_object()
            .and_then(|o| self.heap.objects.get(o))
            .filter(|cell| cell.kind() == ObjectKind::DomException)
            .map(|cell| {
                let i = cell.internal();
                (
                    i.first().copied().unwrap_or(Value::UNDEFINED),
                    i.get(1).copied().unwrap_or(Value::UNDEFINED),
                )
            });
        match slots {
            Some(s) => Ok(s),
            None => Err(self.type_error("Illegal invocation")),
        }
    }

    /// The global's interface, which `atob`'s and `btoa`'s messages name
    /// (`Window`, a worker's scope).
    fn global_interface(&self) -> &'static str {
        self.web_platform.unwrap_or("Window")
    }

    /// A `DOMException` of `name` thrown with `message`.
    fn throw_dom_exception(&mut self, name: &str, message: &str) -> crate::interp::Abrupt {
        match self.new_dom_exception(name, message) {
            Ok(e) => {
                self.vm.exception = e;
                crate::interp::Abrupt::Throw
            }
            Err(a) => a,
        }
    }
}

fn name_get(agent: &mut Agent, c: Call) -> Res<Value> {
    agent.dom_exception_slots(c.this).map(|(n, _)| n)
}

fn message_get(agent: &mut Agent, c: Call) -> Res<Value> {
    agent.dom_exception_slots(c.this).map(|(_, m)| m)
}

fn code_get(agent: &mut Agent, c: Call) -> Res<Value> {
    let (name, _) = agent.dom_exception_slots(c.this)?;
    let units = agent.string_units(name).unwrap_or_default();
    Ok(Value::int(i32::from(legacy_code(
        &String::from_utf16_lossy(&units),
    ))))
}

/// The base64 alphabet's value of `u`, if it is in it.
fn sextet(u: u16) -> Option<u32> {
    Some(match u {
        0x41..=0x5a => u32::from(u - 0x41),
        0x61..=0x7a => u32::from(u - 0x61) + 26,
        0x30..=0x39 => u32::from(u - 0x30) + 52,
        0x2b => 62,
        0x2f => 63,
        _ => return None,
    })
}

/// The forgiving-base64 decode (WHATWG Infra section 4.7): ASCII
/// whitespace dropped, one or two `=` at the end allowed where the
/// length is a multiple of four; the bytes, or `None` for a failure.
fn forgiving_decode(s: &[u16]) -> Option<Vec<u8>> {
    let mut data: Vec<u16> = s
        .iter()
        .copied()
        .filter(|&u| !matches!(u, 0x09 | 0x0a | 0x0c | 0x0d | 0x20))
        .collect();
    if data.len() % 4 == 0 && data.last() == Some(&0x3d) {
        data.pop();
        if data.last() == Some(&0x3d) {
            data.pop();
        }
    }
    if data.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for u in data {
        buffer = buffer << 6 | sextet(u)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// `atob(data)`: `data` decoded as forgiving base64, a byte to a code
/// unit; an `InvalidCharacterError` for what is not base64.
fn atob(agent: &mut Agent, c: Call) -> Res<Value> {
    let iface = agent.global_interface();
    if c.argc == 0 {
        return Err(agent.type_error(format!(
            "Failed to execute 'atob' on '{iface}': 1 argument required, but only 0 present."
        )));
    }
    let s = agent.text_units(agent.arg(c, 0))?;
    match forgiving_decode(&s) {
        Some(bytes) => {
            let units: Vec<u16> = bytes.into_iter().map(u16::from).collect();
            agent.new_string_units(&units)
        }
        None => Err(agent.throw_dom_exception(
            "InvalidCharacterError",
            &format!(
                "Failed to execute 'atob' on '{iface}': The string to be decoded is not correctly encoded."
            ),
        )),
    }
}

/// `btoa(data)`: `data`'s code units as bytes, base64-encoded; an
/// `InvalidCharacterError` for a unit past Latin-1.
fn btoa(agent: &mut Agent, c: Call) -> Res<Value> {
    let iface = agent.global_interface();
    if c.argc == 0 {
        return Err(agent.type_error(format!(
            "Failed to execute 'btoa' on '{iface}': 1 argument required, but only 0 present."
        )));
    }
    let s = agent.text_units(agent.arg(c, 0))?;
    if s.iter().any(|&u| u > 0xff) {
        return Err(agent.throw_dom_exception(
            "InvalidCharacterError",
            &format!(
                "Failed to execute 'btoa' on '{iface}': The string to be encoded contains characters outside of the Latin1 range."
            ),
        ));
    }
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(s.len().div_ceil(3) * 4);
    for chunk in s.chunks(3) {
        let b = [
            chunk.first().copied().unwrap_or(0),
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for (k, shift) in [18u32, 12, 6, 0].into_iter().enumerate() {
            if k <= chunk.len() {
                let digit = ALPHABET.get((n >> shift & 63) as usize).copied();
                out.push(u16::from(digit.unwrap_or(b'A')));
            } else {
                out.push(u16::from(b'='));
            }
        }
    }
    agent.new_string_units(&out)
}
