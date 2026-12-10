//! Objects given, redefining and losing properties, frozen, made
//! inextensible and given other prototypes, at random, checked against
//! a model (J6a's target, docs/j6.md): the bytes are a list of
//! operations over four objects, run as one script, whose value is each
//! object's own keys in order with their attributes and values, whether
//! it is extensible and its prototype; the model, written here without
//! the engine, must come to the same text. Shapes, their transitions and
//! dictionary mode are what the operations exercise: few keys shared by
//! the objects, a run of seventy past the shaped limit, deletes of a
//! property that is not the last, attributes changed, and collections
//! (`gc()`) between.

#![no_main]

#[path = "deadline.rs"]
mod deadline;

use libfuzzer_sys::fuzz_target;
use silverjs::agent::{Agent, AgentOptions, Outcome, PropertyDescriptor, Scope};
use silverjs::{JsResult, Thrown};

const OBJECTS: usize = 4;
/// The keys the operations name: two indices, eight names, two symbols.
const KEYS: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Key {
    Index(u32),
    Name(u32),
    /// The run of seventy names, `m0` to `m69`.
    Run(u32),
    Symbol(u32),
}

impl Key {
    fn of(byte: u8) -> Key {
        match usize::from(byte) % KEYS {
            i @ 0..=1 => Key::Index(i as u32),
            i @ 2..=9 => Key::Name(i as u32 - 2),
            i => Key::Symbol(i as u32 - 10),
        }
    }

    /// The key in the script.
    fn script(self) -> String {
        match self {
            Key::Index(i) => format!("{i}"),
            Key::Name(i) => format!("'k{i}'"),
            Key::Run(i) => format!("'m{i}'"),
            Key::Symbol(i) => format!("s{i}"),
        }
    }

    /// The key as the script's dump writes it (`String(key)`).
    fn text(self) -> String {
        match self {
            Key::Index(i) => format!("{i}"),
            Key::Name(i) => format!("k{i}"),
            Key::Run(i) => format!("m{i}"),
            Key::Symbol(i) => format!("Symbol(s{i})"),
        }
    }

