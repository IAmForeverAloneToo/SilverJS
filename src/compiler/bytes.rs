//! A compiled unit as bytes and back (J5.7b): what an embedder keeps of
//! its bindings compiled, to run them without compiling them again. The
//! bytes are a trust boundary, read only through [`unit_from_bytes`],
//! which decodes every field within the bytes given (no length is taken
//! on trust: each is checked against what is left before anything is
//! made for it) and then holds the unit to [`CompiledUnit::validate`],
//! refusing it whole at the first fault. No checksum: a unit is refused
//! by what it is, not by how it was carried.

use super::{
    CompiledUnit, Constant, FunctionCode, FunctionKind, GlobalDecl, Handler, ModuleInfo, Position,
    ScopeInfo,
};

/// The bytes' first four.
const MAGIC: &[u8; 4] = b"SJSU";
/// The format's version: bumped whenever the layout of the bytes or the
/// meaning of the bytecode changes, so that bytes of another build are
/// refused rather than misread.
pub const FORMAT: u32 = 1;

/// The compiler and interpreter this build is: its version and a hash of
/// every source file of the crate (`build.rs`). Bytes carry the stamp of
/// the build that wrote them and are refused by any other, so that a
/// unit is only ever run by the code that compiled it.
pub const STAMP: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    "/",
    env!("SILVERJS_SOURCE_STAMP")
);

/// `unit` as bytes.
pub fn unit_to_bytes(unit: &CompiledUnit) -> Vec<u8> {
    let mut w = Writer(Vec::with_capacity(unit.source.len() * 2));
    w.0.extend_from_slice(MAGIC);
    w.u32(FORMAT);
    w.bytes(STAMP.as_bytes());
    w.u32(len(unit.functions.len()));
    for f in &unit.functions {
        w.units(&f.name);
        w.u8(kind_code(f.kind));
        w.bool(f.strict);
        w.u32(f.length);
        w.u32(f.param_count);
        w.u32(f.register_count);
        w.bytes(&f.code);
        w.u32(len(f.constants.len()));
        for c in &f.constants {
            match c {
                Constant::Number(n) => {
                    w.u8(0);
                    w.0.extend_from_slice(&n.to_bits().to_le_bytes());
                }
                Constant::String(s) => {
                    w.u8(1);
                    w.units(s);
                }
                Constant::BigInt { radix, digits } => {
                    w.u8(2);
                    w.u32(*radix);
                    w.bytes(digits.as_bytes());
                }
                Constant::Template { cooked, raw } => {
                    w.u8(3);
                    w.u32(len(cooked.len()));
                    for part in cooked.iter() {
                        match part {
                            Some(s) => {
                                w.bool(true);
                                w.units(s);
                            }
                            None => w.bool(false),
                        }
                    }
                    w.u32(len(raw.len()));
                    for part in raw.iter() {
                        w.units(part);
                    }
                }
            }
        }
        w.u32(len(f.handlers.len()));
        for h in &f.handlers {
            w.u32(h.start);
            w.u32(h.end);
            w.u32(h.target);
            w.option(h.context);
        }
        w.u32(len(f.positions.len()));
        for p in &f.positions {
            w.u32(p.pc);
            w.u32(p.start);
            w.u32(p.end);
            w.u32(p.at);
        }
        w.u32(f.ic_slots);
        w.u32(f.span.0);
        w.u32(f.span.1);
        w.u32(len(f.mapped.len()));
        for m in &f.mapped {
            w.u32(*m);
        }
    }
    w.u32(len(unit.scopes.len()));
    for s in &unit.scopes {
        w.u32(len(s.names.len()));
        for n in &s.names {
            w.units(n);
        }
        w.u32(len(s.lexical.len()));
        for l in &s.lexical {
            w.bool(*l);
        }
        w.bytes(&s.constant);
    }
    w.u32(len(unit.globals.len()));
    for g in &unit.globals {
        match g {
            GlobalDecl::Var(n) => {
                w.u8(0);
                w.units(n);
            }
            GlobalDecl::Function(n, f) => {
                w.u8(1);
                w.units(n);
                w.u32(*f);
            }
            GlobalDecl::Let(n) => {
                w.u8(2);
                w.units(n);
            }
            GlobalDecl::Const(n) => {
                w.u8(3);
                w.units(n);
            }
        }
    }
    w.bytes(unit.source.as_bytes());
    w.bool(unit.eval);
    w.option(unit.stand_ins);
    match &unit.module {
        Some(m) => {
            w.bool(true);
            module_to(&mut w, m);
        }
        None => w.bool(false),
    }
    w.bool(unit.native_text);
    w.0
}

