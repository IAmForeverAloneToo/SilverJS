//! Binary data's storage (ECMA-262 sections 25.1 and 10.4.5): the bytes
//! an `ArrayBuffer` holds, an internal cell its object names in its first
//! internal slot, and the element types its typed arrays read them as.
//!
//! A typed array's internal slots are its buffer (an object), its element
//! type, its byte offset and its length: a number, or undefined for one
//! that tracks a resizable buffer's length. Its integer-indexed exotic
//! behaviour (section 10.4.5) is the heap's here, for the keys that are
//! canonical numeric strings; what needs script (converting an object
//! written to an element) the agent does.
//!
//! An `ArrayBuffer`'s bytes are SilverJS's own or an embedder's
//! [`ExternalStore`] (J5.6a): a wasm memory's, which typed arrays read
//! and write in place, lent for each access.

use std::rc::Rc;

use crate::heap::{Heap, InternalCell};
use crate::object::ObjectKind;
use crate::string::PropertyKey;
use crate::value::{RefKind, Value};

/// Bytes an embedder keeps for an `ArrayBuffer` (J5.6a), such as a
/// WebAssembly memory's: the buffer reads and writes them where they
/// are, lent for each access, never copied. The buffer's length is fixed
/// when it is made; the embedder detaches it when its bytes move or
/// grow, as WebAssembly's `grow` does, and a script cannot detach it.
pub trait ExternalStore {
    /// Lends the bytes to `f`, to read or write, while no script runs.
    /// A store that cannot lend them now (its owner busy with them) does
    /// not call `f`: the access reads nothing and writes nothing, as for
    /// bytes out of bounds.
    fn lend(&self, f: &mut dyn FnMut(&mut [u8]));
}

/// Where a buffer's bytes are.
#[derive(Clone)]
enum Data {
    Own(Vec<u8>),
    /// An embedder's, of this many bytes from their start.
    External(Rc<dyn ExternalStore>, usize),
}

impl Default for Data {
    fn default() -> Self {
        Data::Own(Vec::new())
    }
}

/// An `ArrayBuffer`'s data block, or a `SharedArrayBuffer`'s.
#[derive(Clone, Default)]
pub(crate) struct Buffer {
    data: Data,
    /// A resizable buffer's `maxByteLength`.
    pub max: Option<usize>,
    pub detached: bool,
}

impl std::fmt::Debug for Buffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Buffer")
            .field("len", &self.len())
            .field("external", &self.is_external())
            .field("max", &self.max)
            .field("detached", &self.detached)
            .finish()
    }
}

impl Buffer {
    /// A buffer of SilverJS's own over `bytes`.
    pub(crate) fn own(bytes: Vec<u8>, max: Option<usize>) -> Buffer {
        Buffer {
            data: Data::Own(bytes),
            max,
            detached: false,
        }
    }

    /// A fixed-length buffer over the first `len` bytes of an embedder's
    /// store.
    pub(crate) fn external(store: Rc<dyn ExternalStore>, len: usize) -> Buffer {
        Buffer {
            data: Data::External(store, len),
            max: None,
            detached: false,
        }
    }

    /// Its byte length.
    pub(crate) fn len(&self) -> usize {
        match &self.data {
            Data::Own(bytes) => bytes.len(),
            Data::External(_, len) => *len,
        }
    }

    /// Whether its bytes are an embedder's.
    pub(crate) fn is_external(&self) -> bool {
        matches!(self.data, Data::External(..))
    }

    /// The bytes of SilverJS's own it holds, which the heap counts.
    pub(crate) fn capacity(&self) -> usize {
        match &self.data {
            Data::Own(bytes) => bytes.capacity(),
            Data::External(..) => 0,
        }
    }

    /// `f` given its bytes to read; `None` when an embedder's store did
    /// not lend them.
    pub(crate) fn read<R>(&self, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        match &self.data {
            Data::Own(bytes) => Some(f(bytes)),
            Data::External(store, len) => lent(store.as_ref(), *len, |b| f(b)),
        }
    }

    /// `f` given its bytes to write; `None` when an embedder's store did
    /// not lend them.
    pub(crate) fn write<R>(&mut self, f: impl FnOnce(&mut [u8]) -> R) -> Option<R> {
        match &mut self.data {
            Data::Own(bytes) => Some(f(bytes)),
            Data::External(store, len) => lent(store.as_ref(), *len, f),
        }
    }