    /// Where it falls in [[OwnPropertyKeys]]: indices ascending first,
    /// then names, then symbols, those two in the order added.
    fn class(self) -> u8 {
        match self {
            Key::Index(_) => 0,
            Key::Name(_) | Key::Run(_) => 1,
            Key::Symbol(_) => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Prop {
    Data {
        value: u32,
        writable: bool,
        enumerable: bool,
        configurable: bool,
    },
    /// A getter alone.
    Accessor {
        enumerable: bool,
        configurable: bool,
    },
}

impl Prop {
    fn configurable(self) -> bool {
        match self {
            Prop::Data { configurable, .. } | Prop::Accessor { configurable, .. } => configurable,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Model {
    props: Vec<(Key, Prop)>,
    inextensible: bool,
    /// Another object's index; none: `Object.prototype`.
    proto: Option<usize>,
}

impl Model {
    fn find(&self, key: Key) -> Option<Prop> {
        self.props.iter().find(|(k, _)| *k == key).map(|&(_, p)| p)
    }

    fn put(&mut self, key: Key, prop: Prop) {
        match self.props.iter_mut().find(|(k, _)| *k == key) {
            Some(entry) => entry.1 = prop,
            None => self.props.push((key, prop)),
        }
    }

    fn dump(&self) -> String {
        let mut keys: Vec<(Key, Prop)> = self.props.clone();
        // A stable sort: names and symbols keep the order they came in.
        keys.sort_by_key(|&(k, _)| match k {
            Key::Index(i) => (0, i),
            other => (other.class(), 0),
        });
        let mut out: Vec<String> = keys
            .iter()
            .map(|&(k, p)| {
                let what = match p {
                    Prop::Data {
                        value,
                        writable,
                        enumerable,
                        configurable,
                    } => format!(
                        "v{value}{}{}{}",
                        if writable { "w" } else { "" },
                        if enumerable { "e" } else { "" },
                        if configurable { "c" } else { "" }
                    ),
                    Prop::Accessor {
                        enumerable,
                        configurable,
                    } => format!(
                        "a{}{}",
                        if enumerable { "e" } else { "" },
                        if configurable { "c" } else { "" }
                    ),
                };
                format!("{}:{what}", k.text())
            })
            .collect();
        out.push(format!("x{}", u8::from(!self.inextensible)));
        out.push(format!("p{}", self.proto.map_or(-1, |p| p as i64)));
        out.join(",")
    }
}

/// `objects[o]`'s [[Set]] of `key` to `value` (sloppy: a refusal is
/// silent), along its prototypes.
fn assign(objects: &mut [Model], o: usize, key: Key, value: u32) {
    let mut at = Some(o);
    let mut found = None;
    while let Some(i) = at {
        if let Some(p) = objects[i].find(key) {
            found = Some((i, p));
            break;
        }
        at = objects[i].proto;
    }
    match found {
        Some((i, Prop::Data { writable: true, .. })) if i == o => {
            if let Some(entry) = objects[o].props.iter_mut().find(|(k, _)| *k == key)
                && let Prop::Data { value: v, .. } = &mut entry.1
            {
                *v = value;
            }
        }
        Some((
            _,
            Prop::Data {
                writable: false, ..
            }
            | Prop::Accessor { .. },
        )) => {}
        _ => {
            if !objects[o].inextensible {
                objects[o].put(
                    key,
                    Prop::Data {
                        value,
                        writable: true,
                        enumerable: true,
                        configurable: true,
                    },
                );
            }
        }
    }
}

/// `Object.defineProperty(objects[o], key, prop)`, configurable always,
/// where the current property allows it; false where it throws.
fn define(objects: &mut [Model], o: usize, key: Key, prop: Prop) -> bool {
    match objects[o].find(key) {
        Some(current) if !current.configurable() => false,
        Some(_) => {
            objects[o].put(key, prop);
            true
        }
        None if objects[o].inextensible => false,
        None => {
            objects[o].put(key, prop);
            true
        }
    }
}

/// The script and the model's text for `data`.
fn program(data: &[u8]) -> (String, String) {
    let mut js = String::from(
        "var s0 = Symbol('s0'), s1 = Symbol('s1');\n\
         var o = [{}, {}, {}, {}];\n",
    );
    let mut objects = vec![Model::default(); OBJECTS];
    for (n, op) in data.chunks_exact(3).enumerate().take(400) {
        let (code, which, arg) = (op[0], usize::from(op[1]) % OBJECTS, op[2]);
        let key = Key::of(arg);
        let k = key.script();
        let value = n as u32;
        match code % 12 {
            0..=3 => {
                js.push_str(&format!("o[{which}][{k}] = {value};\n"));
                assign(&mut objects, which, key, value);
            }
            4 | 5 => {
                let (writable, enumerable) = (code & 0x10 != 0, code & 0x20 != 0);
                js.push_str(&format!(
                    "try {{ Object.defineProperty(o[{which}], {k}, {{ value: {value}, \
                     writable: {writable}, enumerable: {enumerable}, configurable: true }}); }} \
                     catch (e) {{}}\n"
                ));
                let prop = Prop::Data {
                    value,
                    writable,
                    enumerable,
                    configurable: true,
                };
                define(&mut objects, which, key, prop);
            }
            6 => {
                let enumerable = code & 0x20 != 0;
                js.push_str(&format!(
                    "try {{ Object.defineProperty(o[{which}], {k}, {{ get() {{ return 1; }}, \
                     enumerable: {enumerable}, configurable: true }}); }} catch (e) {{}}\n"
                ));
                let prop = Prop::Accessor {
                    enumerable,
                    configurable: true,
                };
                define(&mut objects, which, key, prop);
            }
            7 | 8 => {
                js.push_str(&format!("delete o[{which}][{k}];\n"));
                let m = &mut objects[which];
                if m.find(key).is_some_and(Prop::configurable) {
                    m.props.retain(|(k, _)| *k != key);
                }
            }
            9 => {
                // Another object, or Object.prototype (arg's top bit).
                let to = usize::from(arg >> 1) % OBJECTS;
                let target = (arg & 1 == 0).then_some(to);
                let p = target.map_or("Object.prototype".to_owned(), |t| format!("o[{t}]"));
                js.push_str(&format!(
                    "try {{ Object.setPrototypeOf(o[{which}], {p}); }} catch (e) {{}}\n"
                ));
                let m = &objects[which];
                if m.proto != target && !m.inextensible {
                    // A cycle is refused.
                    let mut at = target;
                    let mut cycle = false;
                    while let Some(i) = at {
                        if i == which {
                            cycle = true;
                            break;
                        }
                        at = objects[i].proto;
                    }
                    if !cycle {
                        objects[which].proto = target;
                    }
                }
            }
            10 => match arg % 3 {
                0 => {
                    js.push_str(&format!("Object.preventExtensions(o[{which}]);\n"));
                    objects[which].inextensible = true;
                }
                1 => {
                    js.push_str(&format!("Object.freeze(o[{which}]);\n"));
                    let m = &mut objects[which];
                    m.inextensible = true;
                    for (_, p) in &mut m.props {
                        *p = match *p {
                            Prop::Data {
                                value, enumerable, ..
                            } => Prop::Data {
                                value,
                                writable: false,
                                enumerable,
                                configurable: false,
                            },
                            Prop::Accessor { enumerable, .. } => Prop::Accessor {
                                enumerable,
                                configurable: false,
                            },
                        };
                    }
                }
                _ => {
                    js.push_str("gc();\n");
                }
            },
            _ => {
                // Seventy names at once, past the shaped limit.
                js.push_str(&format!(
                    "for (var i = 0; i < 70; i++) o[{which}]['m' + i] = i;\n"
                ));
                for i in 0..70u32 {
                    assign(&mut objects, which, Key::Run(i), i);
                }
            }
        }
    }
    js.push_str(
        "o.map(function (x) {\n\
           var keys = Reflect.ownKeys(x).map(function (k) {\n\
             var d = Object.getOwnPropertyDescriptor(x, k);\n\
             var what = 'value' in d ? 'v' + d.value + (d.writable ? 'w' : '') : 'a';\n\
             return String(k) + ':' + what + (d.enumerable ? 'e' : '') + (d.configurable ? 'c' : '');\n\
           });\n\
           keys.push('x' + (Object.isExtensible(x) ? 1 : 0));\n\
           keys.push('p' + o.indexOf(Object.getPrototypeOf(x)));\n\
           return keys.join(',');\n\
         }).join('\\n');\n",
    );
    let model = objects
        .iter()
        .map(Model::dump)
        .collect::<Vec<_>>()
        .join("\n");
    (js, model)
}

/// `gc` on the global object.
fn install<'s>(scope: &mut Scope<'s>) -> JsResult<'s, ()> {
    let Ok(global) = scope.global_object() else {
        return Err(Thrown::Terminated);
    };
    let gc = scope.native_function("gc", 0, |scope, _, _| {
        scope.collect();
        Ok(scope.undefined())
    })?;
    let key = scope.key("gc");
    scope.define_property(global, key, PropertyDescriptor::data(gc));
    Ok(())
}

fuzz_target!(|data: &[u8]| {
    deadline::begin();
    let (js, model) = program(data);
    let mut agent = Agent::new(AgentOptions::default());
    let got = deadline::watch(&mut agent, u32::MAX, |agent| {
        agent.scope(|scope| {
            if install(scope).is_err() {
                return "no host".to_owned();
            }
            match scope.run_script(&js) {
                Ok(Outcome::Value(v)) => {
                    scope.to_text(v).unwrap_or_else(|_| "(ToString)".to_owned())
                }
                Ok(Outcome::Threw(v)) => {
                    let text = scope.to_text(v).unwrap_or_else(|_| "(ToString)".to_owned());
                    format!("threw {text}")
                }
                Ok(Outcome::Terminated) => "terminated".to_owned(),
                Err(e) => format!("did not compile: {e}"),
            }
        })
    });
    let Some(got) = got.in_time() else {
        return;
    };
    assert_eq!(got, model, "the objects differ from their model:\n{js}");
});