fn module_to(w: &mut Writer, m: &ModuleInfo) {
    w.u32(m.scope);
    w.u32(len(m.requests.len()));
    for (specifier, attributes) in &m.requests {
        w.units(specifier);
        w.u32(len(attributes.len()));
        for (k, v) in attributes {
            w.units(k);
            w.units(v);
        }
    }
    w.u32(len(m.imports.len()));
    for (request, name, slot) in &m.imports {
        w.u32(*request);
        w.option_units(name.as_deref());
        w.u32(*slot);
    }
    w.u32(len(m.local_exports.len()));
    for (name, slot) in &m.local_exports {
        w.units(name);
        w.u32(*slot);
    }
    w.u32(len(m.indirect_exports.len()));
    for (name, request, imported) in &m.indirect_exports {
        w.units(name);
        w.u32(*request);
        w.option_units(imported.as_deref());
    }
    w.u32(len(m.star_exports.len()));
    for r in &m.star_exports {
        w.u32(*r);
    }
    w.u32(len(m.functions.len()));
    for (slot, f) in &m.functions {
        w.u32(*slot);
        w.u32(*f);
    }
    w.bool(m.has_tla);
}

/// The unit `bytes` hold, or why they are refused: bytes of another
/// format, bytes that end early or run on, a field out of its range, or a
/// unit [`CompiledUnit::validate`] refuses.
pub fn unit_from_bytes(bytes: &[u8]) -> Result<CompiledUnit, String> {
    let mut r = Reader { bytes, at: 0 };
    if r.take(4)? != MAGIC {
        return Err("not a compiled unit".into());
    }
    let format = r.u32()?;
    if format != FORMAT {
        return Err(format!("format {format}, not {FORMAT}"));
    }
    if r.bytes()? != STAMP.as_bytes() {
        return Err("compiled by another build of SilverJS".into());
    }
    let count = r.count(32)?;
    let mut functions = Vec::with_capacity(count);
    for _ in 0..count {
        let name = r.units()?;
        let kind = kind_of(r.u8()?)?;
        let strict = r.bool()?;
        let length = r.u32()?;
        let param_count = r.u32()?;
        let register_count = r.u32()?;
        let code = r.bytes()?.to_vec();
        let n = r.count(1)?;
        let mut constants = Vec::with_capacity(n);
        for _ in 0..n {
            constants.push(match r.u8()? {
                0 => {
                    let mut eight = [0u8; 8];
                    eight.copy_from_slice(r.take(8)?);
                    Constant::Number(f64::from_bits(u64::from_le_bytes(eight)))
                }
                1 => Constant::String(r.units()?),
                2 => {
                    let radix = r.u32()?;
                    if !matches!(radix, 2 | 8 | 10 | 16) {
                        return Err(format!("a BigInt of radix {radix}"));
                    }
                    let digits = r.text()?;
                    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                        return Err("a BigInt's digits".into());
                    }
                    Constant::BigInt {
                        radix,
                        digits: digits.into(),
                    }
                }
                3 => {
                    let parts = r.count(1)?;
                    let mut cooked = Vec::with_capacity(parts);
                    for _ in 0..parts {
                        cooked.push(if r.bool()? { Some(r.units()?) } else { None });
                    }
                    let raws = r.count(4)?;
                    if raws != parts {
                        return Err("a template's parts".into());
                    }
                    let mut raw = Vec::with_capacity(raws);
                    for _ in 0..raws {
                        raw.push(r.units()?);
                    }
                    Constant::Template {
                        cooked: cooked.into(),
                        raw: raw.into(),
                    }
                }
                other => return Err(format!("a constant of kind {other}")),
            });
        }
        let n = r.count(13)?;
        let mut handlers = Vec::with_capacity(n);
        for _ in 0..n {
            handlers.push(Handler {
                start: r.u32()?,
                end: r.u32()?,
                target: r.u32()?,
                context: r.option()?,
            });
        }
        let n = r.count(16)?;
        let mut positions = Vec::with_capacity(n);
        for _ in 0..n {
            positions.push(Position {
                pc: r.u32()?,
                start: r.u32()?,
                end: r.u32()?,
                at: r.u32()?,
            });
        }
        let ic_slots = r.u32()?;
        let span = (r.u32()?, r.u32()?);
        let n = r.count(4)?;
        let mut mapped = Vec::with_capacity(n);
        for _ in 0..n {
            mapped.push(r.u32()?);
        }
        functions.push(FunctionCode {
            name,
            kind,
            strict,
            length,
            param_count,
            register_count,
            code,
            constants,
            handlers,
            positions,
            ic_slots,
            span,
            mapped,
        });
    }
    let n = r.count(12)?;
    let mut scopes = Vec::with_capacity(n);
    for _ in 0..n {
        let names_n = r.count(4)?;
        let mut names = Vec::with_capacity(names_n);
        for _ in 0..names_n {
            names.push(r.units()?);
        }
        let lexical_n = r.count(1)?;
        let mut lexical = Vec::with_capacity(lexical_n);
        for _ in 0..lexical_n {
            lexical.push(r.bool()?);
        }
        let constant = r.bytes()?.to_vec();
        scopes.push(ScopeInfo {
            names,
            lexical,
            constant,
        });
    }
    let n = r.count(5)?;
    let mut globals = Vec::with_capacity(n);
    for _ in 0..n {
        globals.push(match r.u8()? {
            0 => GlobalDecl::Var(r.units()?),
            1 => {
                let name = r.units()?;
                GlobalDecl::Function(name, r.u32()?)
            }
            2 => GlobalDecl::Let(r.units()?),
            3 => GlobalDecl::Const(r.units()?),
            other => return Err(format!("a global declaration of kind {other}")),
        });
    }
    let source = r.text()?.into();
    let eval = r.bool()?;
    let stand_ins = r.option()?;
    let module = if r.bool()? {
        Some(module_from(&mut r)?)
    } else {
        None
    };
    let native_text = r.bool()?;
    if r.at != bytes.len() {
        return Err("bytes past the unit".into());
    }
    let unit = CompiledUnit {
        functions,
        scopes,
        globals,
        source,
        eval,
        stand_ins,
        module,
        native_text,
    };
    unit.validate()?;
    Ok(unit)
}