    /// Its bytes as SilverJS's own, to resize; `None` for an embedder's.
    pub(crate) fn own_bytes(&mut self) -> Option<&mut Vec<u8>> {
        match &mut self.data {
            Data::Own(bytes) => Some(bytes),
            Data::External(..) => None,
        }
    }

    /// DetachArrayBuffer's last steps (section 25.1.3.5): its bytes let
    /// go, an embedder's store with them.
    pub(crate) fn detach(&mut self) {
        self.data = Data::default();
        self.detached = true;
    }
}

/// `f` given the first `len` bytes `store` lends, if it lends that many.
fn lent<R>(store: &dyn ExternalStore, len: usize, f: impl FnOnce(&mut [u8]) -> R) -> Option<R> {
    let mut f = Some(f);
    let mut out = None;
    store.lend(&mut |bytes| {
        if let (Some(f), Some(bytes)) = (f.take(), bytes.get_mut(..len)) {
            out = Some(f(bytes));
        }
    });
    out
}

/// A typed array's element type (section 23.2, table 71), in the order
/// of their constructors on the reference browser's global object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Elem {
    Uint8,
    Int8,
    Uint16,
    Int16,
    Uint32,
    Int32,
    BigUint64,
    BigInt64,
    Uint8Clamped,
    Float32,
    Float64,
    Float16,
}

/// An element's value: a Number, or a BigInt element's 64 bits (its
/// two's complement, as the element type reads it).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Elt {
    Num(f64),
    Big(u64),
}

impl Elem {
    pub(crate) const ALL: [Elem; 12] = [
        Elem::Uint8,
        Elem::Int8,
        Elem::Uint16,
        Elem::Int16,
        Elem::Uint32,
        Elem::Int32,
        Elem::BigUint64,
        Elem::BigInt64,
        Elem::Uint8Clamped,
        Elem::Float32,
        Elem::Float64,
        Elem::Float16,
    ];

    pub(crate) fn from_index(i: usize) -> Option<Elem> {
        Elem::ALL.get(i).copied()
    }

    pub(crate) fn size(self) -> usize {
        match self {
            Elem::Uint8 | Elem::Int8 | Elem::Uint8Clamped => 1,
            Elem::Uint16 | Elem::Int16 | Elem::Float16 => 2,
            Elem::Uint32 | Elem::Int32 | Elem::Float32 => 4,
            Elem::Float64 | Elem::BigUint64 | Elem::BigInt64 => 8,
        }
    }

    /// Whether its content type is BigInt.
    pub(crate) fn is_bigint(self) -> bool {
        matches!(self, Elem::BigUint64 | Elem::BigInt64)
    }

