//! `std::binary`: numbers in the formats of files, networks and hardware.

use crate::native::{Native, native, optional};
use crate::operations::type_named;
use crate::value::{Data, Value};

/// The variants of `Format` in their order: the number of bytes, and whether there is a sign.
pub const FORMATS: [(usize, bool); 8] =
    [(1, false), (1, true), (2, false), (2, true), (4, false), (4, true), (8, false), (8, true)];

fn variant(value: &Value) -> usize {
    value.as_tag().expect("the enum has no data").1 as usize
}

/// The second variant of `Order`.
fn is_big(order: &Value) -> bool {
    variant(order) == 1
}

/// The lowest bytes of a word, in this order.
fn put(out: &mut Vec<u8>, word: u64, size: usize, big: bool) {
    let mut bytes = word.to_le_bytes();
    let bytes = &mut bytes[..size];
    if big {
        bytes.reverse();
    }
    out.extend_from_slice(bytes);
}

fn take(bytes: &[u8], big: bool) -> u64 {
    let add = |word: u64, byte: &u8| word << 8 | u64::from(*byte);
    if big { bytes.iter().fold(0, add) } else { bytes.iter().rev().fold(0, add) }
}

/// The int as a word, when it fits.
fn word_of(value: &Value, size: usize, signed: bool) -> Option<u64> {
    let value = value.as_wide()?;
    let bits = 8 * size as u32;
    let (least, most) =
        if signed { (-(1 << (bits - 1)), (1 << (bits - 1)) - 1) } else { (0, (1 << bits) - 1) };
    (least..=most).contains(&value).then_some(value as u64)
}

fn int_of(bytes: &[u8], signed: bool, big: bool) -> Value {
    let word = take(bytes, big);
    if signed {
        let unused = 64 - 8 * bytes.len() as u32;
        Value::int((word << unused) as i64 >> unused)
    } else {
        Value::wide(word.into())
    }
}

fn pack(values: &[Value], format: &Value, big: bool) -> Value {
    let (size, signed) = FORMATS[variant(format)];
    let mut out = Vec::with_capacity(size * values.len());
    for value in values {
        let Some(word) = word_of(value, size, signed) else {
            let error = type_named("std::binary", "RangeError");
            return Value::err(Value::record(error, 0, vec![value.clone(), format.clone()]));
        };
        put(&mut out, word, size, big);
    }
    Value::object(Data::Bytes(out))
}

fn part<'a>(data: &'a [u8], at: &Value, size: usize) -> Option<&'a [u8]> {
    let start = usize::try_from(at.as_small()?).ok()?;
    data.get(start..start.checked_add(size)?)
}

/// The second variant of `FloatFormat` has 8 bytes.
fn float_size(format: &Value) -> usize {
    [4, 8][variant(format)]
}

fn float_bits(value: &Value, size: usize) -> u64 {
    let value = value.as_float().expect("the type checker allows only a float here");
    if size == 4 { u64::from((value as f32).to_bits()) } else { value.to_bits() }
}

fn pack_floats(values: &[Value], size: usize, big: bool) -> Value {
    let mut out = Vec::with_capacity(size * values.len());
    for value in values {
        put(&mut out, float_bits(value, size), size, big);
    }
    Value::object(Data::Bytes(out))
}

fn float_from_bits(word: u64, size: usize) -> Value {
    let value = if size == 4 { f32::from_bits(word as u32).into() } else { f64::from_bits(word) };
    Value::float(value)
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "pack" => native!(|a| pack(a.value(0).as_list(), &a.value(1), is_big(&a.value(2)))),
        "unpack" => native!(|a| {
            let (data, (size, signed)) = (a.value(0), FORMATS[variant(&a.value(1))]);
            let big = is_big(&a.value(2));
            let items = data.as_bytes().chunks_exact(size);
            Value::list(items.map(|item| int_of(item, signed, big)).collect())
        }),
        "read" => optional!(|a| {
            let (data, (size, signed)) = (a.value(0), FORMATS[variant(&a.value(2))]);
            let big = is_big(&a.value(3));
            part(data.as_bytes(), &a.value(1), size).map(|b| int_of(b, signed, big))
        }),
        "pack_floats" => native!(|a| {
            pack_floats(a.value(0).as_list(), float_size(&a.value(1)), is_big(&a.value(2)))
        }),
        "read_float" => optional!(|a| {
            let (data, size, big) = (a.value(0), float_size(&a.value(2)), is_big(&a.value(3)));
            part(data.as_bytes(), &a.value(1), size).map(|b| float_from_bits(take(b, big), size))
        }),
        "float_bits" => {
            native!(|a| { Value::wide(float_bits(&a.value(0), float_size(&a.value(1))).into()) })
        }
        "float_from_bits" => optional!(|a| {
            let size = float_size(&a.value(1));
            word_of(&a.value(0), size, false).map(|word| float_from_bits(word, size))
        }),
        _ => return None,
    })
}