fn module_from(r: &mut Reader<'_>) -> Result<ModuleInfo, String> {
    let scope = r.u32()?;
    let n = r.count(8)?;
    let mut requests = Vec::with_capacity(n);
    for _ in 0..n {
        let specifier = r.units()?;
        let a = r.count(8)?;
        let mut attributes = Vec::with_capacity(a);
        for _ in 0..a {
            attributes.push((r.units()?, r.units()?));
        }
        requests.push((specifier, attributes));
    }
    let n = r.count(9)?;
    let mut imports = Vec::with_capacity(n);
    for _ in 0..n {
        imports.push((r.u32()?, r.option_units()?, r.u32()?));
    }
    let n = r.count(8)?;
    let mut local_exports = Vec::with_capacity(n);
    for _ in 0..n {
        local_exports.push((r.units()?, r.u32()?));
    }
    let n = r.count(9)?;
    let mut indirect_exports = Vec::with_capacity(n);
    for _ in 0..n {
        indirect_exports.push((r.units()?, r.u32()?, r.option_units()?));
    }
    let n = r.count(4)?;
    let mut star_exports = Vec::with_capacity(n);
    for _ in 0..n {
        star_exports.push(r.u32()?);
    }
    let n = r.count(8)?;
    let mut functions = Vec::with_capacity(n);
    for _ in 0..n {
        functions.push((r.u32()?, r.u32()?));
    }
    Ok(ModuleInfo {
        scope,
        requests,
        imports,
        local_exports,
        indirect_exports,
        star_exports,
        functions,
        has_tla: r.bool()?,
    })
}