    /// Its constructor's name.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Elem::Uint8 => "Uint8Array",
            Elem::Int8 => "Int8Array",
            Elem::Uint16 => "Uint16Array",
            Elem::Int16 => "Int16Array",
            Elem::Uint32 => "Uint32Array",
            Elem::Int32 => "Int32Array",
            Elem::BigUint64 => "BigUint64Array",
            Elem::BigInt64 => "BigInt64Array",
            Elem::Uint8Clamped => "Uint8ClampedArray",
            Elem::Float32 => "Float32Array",
            Elem::Float64 => "Float64Array",
            Elem::Float16 => "Float16Array",
        }
    }

    /// RawBytesToNumeric (section 25.1.3.16), little-endian.
    pub(crate) fn read(self, b: &[u8]) -> Elt {
        let at = |i: usize| b.get(i).copied().unwrap_or(0);
        let eight = || [at(0), at(1), at(2), at(3), at(4), at(5), at(6), at(7)];
        if self.is_bigint() {
            return Elt::Big(u64::from_le_bytes(eight()));
        }
        Elt::Num(self.read_number(b))
    }

    fn read_number(self, b: &[u8]) -> f64 {
        let at = |i: usize| b.get(i).copied().unwrap_or(0);
        let two = || [at(0), at(1)];
        let four = || [at(0), at(1), at(2), at(3)];
        match self {
            Elem::Uint8 | Elem::Uint8Clamped => f64::from(at(0)),
            Elem::Int8 => f64::from(at(0) as i8),
            Elem::Uint16 => f64::from(u16::from_le_bytes(two())),
            Elem::Int16 => f64::from(i16::from_le_bytes(two())),
            Elem::Uint32 => f64::from(u32::from_le_bytes(four())),
            Elem::Int32 => f64::from(i32::from_le_bytes(four())),
            Elem::Float32 => f64::from(f32::from_le_bytes(four())),
            Elem::Float64 => {
                f64::from_le_bytes([at(0), at(1), at(2), at(3), at(4), at(5), at(6), at(7)])
            }
            Elem::Float16 => f16_to_f64(u16::from_le_bytes(two())),
            // Read as BigInts above.
            Elem::BigUint64 | Elem::BigInt64 => 0.0,
        }
    }

    /// NumericToRawBytes (section 25.1.3.18), little-endian, into `b`.
    /// The value is of the element's content type (its writers convert
    /// it so): a BigInt element given a Number, or the other way about,
    /// takes it as its integer.
    pub(crate) fn write(self, b: &mut [u8], x: Elt) {
        let mut put = |bytes: &[u8]| {
            for (d, s) in b.iter_mut().zip(bytes) {
                *d = *s;
            }
        };
        let n = match x {
            Elt::Num(n) if self.is_bigint() => {
                return put(&(n as i64).to_le_bytes());
            }
            Elt::Big(bits) if self.is_bigint() => return put(&bits.to_le_bytes()),
            Elt::Big(bits) => bits as i64 as f64,
            Elt::Num(n) => n,
        };
        let int = crate::interp::ops::to_int32(n);
        match self {
            Elem::Uint8 | Elem::Int8 => put(&[int as u8]),
            Elem::Uint8Clamped => put(&[clamp_u8(n)]),
            Elem::Uint16 | Elem::Int16 => put(&(int as u16).to_le_bytes()),
            Elem::Uint32 | Elem::Int32 => put(&int.to_le_bytes()),
            Elem::Float32 => put(&(n as f32).to_le_bytes()),
            Elem::Float64 => put(&n.to_le_bytes()),
            Elem::Float16 => put(&f64_to_f16(n).to_le_bytes()),
            Elem::BigUint64 | Elem::BigInt64 => {}
        }
    }
}

/// ToUint8Clamp (section 7.1.12): rounded half to even.
fn clamp_u8(n: f64) -> u8 {
    if n.is_nan() || n <= 0.0 {
        0
    } else if n >= 255.0 {
        255
    } else {
        n.round_ties_even() as u8
    }
}

/// The binary16 nearest `x`, ties to even, rounded once from the double
/// (section 6.1.6.1's roundTiesToEven).
pub(crate) fn f64_to_f16(x: f64) -> u16 {
    let sign = if x.is_sign_negative() { 0x8000 } else { 0 };
    if x.is_nan() {
        return 0x7e00;
    }
    let a = x.abs();
    if a < f64::powi(2.0, -14) {
        // Subnormal (or zero): units of 2^-24; 1024 of them is the
        // smallest normal, whose encoding follows on.
        let m = (a * f64::powi(2.0, 24)).round_ties_even() as u16;
        return sign | m;
    }
    let e = ((a.to_bits() >> 52) as i32) - 1023;
    let m = a / f64::powi(2.0, e);
    let mut frac = ((m - 1.0) * 1024.0).round_ties_even() as u16;
    let mut e16 = e + 15;
    if frac == 1024 {
        frac = 0;
        e16 += 1;
    }
    // From 65520, halfway between the largest finite half and the next
    // power of two, up: infinity.
    if e16 >= 31 {
        return sign | 0x7c00;
    }
    sign | ((e16 as u16) << 10) | frac
}

pub(crate) fn f16_to_f64(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = i32::from((h >> 10) & 0x1f);
    let frac = f64::from(h & 0x3ff);
    sign * match e {
        0 => frac * f64::powi(2.0, -24),
        31 if frac == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1.0 + frac / 1024.0) * f64::powi(2.0, e - 15),
    }
}

/// A typed array's record as its slots give it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct View {
    pub buffer: u32,
    pub elem: Elem,
    pub offset: usize,
    /// Its fixed length, or `None` when it tracks its buffer's.
    pub length: Option<usize>,
}

impl Heap {
    /// The data block buffer object `b` holds.
    pub(crate) fn buffer(&self, b: u32) -> Option<&Buffer> {
        let cell = self.objects.get(b)?;
        let (RefKind::Internal, i) = cell.internal().first()?.as_reference()? else {
            return None;
        };
        match self.internals.get(i)? {
            InternalCell::Buffer(buf) => Some(buf),
            _ => None,
        }
    }

    /// Runs `f` on buffer object `b`'s data block, keeping the heap's
    /// count of its bytes right.
    pub(crate) fn with_buffer<R>(&mut self, b: u32, f: impl FnOnce(&mut Buffer) -> R) -> Option<R> {
        let cell = self.objects.get(b)?;
        let (RefKind::Internal, i) = cell.internal().first()?.as_reference()? else {
            return None;
        };
        let InternalCell::Buffer(buf) = self.internals.get_mut(i)? else {
            return None;
        };
        let before = buf.capacity();
        let r = f(buf);
        let after = buf.capacity();
        self.internals.update_extra(before, after);
        Some(r)
    }

    /// The typed array `o`'s record.
    pub(crate) fn view(&self, o: u32) -> Option<View> {
        let cell = self.objects.get(o)?;
        if cell.kind() != ObjectKind::TypedArray {
            return None;
        }
        let s = cell.internal();
        Some(View {
            buffer: s.first()?.as_object()?,
            elem: Elem::from_index(s.get(1)?.as_int()? as usize)?,
            offset: s.get(2)?.as_number()? as usize,
            length: s.get(3)?.as_number().map(|n| n as usize),
        })
    }

    /// TypedArrayLength of `o` (section 10.4.5.12), `None` when it is out
    /// of bounds (its buffer detached, or shrunk past it).
    pub(crate) fn view_length(&self, o: u32) -> Option<usize> {
        let v = self.view(o)?;
        let buf = self.buffer(v.buffer)?;
        if buf.detached {
            return None;
        }
        let size = buf.len();
        match v.length {
            Some(n) => (v.offset + n * v.elem.size() <= size).then_some(n),
            None => (v.offset <= size).then(|| (size - v.offset) / v.elem.size()),
        }
    }

    /// The index a key names on a typed array (CanonicalNumericIndexString,
    /// section 7.1.21): `Some(Some(i))` for an integer index, `Some(None)`
    /// for another numeric key (`-0`, `1.5`, `-1`, `NaN`), `None` for a
    /// key that is no number.
    pub(crate) fn numeric_key(&self, key: PropertyKey) -> Option<Option<usize>> {
        match key {
            PropertyKey::Index(i) => Some(Some(i as usize)),
            PropertyKey::Symbol(_) => None,
            PropertyKey::Atom(a) => {
                let units = self.atoms.units(a);
                let first = *units.first()?;
                if !(first == u16::from(b'-')
                    || first == u16::from(b'I')
                    || first == u16::from(b'N')
                    || (u16::from(b'0')..=u16::from(b'9')).contains(&first))
                {
                    return None;
                }
                if units == [u16::from(b'-'), u16::from(b'0')] {
                    return Some(None);
                }
                let n = crate::interp::ops::string_to_number(units);
                let back = crate::number::number_to_string(n);
                if !back.encode_utf16().eq(units.iter().copied()) {
                    return None;
                }
                // An integer index past 2^32 - 2 (an atom, not an index).
                let index = (n.fract() == 0.0 && (0.0..9_007_199_254_740_992.0).contains(&n))
                    .then_some(n as usize);
                Some(index)
            }
        }
    }

    /// The element `i` of typed array `o`, if it is a valid integer index
    /// (TypedArrayGetElement, section 10.4.5.15).
    pub(crate) fn view_get(&self, o: u32, i: usize) -> Option<Elt> {
        let len = self.view_length(o)?;
        if i >= len {
            return None;
        }
        let v = self.view(o)?;
        let at = v.offset + i * v.elem.size();
        self.buffer(v.buffer)?
            .read(|bytes| bytes.get(at..at + v.elem.size()).map(|b| v.elem.read(b)))?
    }