fn len(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn kind_code(kind: FunctionKind) -> u8 {
    match kind {
        FunctionKind::Script => 0,
        FunctionKind::Normal => 1,
        FunctionKind::Arrow => 2,
        FunctionKind::Method => 3,
        FunctionKind::Generator => 4,
        FunctionKind::ClassConstructor => 5,
        FunctionKind::DerivedConstructor => 6,
        FunctionKind::Async => 7,
        FunctionKind::AsyncGenerator => 8,
        FunctionKind::Initializer => 9,
    }
}

fn kind_of(code: u8) -> Result<FunctionKind, String> {
    Ok(match code {
        0 => FunctionKind::Script,
        1 => FunctionKind::Normal,
        2 => FunctionKind::Arrow,
        3 => FunctionKind::Method,
        4 => FunctionKind::Generator,
        5 => FunctionKind::ClassConstructor,
        6 => FunctionKind::DerivedConstructor,
        7 => FunctionKind::Async,
        8 => FunctionKind::AsyncGenerator,
        9 => FunctionKind::Initializer,
        other => return Err(format!("a function of kind {other}")),
    })
}

struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }

    fn bool(&mut self, v: bool) {
        self.0.push(u8::from(v));
    }

    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn option(&mut self, v: Option<u32>) {
        match v {
            Some(v) => {
                self.bool(true);
                self.u32(v);
            }
            None => self.bool(false),
        }
    }

    fn bytes(&mut self, v: &[u8]) {
        self.u32(len(v.len()));
        self.0.extend_from_slice(v);
    }

    fn units(&mut self, v: &[u16]) {
        self.u32(len(v.len()));
        for u in v {
            self.0.extend_from_slice(&u.to_le_bytes());
        }
    }

    fn option_units(&mut self, v: Option<&[u16]>) {
        match v {
            Some(v) => {
                self.bool(true);
                self.units(v);
            }
            None => self.bool(false),
        }
    }
}

/// The bytes, read from the front, every read checked against what is
/// left.
struct Reader<'b> {
    bytes: &'b [u8],
    at: usize,
}

impl<'b> Reader<'b> {
    fn take(&mut self, n: usize) -> Result<&'b [u8], String> {
        let end = self.at.checked_add(n).ok_or("the bytes end early")?;
        let taken = self.bytes.get(self.at..end).ok_or("the bytes end early")?;
        self.at = end;
        Ok(taken)
    }

    fn u8(&mut self) -> Result<u8, String> {
        let mut one = [0u8; 1];
        one.copy_from_slice(self.take(1)?);
        Ok(one[0])
    }

    fn bool(&mut self) -> Result<bool, String> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(format!("a flag of {other}")),
        }
    }

    fn u32(&mut self) -> Result<u32, String> {
        let mut four = [0u8; 4];
        four.copy_from_slice(self.take(4)?);
        Ok(u32::from_le_bytes(four))
    }

    /// A count of things each at least `each` bytes long: refused if the
    /// bytes left cannot hold them, before anything is made for them.
    fn count(&mut self, each: usize) -> Result<usize, String> {
        let n = self.u32()? as usize;
        let left = self.bytes.len().saturating_sub(self.at);
        if n.checked_mul(each.max(1)).is_none_or(|need| need > left) {
            return Err(format!("a count of {n} past the bytes"));
        }
        Ok(n)
    }

    fn option(&mut self) -> Result<Option<u32>, String> {
        Ok(if self.bool()? {
            Some(self.u32()?)
        } else {
            None
        })
    }

    fn bytes(&mut self) -> Result<&'b [u8], String> {
        let n = self.count(1)?;
        self.take(n)
    }

    fn text(&mut self) -> Result<&'b str, String> {
        std::str::from_utf8(self.bytes()?).map_err(|_| "text that is not UTF-8".to_owned())
    }

    fn units(&mut self) -> Result<Box<[u16]>, String> {
        let n = self.count(2)?;
        let raw = self.take(n * 2)?;
        Ok(raw
            .chunks_exact(2)
            .map(|pair| {
                let mut two = [0u8; 2];
                two.copy_from_slice(pair);
                u16::from_le_bytes(two)
            })
            .collect())
    }

    fn option_units(&mut self) -> Result<Option<Box<[u16]>>, String> {
        Ok(if self.bool()? {
            Some(self.units()?)
        } else {
            None
        })
    }
}