    /// Writes `n` to element `i` of typed array `o` if it is a valid
    /// integer index (TypedArraySetElement's last steps).
    pub(crate) fn view_set(&mut self, o: u32, i: usize, n: Elt) {
        let Some(len) = self.view_length(o) else {
            return;
        };
        if i >= len {
            return;
        }
        let Some(v) = self.view(o) else {
            return;
        };
        let at = v.offset + i * v.elem.size();
        if let Some(buf) = self.buffer_mut(v.buffer) {
            buf.write(|bytes| {
                if let Some(bytes) = bytes.get_mut(at..at + v.elem.size()) {
                    v.elem.write(bytes, n);
                }
            });
        }
    }

    fn buffer_mut(&mut self, b: u32) -> Option<&mut Buffer> {
        let cell = self.objects.get(b)?;
        let (RefKind::Internal, i) = cell.internal().first()?.as_reference()? else {
            return None;
        };
        match self.internals.get_mut(i)? {
            InternalCell::Buffer(buf) => Some(buf),
            _ => None,
        }
    }

    /// A value written to an element of typed array `o` converted
    /// without script: ToNumber of a primitive, or a BigInt's low 64 bits
    /// for a BigInt element; `None` for what is the agent's to convert
    /// (or to refuse).
    pub(crate) fn plain_elt(&self, o: u32, v: Value) -> Option<Elt> {
        if self.view(o).is_some_and(|w| w.elem.is_bigint()) {
            let (RefKind::BigInt, i) = v.as_reference()? else {
                return None;
            };
            return Some(Elt::Big(self.bigints.get(i)?.low_u64()));
        }
        self.plain_number(v).map(Elt::Num)
    }

    /// ToNumber of a primitive, which runs no script; `None` for a
    /// symbol or an object, whose conversion is the agent's.
    pub(crate) fn plain_number(&self, v: Value) -> Option<f64> {
        if let Some(n) = v.as_number() {
            return Some(n);
        }
        if v.is_undefined() {
            return Some(f64::NAN);
        }
        if v.is_null() {
            return Some(0.0);
        }
        if let Some(b) = v.as_bool() {
            return Some(if b { 1.0 } else { 0.0 });
        }
        let s = self.strings.get(v.as_string()?)?;
        Some(crate::interp::ops::string_to_number(&s.to_units()))
    }

    /// The element `i` of typed array `o` as a property, if it is valid.
    /// A BigInt element's value is a BigInt the heap cannot make here:
    /// undefined, which the agent's `[[GetOwnProperty]]` replaces.
    pub(crate) fn view_own(&self, o: u32, i: Option<usize>) -> Option<crate::object::OwnProperty> {
        let value = match self.view_get(o, i?)? {
            Elt::Num(n) => Value::number(n),
            Elt::Big(_) => Value::UNDEFINED,
        };
        Some(crate::object::OwnProperty::Data {
            value,
            writable: true,
            enumerable: true,
            configurable: true,
        })
    }

    /// IsValidIntegerIndex (section 10.4.5.14).
    pub(crate) fn view_valid(&self, o: u32, i: Option<usize>) -> bool {
        match (i, self.view_length(o)) {
            (Some(i), Some(len)) => i < len,
            _ => false,
        }
    }
}

impl Heap {
    /// The bytes of typed array `o`'s elements `from..to` (clamped to its
    /// length), copied out.
    pub(crate) fn view_bytes(&self, o: u32, from: usize, to: usize) -> Vec<u8> {
        let (Some(v), Some(len)) = (self.view(o), self.view_length(o)) else {
            return Vec::new();
        };
        let es = v.elem.size();
        let (a, b) = (from.min(len), to.min(len));
        if a >= b {
            return Vec::new();
        }
        self.buffer(v.buffer)
            .and_then(|buf| {
                buf.read(|bytes| {
                    bytes
                        .get(v.offset + a * es..v.offset + b * es)
                        .map(<[u8]>::to_vec)
                })
            })
            .flatten()
            .unwrap_or_default()
    }

    /// Writes `bytes` over typed array `o`'s elements from `at`, as far
    /// as its length goes.
    pub(crate) fn store_view_bytes(&mut self, o: u32, at: usize, bytes: &[u8]) {
        let (Some(v), Some(len)) = (self.view(o), self.view_length(o)) else {
            return;
        };
        let es = v.elem.size();
        let start = v.offset + at * es;
        let end = (start + bytes.len()).min(v.offset + len * es);
        if start >= end {
            return;
        }
        if let Some(buf) = self.buffer_mut(v.buffer) {
            buf.write(|all| {
                if let Some(dst) = all.get_mut(start..end) {
                    dst.copy_from_slice(bytes.get(..end - start).unwrap_or_default());
                }
            });
        }
    }

    /// Copies `count` bytes within buffer object `b` from `from` to `to`,
    /// one at a time, each only where both ends are below `limit`: in the
    /// direction that keeps an overlap right when `keep` (section
    /// 23.2.3.6's loop), else forward (section 23.2.3.27's).
    pub(crate) fn move_bytes(
        &mut self,
        b: u32,
        (from, to): (usize, usize),
        count: usize,
        limit: usize,
        keep: bool,
    ) {
        let Some(buf) = self.buffer_mut(b) else {
            return;
        };
        buf.write(|bytes| {
            let mut step = |f: usize, t: usize| {
                if f < limit
                    && t < limit
                    && let Some(&x) = bytes.get(f)
                    && let Some(d) = bytes.get_mut(t)
                {
                    *d = x;
                }
            };
            if keep && from < to && to < from + count {
                for i in (0..count).rev() {
                    step(from + i, to + i);
                }
            } else {
                for i in 0..count {
                    step(from + i, to + i);
                }
            }
        });
    }
}

/// A `DataView`'s record: its buffer, byte offset and byte length (none
/// when it tracks a resizable buffer's).
#[derive(Debug, Clone, Copy)]
pub(crate) struct DataView {
    pub buffer: u32,
    pub offset: usize,
    pub length: Option<usize>,
}

impl Heap {
    /// Whether `o` is an `ArrayBuffer` or a `SharedArrayBuffer`.
    pub(crate) fn is_buffer(&self, o: u32) -> bool {
        self.objects.get(o).is_some_and(|c| {
            matches!(
                c.kind(),
                ObjectKind::ArrayBuffer | ObjectKind::SharedArrayBuffer
            )
        })
    }

    /// Whether `o` is a `SharedArrayBuffer`.
    pub(crate) fn is_shared(&self, o: u32) -> bool {
        self.objects
            .get(o)
            .is_some_and(|c| c.kind() == ObjectKind::SharedArrayBuffer)
    }

    /// The `DataView` `o`'s record.
    pub(crate) fn data_view(&self, o: u32) -> Option<DataView> {
        let cell = self.objects.get(o)?;
        if cell.kind() != ObjectKind::DataView {
            return None;
        }
        let s = cell.internal();
        Some(DataView {
            buffer: s.first()?.as_object()?,
            offset: s.get(1)?.as_number()? as usize,
            length: s.get(2)?.as_number().map(|n| n as usize),
        })
    }

    /// GetViewByteLength of `DataView` `o` (section 25.3.1.3), `None`
    /// when it is out of bounds (IsViewOutOfBounds, section 25.3.1.4).
    pub(crate) fn data_view_length(&self, o: u32) -> Option<usize> {
        let v = self.data_view(o)?;
        let buf = self.buffer(v.buffer)?;
        if buf.detached {
            return None;
        }
        let size = buf.len();
        let end = match v.length {
            Some(n) => v.offset.checked_add(n)?,
            None => size,
        };
        (v.offset <= size && end <= size).then(|| end - v.offset)
    }

    /// `n` bytes of buffer object `b` from `at`, copied out.
    pub(crate) fn buffer_bytes(&self, b: u32, at: usize, n: usize) -> Option<Vec<u8>> {
        let end = at.checked_add(n)?;
        self.buffer(b)?
            .read(|bytes| bytes.get(at..end).map(<[u8]>::to_vec))?
    }

    /// Writes `bytes` over buffer object `b`'s from `at`, if they fit.
    pub(crate) fn store_buffer_bytes(&mut self, b: u32, at: usize, bytes: &[u8]) {
        let Some(end) = at.checked_add(bytes.len()) else {
            return;
        };
        if let Some(buf) = self.buffer_mut(b) {
            buf.write(|all| {
                if let Some(dst) = all.get_mut(at..end) {
                    dst.copy_from_slice(bytes);
                }
            });
        }
    }
}
