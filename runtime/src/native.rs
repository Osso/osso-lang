//! The functions that `std` declares without a body, and the helpers of the language.
//!
//! Each one takes its arguments from the caller. An argument that it changes is the address of the
//! caller's variable.

use crate::base64;
use crate::code::{break_contract, call_value, panic};
use crate::number;
use crate::operations::{compare, order, show, show_all, show_quoted_value};
use crate::ordered::Ordered;
use crate::reflect::Shape;
use crate::system::from_bytes;
use crate::value::{Data, Iterator, TypeId, Value};
use std::cmp::Ordering;
use std::io::Write;

// Use libm until Rust stabilizes erf, erfc and ln_gamma. lgamma_r writes the
// sign to a caller-owned int instead of the shared signgam variable.
// SAFETY: On amd64 Linux, double is binary64 and int is i32. All inputs are
// valid. The sign reference supplies writable storage for the call.
#[link(name = "m")]
unsafe extern "C" {
    safe fn erf(x: f64) -> f64;
    safe fn erfc(x: f64) -> f64;
    safe fn lgamma_r(x: f64, sign: &mut i32) -> f64;
}

/// Compiled code passes the address of the first argument and their number.
pub type Code = extern "C-unwind" fn(*mut u64, usize) -> u64;

/// A function of the runtime.
#[derive(Clone, Copy)]
pub struct Native {
    pub code: Code,
    /// The same function for a result that is an `Option`, which gives the word of the value, or 0 for
    /// `None`. So release code can take the result apart without an object.
    pub opened: Option<Code>,
}

/// It ends the name of `Native::opened`, which has no declaration in `std`.
pub const OPENED: char = '?';

/// The arguments of one call.
pub struct Args {
    first: *mut u64,
    count: usize,
    /// One bit for each argument that `value` gave away.
    #[cfg(debug_assertions)]
    taken: std::cell::Cell<u64>,
}

impl Args {
    pub(crate) fn new(first: *mut u64, count: usize) -> Self {
        Self {
            first,
            count,
            #[cfg(debug_assertions)]
            taken: Default::default(),
        }
    }

    fn word(&self, index: usize) -> u64 {
        assert!(index < self.count, "the compiler passes every argument");
        // SAFETY: the caller passes `count` words from `first`.
        unsafe { *self.first.add(index) }
    }

    /// Takes the argument at this position. Each function takes each value once.
    pub(crate) fn value(&self, index: usize) -> Value {
        #[cfg(debug_assertions)]
        {
            let bit = 1 << index;
            assert!(self.taken.get() & bit == 0, "argument {index} is taken twice");
            self.taken.set(self.taken.get() | bit);
        }
        // SAFETY: the caller gives up its ownership of every value.
        unsafe { Value::from_word(self.word(index)) }
    }

    /// The variable whose address is at this position.
    pub(crate) fn place<'variable>(&self, index: usize) -> &'variable mut Value {
        // SAFETY: the compiler passes the address of a live variable, and no other code runs
        // that could use it during the call.
        unsafe { &mut *(self.word(index) as *mut Value) }
    }

    /// Every argument, as `all` but without a copy.
    pub(crate) fn taken(&self) -> Taken<'_> {
        // SAFETY: a `Value` is one word, and the caller gives up its ownership of every value.
        Taken(unsafe { std::slice::from_raw_parts_mut(self.first.cast(), self.count) })
    }

    pub(crate) fn all(&self) -> Vec<Value> {
        let mut values = Vec::with_capacity(self.count);
        // SAFETY: a `Value` is one word, the caller gives up its ownership of every value, and the
        // new list has space for all of them.
        unsafe {
            std::ptr::copy_nonoverlapping(self.first.cast(), values.as_mut_ptr(), self.count);
            values.set_len(self.count);
        }
        values
    }
}

/// Arguments that stay where the caller put them, and are dropped with this.
pub(crate) struct Taken<'call>(&'call mut [Value]);

impl std::ops::Deref for Taken<'_> {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        self.0
    }
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        // SAFETY: nothing reads the words again; the caller gave the values away.
        unsafe { std::ptr::drop_in_place(self.0) }
    }
}

/// Wraps a function on `Args` in the form that compiled code calls.
macro_rules! native {
    ($effect:expr, |$args:pat_param| $work:expr) => {
        $crate::native::native!(|args| {
            $crate::effect::Effect::require($effect);
            let work: fn($crate::native::Args) -> Value = |$args| $work;
            work(args)
        })
    };
    ($work:expr) => {{
        extern "C-unwind" fn wrapper(first: *mut u64, count: usize) -> u64 {
            let work: fn($crate::native::Args) -> Value = $work;
            work($crate::native::Args::new(first, count)).into_word()
        }
        $crate::native::Native { code: wrapper, opened: None }
    }};
}
pub(crate) use native;

/// As `native!`, for a function whose result is an `Option`.
macro_rules! optional {
    (|$args:pat_param| $work:expr) => {{
        fn work(args: $crate::native::Args) -> Option<Value> {
            let work: fn($crate::native::Args) -> Option<Value> = |$args| $work;
            work(args)
        }
        extern "C-unwind" fn whole(first: *mut u64, count: usize) -> u64 {
            Value::option(work($crate::native::Args::new(first, count))).into_word()
        }
        extern "C-unwind" fn opened(first: *mut u64, count: usize) -> u64 {
            work($crate::native::Args::new(first, count)).map_or(0, Value::into_word)
        }
        $crate::native::Native { code: whole, opened: Some(opened) }
    }};
}
pub(crate) use optional;

fn changed() -> Value {
    Value::UNIT
}

fn index_of(value: &Value) -> Option<usize> {
    value.as_small().and_then(|index| usize::try_from(index).ok())
}

/// A count from the program: a negative one is 0, and a huge one is the maximum.
pub fn count_of(value: &Value) -> usize {
    if let Some(count) = value.as_small() {
        return count.max(0) as usize;
    }
    match value.data() {
        Some(Data::Wide(count)) => count.get().clamp(0, usize::MAX as i128) as usize,
        Some(Data::Big(count)) if count.sign() == num_bigint::Sign::Minus => 0,
        Some(Data::Big(_)) => usize::MAX,
        _ => unreachable!("a count is an int"),
    }
}

fn list_mut(value: &mut Value) -> &mut Vec<Value> {
    match value.data_mut() {
        Some(Data::List(items)) => items,
        _ => unreachable!("the type checker allows only a list here"),
    }
}

fn map(value: &Value) -> &Ordered<Value> {
    match value.data() {
        Some(Data::Map(entries)) => entries,
        _ => unreachable!("the type checker allows only a map here"),
    }
}

fn map_mut(value: &mut Value) -> &mut Ordered<Value> {
    match value.data_mut() {
        Some(Data::Map(entries)) => entries,
        _ => unreachable!("the type checker allows only a map here"),
    }
}

fn set(value: &Value) -> &Ordered<()> {
    match value.data() {
        Some(Data::Set(items)) => items,
        _ => unreachable!("the type checker allows only a set here"),
    }
}

fn set_mut(value: &mut Value) -> &mut Ordered<()> {
    match value.data_mut() {
        Some(Data::Set(items)) => items,
        _ => unreachable!("the type checker allows only a set here"),
    }
}

pub(crate) fn bytes(value: &Value) -> &[u8] {
    match value.data() {
        Some(Data::Bytes(bytes)) => bytes,
        _ => unreachable!("the type checker allows only bytes here"),
    }
}

fn float(value: &Value) -> f64 {
    value.as_float().expect("the type checker allows only a float here")
}

fn len(count: usize) -> Value {
    Value::int(count as i64)
}

thread_local! {
    /// The texts of the ASCII characters. Without them, `chars` allocates twice for each character.
    static ASCII: [Value; 128] = std::array::from_fn(|code| Value::str(code as u8 as char));
}

fn character(char: char) -> Value {
    match char.is_ascii() {
        true => ASCII.with(|texts| texts[char as usize].clone()),
        false => Value::str(char),
    }
}

/// The character with this Unicode number.
pub(crate) fn char_of(number: &Value) -> Option<char> {
    number.as_small().and_then(|number| u32::try_from(number).ok()).and_then(char::from_u32)
}

fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    // Only four-byte UTF-8 scalars need a second UTF-16 code unit.
    let mut units = text.chars().count();
    for &byte in text.as_bytes() {
        if byte >= 0xf0 {
            units += 1;
        }
    }
    units
}

enum TextUnit {
    Scalar,
    Utf16,
}

fn byte_offset(text: &str, mut units: usize, unit: TextUnit) -> Option<usize> {
    let mut at = 0;
    while units > 0 {
        let rest = &text[at..];
        if rest.as_bytes().get(..units)?.is_ascii() {
            return Some(at + units);
        }
        // Before the final scalar of this chunk there are fewer than `units` bytes,
        // hence fewer than `units` scalars or UTF-16 units. Only a pair can overshoot.
        let chunk = &rest[..rest.ceil_char_boundary(units)];
        let consumed = match unit {
            TextUnit::Scalar => chunk.chars().count(),
            TextUnit::Utf16 => utf16_len(chunk),
        };
        units = units.checked_sub(consumed)?;
        at += chunk.len();
    }
    Some(at)
}

fn strings<'a>(parts: impl std::iter::Iterator<Item = &'a str>) -> Value {
    Value::list(parts.map(Value::str).collect())
}

pub(crate) fn pair(first: Value, second: Value) -> Value {
    Value::small_record(TypeId::TUPLE, 0, [first, second])
}

/// The items from `start` to before `end` of a list, `bytes` or text, or a panic.
/// Without an end, the part has all from `start`.
fn part(whole: Value, start: &Value, end: Option<&Value>) -> Value {
    let length = match whole.data() {
        Some(Data::List(items)) => items.len(),
        Some(Data::Bytes(bytes)) => bytes.len(),
        _ => whole.as_str().len(),
    };
    let range = checked_range(start, end, length);
    slice(whole, range, length)
}

/// The positions of a slice in a collection of this length, or a panic.
fn checked_range(start: &Value, end: Option<&Value>, length: usize) -> std::ops::Range<usize> {
    match (index_of(start), end.map_or(Some(length), index_of)) {
        (Some(start), Some(end)) if start <= end && end <= length => start..end,
        _ => outside_range(start, end, length),
    }
}

/// The text at these bytes, or a panic if a bound is inside a character.
fn text_range(text: &str, range: std::ops::Range<usize>) -> &str {
    text.get(range.clone())
        .unwrap_or_else(|| panic(format!("{}..{} splits a character", range.start, range.end)))
}

fn outside_range(start: &Value, end: Option<&Value>, length: usize) -> ! {
    let (start, end) = (show(start), end.map_or(String::new(), show));
    panic(format!("the range {start}..{end} is outside a length of {length}"))
}

/// Walk only as far as the requested end. Only a failed slice needs the scalar count.
fn scalar_range(text: &str, start: &Value, end: Option<&Value>) -> Option<std::ops::Range<usize>> {
    let first = index_of(start)?;
    let from = byte_offset(text, first, TextUnit::Scalar)?;
    let to = match end {
        Some(last) => {
            from + byte_offset(
                &text[from..],
                index_of(last)?.checked_sub(first)?,
                TextUnit::Scalar,
            )?
        }
        None => text.len(),
    };
    Some(from..to)
}

fn character_part(whole: Value, start: &Value, end: Option<&Value>) -> Value {
    let text = whole.as_str();
    let length = text.len();
    let range = scalar_range(text, start, end)
        .unwrap_or_else(|| outside_range(start, end, text.chars().count()));
    slice(whole, range, length)
}

/// Keep at most twice the space of the result. Otherwise a short value could pin a large input.
fn fits_buffer(length: usize, capacity: usize) -> bool {
    length >= capacity.div_ceil(2)
}

fn truncate_prefix(whole: &mut Value, end: usize) -> bool {
    if whole.is_shared() {
        return false;
    }
    let fits = |capacity: usize| fits_buffer(end, capacity);
    match whole.data_mut() {
        Some(Data::List(items)) if fits(items.capacity()) => items.truncate(end),
        Some(Data::Bytes(bytes)) if fits(bytes.capacity()) => bytes.truncate(end),
        Some(Data::Str(text)) if fits(text.capacity()) && text.is_char_boundary(end) => {
            text.truncate(end);
        }
        _ => return false,
    }
    true
}

fn slice(mut whole: Value, range: std::ops::Range<usize>, length: usize) -> Value {
    if range.start == 0 && (range.end == length || truncate_prefix(&mut whole, range.end)) {
        return whole;
    }
    match whole.data() {
        Some(Data::List(items)) => Value::list(items[range].to_vec()),
        Some(Data::Bytes(bytes)) => Value::object(Data::Bytes(bytes[range].into())),
        _ => Value::str(text_range(whole.as_str(), range)),
    }
}

fn checked_text_part<'a>(text: &'a str, start: &Value, end: Option<&Value>) -> &'a str {
    text_range(text, checked_range(start, end, text.len()))
}

/// The first character of a byte slice of text, without the slice or its list of characters.
fn first_slice_character(whole: Value, start: &Value, end: Option<&Value>) -> Value {
    let part = checked_text_part(whole.as_str(), start, end);
    let first = part.chars().next().map(character);
    first.unwrap_or_else(|| outside_list(&Value::int(0), 0))
}

fn count_slice_characters(whole: Value, start: &Value, end: Option<&Value>) -> Value {
    let part = checked_text_part(whole.as_str(), start, end);
    len(part.chars().count())
}

/// `slice` with a range that is a value.
fn slice_method() -> Native {
    native!(|a| {
        let (whole, range) = (a.value(0), a.value(1));
        let [start, end] = range.fields() else { unreachable!("a range has two fields") };
        part(whole, start, Some(end))
    })
}

fn range_end(end: Value, inclusive: &Value) -> Value {
    if inclusive.is_true() { number::add(&end, &Value::int(1)) } else { end }
}

pub(crate) fn byte_position(start: &Value, length: usize) -> usize {
    index_of(start).filter(|at| *at <= length).unwrap_or_else(|| {
        panic(format!("the position {} is outside a length of {length}", show(start)))
    })
}

/// The text from a position in bytes to the end.
pub fn rest<'a>(text: &'a str, start: &Value) -> &'a str {
    let at = byte_position(start, text.len());
    text.get(at..).unwrap_or_else(|| panic(format!("the position {at} is inside a character")))
}

fn is_true(function: &Value, item: &Value) -> bool {
    call_value(function, [item.clone()]).is_true()
}

fn pair_items<T, U>(mut list: Value, keys: Vec<T>, pair: impl Fn((T, Value)) -> U) -> Vec<U> {
    if list.is_shared() {
        keys.into_iter().zip(list.as_list().iter().cloned()).map(pair).collect()
    } else {
        keys.into_iter().zip(std::mem::take(list_mut(&mut list))).map(pair).collect()
    }
}

fn sorted_by(list: Value, key: Option<&Value>) -> Value {
    let items = list.as_list();
    let keys =
        key.map(|f| items.iter().map(|item| call_value(f, [item.clone()])).collect::<Vec<_>>());
    let values = keys.as_deref().unwrap_or(items);
    if let Some(ranks) = values.iter().map(number_rank).collect::<Option<Vec<_>>>() {
        drop(keys);
        // Half the memory of the general form below, which matters for millions of numbers.
        let mut ranked = pair_items(list, ranks, std::convert::identity);
        ranked.sort_by_key(|(rank, _)| *rank);
        return Value::list(ranked.into_iter().map(|(_, item)| item).collect());
    }
    let keys = keys.unwrap_or_else(|| items.to_vec());
    let mut keyed = pair_items(list, keys, |(key, item)| (key_start(&key), key, item));
    keyed.sort_by(|(a_start, a, _), (b_start, b, _)| match (a_start, b_start) {
        (Some(a), Some(b)) if a != b => a.cmp(b),
        _ => order(a, b),
    });
    Value::list(keyed.into_iter().map(|(_, _, item)| item).collect())
}

/// The start of what `compare` reads: two different ones have the order of their keys. Beside the
/// key, it decides most comparisons of a sort without a read of the key object.
fn key_start(key: &Value) -> Option<u64> {
    match key.data() {
        Some(Data::Record { ty: TypeId::TUPLE, fields, .. }) => fields.first().and_then(key_start),
        Some(Data::Str(text)) => Some(first_bytes(text.as_bytes())),
        Some(Data::Bytes(bytes)) => Some(first_bytes(bytes)),
        _ => number_rank(key),
    }
}

/// The place of a float or a small int among all of its type: it alone decides the order.
fn number_rank(key: &Value) -> Option<u64> {
    match key.as_float() {
        Some(number) => Some(float_start(number)),
        None => key.as_small().map(|number| number as u64 ^ (1 << 63)),
    }
}

/// A number with the order of the floats, where both zeros are equal and NaN is the last.
fn float_start(number: f64) -> u64 {
    if number.is_nan() {
        return u64::MAX;
    }
    // Adding a zero makes a negative zero positive.
    let bits = (number + 0.0).to_bits();
    if number < 0.0 { !bits } else { bits | 1 << 63 }
}

/// The first 8 bytes as a number, with zeros for the missing ones.
fn first_bytes(bytes: &[u8]) -> u64 {
    let mut start = [0; 8];
    let length = bytes.len().min(8);
    start[..length].copy_from_slice(&bytes[..length]);
    u64::from_be_bytes(start)
}

/// The first item whose key has no better one: `wanted` is the order of a better key to the best.
fn best<'a, K: std::borrow::Borrow<Value>>(
    list: &'a Value,
    wanted: Ordering,
    key: impl Fn(&'a Value) -> K,
) -> Option<Value> {
    let items = list.as_list().iter().map(|item| (key(item), item));
    let (_, item) = items.reduce(|best, next| {
        if order(next.0.borrow(), best.0.borrow()) == wanted { next } else { best }
    })?;
    Some(item.clone())
}

fn best_by(list: &Value, key: &Value, wanted: Ordering) -> Option<Value> {
    best(list, wanted, |item| call_value(key, [item.clone()]))
}

fn text_separator(separator: &Value) -> &str {
    let part = separator.as_str();
    if part.is_empty() {
        panic("`split` needs a separator that is not empty; use `chars()`");
    }
    part
}

fn split_text(text: Value, separator: Value, limit: usize, from_right: bool) -> Value {
    let (text, separator) = (text.as_str(), text_separator(&separator));
    if !from_right {
        return strings(text.splitn(limit, separator));
    }
    let mut parts: Vec<_> = text.rsplitn(limit, separator).map(Value::str).collect();
    parts.reverse();
    Value::list(parts)
}

fn empty_byte_separator(inclusive: bool) -> ! {
    let method = if inclusive { "split_inclusive" } else { "split" };
    panic(format!("`{method}` needs a separator that is not empty"))
}

fn split_bytes(data: Value, separator: &[u8], inclusive: bool) -> Value {
    let all = bytes(&data);
    let mut parts = Vec::new();
    let mut start = 0;
    let take_part = |at: usize| {
        let next = at + separator.len();
        let end = if inclusive { next } else { at };
        parts.push(from_bytes(all[start..end].to_vec()));
        start = next;
    };
    match separator {
        [] => empty_byte_separator(inclusive),
        [byte] => memchr::memchr_iter(*byte, all).for_each(take_part),
        _ => memchr::memmem::find_iter(all, separator).for_each(take_part),
    }
    if inclusive && start == all.len() {
        return Value::list(parts);
    }
    if parts.is_empty() {
        return Value::list(vec![data]);
    }
    parts.push(from_bytes(all[start..].to_vec()));
    Value::list(parts)
}

/// Writes to standard output at once, also without the end of a line.
pub(crate) fn write_out(data: &[u8]) {
    let mut out = std::io::stdout().lock();
    match out.write_all(data).and_then(|()| out.flush()) {
        Ok(()) => {}
        // A closed pipe, as in `program | head`, is not a bug of the program.
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => std::process::exit(0),
        // A full disk is not a bug either.
        Err(error) => {
            report_error(format_args!("error: cannot write to standard output: {error}"));
            std::process::exit(1)
        }
    }
}

/// Report a diagnostic without replacing the result of a command or a task if stderr fails.
pub fn report_error(message: impl std::fmt::Display) {
    write_error(format!("{message}\n").as_bytes());
}

/// A message that cannot be written has no other place to go, and the program can still do its work.
pub(crate) fn write_error(data: &[u8]) {
    let _ = std::io::stderr().lock().write_all(data);
}

fn character_at(text: &str, index: &Value) -> Option<Value> {
    let index = index_of(index)?;
    if index >= text.len() {
        return None;
    }
    // On mixed text the iterator costs less than repeated chunk counts up to about 3K scalars.
    if index < 3072 {
        return text.chars().nth(index).map(character);
    }
    let at = byte_offset(text, index, TextUnit::Scalar)?;
    text[at..].chars().next().map(character)
}

fn outside_list(index: &Value, length: usize) -> ! {
    panic(format!("the index {} is outside a list of length {length}", show(index)))
}

fn outside_bytes(index: &Value, length: usize) -> ! {
    panic(format!("the index {} is outside bytes of length {length}", show(index)))
}

fn missing_item(collection: &Value, index: &Value) -> ! {
    match collection.data() {
        Some(Data::Map(_)) => panic(format!("the map has no key {}", show_quoted_value(index))),
        Some(Data::List(items)) => outside_list(index, items.len()),
        Some(Data::Str(text)) => outside_list(index, text.chars().count()),
        _ => outside_bytes(index, bytes(collection).len()),
    }
}

fn item_at(collection: &Value, index: &Value) -> Value {
    let found = match collection.data() {
        Some(Data::Map(entries)) => entries.get(index).cloned(),
        Some(Data::List(items)) => index_of(index).and_then(|index| items.get(index)).cloned(),
        Some(Data::Str(text)) => character_at(text, index),
        _ => byte_at(bytes(collection), index),
    };
    found.unwrap_or_else(|| missing_item(collection, index))
}

pub(crate) fn read_limit(method: &str, value: &Value) -> usize {
    let limit = count_of(value);
    if limit == 0 {
        panic(format!("`{method}` needs a limit of at least 1"));
    }
    limit
}

pub(crate) fn byte_of(value: &Value) -> u8 {
    let byte = value.as_small().and_then(|byte| u8::try_from(byte).ok());
    byte.unwrap_or_else(|| panic(format!("{} is not a byte; a byte is from 0 to 255", show(value))))
}

fn bytes_mut(value: &mut Value) -> &mut Vec<u8> {
    match value.data_mut() {
        Some(Data::Bytes(bytes)) => bytes,
        _ => unreachable!("the type checker allows only bytes here"),
    }
}

fn write_range(start: &Value, count: usize, length: usize) -> Option<std::ops::Range<usize>> {
    let at = index_of(start)?;
    let end = at.checked_add(count)?;
    (end <= length).then_some(at..end)
}

fn overwrite_range(
    start: &Value,
    count: usize,
    length: usize,
    unit: &str,
) -> std::ops::Range<usize> {
    write_range(start, count, length).unwrap_or_else(|| {
        let start = show(start);
        panic(format!("{count} {unit} from position {start} do not fit into a length of {length}"))
    })
}

fn fill_range(start: &Value, count: &Value, length: usize, unit: &str) -> std::ops::Range<usize> {
    index_of(count).and_then(|n| write_range(start, n, length)).unwrap_or_else(|| {
        let (start, count) = (show(start), show(count));
        panic(format!("cannot fill {count} {unit} from position {start} in a length of {length}"))
    })
}

fn overwrite_method() -> Native {
    native!(|a| {
        let (start, part) = (a.value(1), a.value(2));
        let whole = a.place(0);
        match part.data() {
            Some(Data::Bytes(bytes_part)) => {
                let range = overwrite_range(&start, bytes_part.len(), bytes(whole).len(), "bytes");
                if !range.is_empty() {
                    bytes_mut(whole)[range].copy_from_slice(bytes_part);
                }
            }
            Some(Data::List(items)) => {
                let range = overwrite_range(&start, items.len(), whole.as_list().len(), "items");
                if !range.is_empty() {
                    list_mut(whole)[range].clone_from_slice(items);
                }
            }
            _ => unreachable!("only bytes and lists have overwrite"),
        }
        changed()
    })
}

/// Every byte that can have a meaning in an URL becomes `%XX`.
fn encode_url_part(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn hex_byte(digits: &[u8]) -> Option<u8> {
    let digit = |index: usize| (*digits.get(index)? as char).to_digit(16);
    Some((digit(0)? * 16 + digit(1)?) as u8)
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    text.as_bytes().chunks(2).map(hex_byte).collect()
}

fn decode_url_part(part: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut rest = part.as_bytes();
    while let Some((byte, after)) = rest.split_first() {
        rest = after;
        if *byte != b'%' {
            out.push(*byte);
            continue;
        }
        let (digits, after) = rest.split_at_checked(2)?;
        out.push(hex_byte(digits)?);
        rest = after;
    }
    String::from_utf8(out).ok()
}

/// The code of a function by its name, which can end with `OPENED`.
pub fn find_code(module: &str, name: &str) -> Option<Code> {
    match name.strip_suffix(OPENED) {
        Some(name) => find(module, name)?.opened,
        None => Some(find(module, name)?.code),
    }
}

/// Finds a function of `std` by its path, such as `List::push`.
pub fn find(module: &str, name: &str) -> Option<Native> {
    match module {
        "std::prelude" => prelude(name),
        "std::http" if name == "encode_part" => {
            Some(native!(|a| { Value::str(encode_url_part(a.value(0).as_str())) }))
        }
        "std::http" if name == "decode_part" => {
            Some(optional!(|a| { decode_url_part(a.value(0).as_str()).map(Value::str) }))
        }
        "std::http" if name == "stream_of" => Some(crate::socket::stream_of_exchange()),
        "std::binary" => crate::binary::find(name),
        "std::cli" => crate::cli::find(name),
        "std::env" => crate::system::find_env(name),
        "std::fs" => crate::file::find(name).or_else(|| crate::system::find_fs(name)),
        "std::deflate" => crate::deflate::find(name),
        "std::hash" => crate::hash::find(name),
        "std::io" => crate::system::find_io(name),
        "std::process" => crate::process::find(name),
        "std::socket" => crate::socket::find(name),
        "std::time" => crate::system::find_time(name),
        "std::random" => crate::random::find(name),
        "std::regex" => crate::regex::find(name),
        "std::toml" => crate::toml::find(name),
        "std::sqlite" => crate::sqlite::find(name),
        "std::json" => crate::json::find(name),
        "std::reflect" => crate::reflect::find(name),
        "std::task" => crate::task::find(name),
        "std::terminal" => crate::terminal::find(name),
        _ => None,
    }
}

fn prelude(name: &str) -> Option<Native> {
    let (ty, method) = name.split_once("::").unwrap_or(("", name));
    Some(match (ty, method) {
        ("", "print") => native!(|a| {
            write_out((show(&a.value(0)) + "\n").as_bytes());
            Value::UNIT
        }),
        ("", "print_error") => native!(|a| {
            write_error((show(&a.value(0)) + "\n").as_bytes());
            Value::UNIT
        }),
        ("", "panic") => native!(|a| panic(a.value(0).as_str())),
        ("", "min_ordered") => {
            optional!(|a| best(&a.value(0), Ordering::Less, std::convert::identity))
        }
        ("", "max_ordered") => {
            optional!(|a| best(&a.value(0), Ordering::Greater, std::convert::identity))
        }
        ("", "sort_ordered") => native!(|a| sorted_by(a.value(0), None)),
        (_, "show") => native!(|a| Value::str(show(&a.value(0)))),
        ("Ord", "compare") => {
            native!(|a| crate::operations::compare_result(a.value(0), a.value(1)))
        }
        (_, "compare") => native!(|a| Value::int(order(&a.value(0), &a.value(1)) as i64)),
        ("int" | "num" | "float", _) => return numbers(ty, method),
        ("str", _) => return text(method),
        ("bytes", _) => return byte_functions(method),
        ("Option", _) => return option(method),
        ("Fallible", _) => return fallible(method),
        ("Range", _) => return range(method),
        ("List", _) => return list(method),
        ("Map", _) => return map_functions(method),
        ("Set", _) => return set_functions(method),
        _ => return None,
    })
}

fn numbers(ty: &str, method: &str) -> Option<Native> {
    fn pick(a: Args, wanted: Ordering) -> Value {
        let (left, right) = (a.value(0), a.value(1));
        if compare(&right, &left) == Some(wanted) { right } else { left }
    }
    fn abs(value: Value) -> Value {
        if compare(&value, &Value::int(0)) == Some(Ordering::Less) {
            number::negate(&value)
        } else {
            value
        }
    }
    /// The first number in this order, or NaN.
    fn first_of(left: f64, right: f64, wanted: Ordering) -> Value {
        let is_right = right.is_nan() || right.partial_cmp(&left) == Some(wanted);
        Value::float(if is_right { right } else { left })
    }
    fn integer(value: f64, rounded: fn(f64) -> f64) -> Value {
        number::from_float(rounded(value))
            .unwrap_or_else(|| panic(format!("{value} has no nearest integer")))
    }
    fn shift(a: Args, by: fn(&Value, &Value) -> Option<Value>) -> Value {
        let (value, count) = (a.value(0), a.value(1));
        by(&value, &count)
            .unwrap_or_else(|| panic(format!("{} is not a valid number of bits", show(&count))))
    }
    Some(match (ty, method) {
        ("float", "abs") => native!(|a| Value::float(float(&a.value(0)).abs())),
        ("float", "is_sign_negative") => {
            native!(|a| Value::bool(float(&a.value(0)).is_sign_negative()))
        }
        ("float", "copysign") => {
            native!(|a| Value::float(float(&a.value(0)).copysign(float(&a.value(1)))))
        }
        ("float", "round_f32") => native!(|a| Value::float(f64::from(float(&a.value(0)) as f32))),
        ("float", "frexp") => native!(|a| {
            let (fraction, exponent) = number::frexp(float(&a.value(0)));
            pair(Value::float(fraction), Value::int(exponent))
        }),
        ("float", "ldexp") => {
            native!(|a| Value::float(number::ldexp(float(&a.value(0)), &a.value(1))))
        }
        ("float", "sqrt") => native!(|a| Value::float(float(&a.value(0)).sqrt())),
        ("float", "fma") => native!(|a| {
            let x = float(&a.value(0));
            Value::float(x.mul_add(float(&a.value(1)), float(&a.value(2))))
        }),
        ("float", "hypot") => {
            native!(|a| Value::float(number::hypot(float(&a.value(0)), float(&a.value(1)))))
        }
        ("float", "min") => {
            native!(|a| first_of(float(&a.value(0)), float(&a.value(1)), Ordering::Less))
        }
        ("float", "max") => {
            native!(|a| first_of(float(&a.value(0)), float(&a.value(1)), Ordering::Greater))
        }
        ("float", "floor") => native!(|a| integer(float(&a.value(0)), f64::floor)),
        ("float", "ceil") => native!(|a| integer(float(&a.value(0)), f64::ceil)),
        ("float", "round") => native!(|a| integer(float(&a.value(0)), f64::round)),
        ("float", "round_even") => native!(|a| integer(float(&a.value(0)), f64::round_ties_even)),
        ("float", "sin") => native!(|a| Value::float(float(&a.value(0)).sin())),
        ("float", "cos") => native!(|a| Value::float(float(&a.value(0)).cos())),
        ("float", "tan") => native!(|a| Value::float(float(&a.value(0)).tan())),
        ("float", "sinh") => native!(|a| Value::float(float(&a.value(0)).sinh())),
        ("float", "cosh") => native!(|a| Value::float(float(&a.value(0)).cosh())),
        ("float", "tanh") => native!(|a| Value::float(float(&a.value(0)).tanh())),
        ("float", "erf") => native!(|a| Value::float(erf(float(&a.value(0))))),
        ("float", "erfc") => native!(|a| Value::float(erfc(float(&a.value(0))))),
        ("float", "lgamma") => native!(|a| Value::float(lgamma_r(float(&a.value(0)), &mut 0))),
        ("float", "asin") => native!(|a| Value::float(float(&a.value(0)).asin())),
        ("float", "acos") => native!(|a| Value::float(float(&a.value(0)).acos())),
        ("float", "atan") => native!(|a| Value::float(float(&a.value(0)).atan())),
        ("float", "exp") => native!(|a| Value::float(float(&a.value(0)).exp())),
        ("float", "expm1") => native!(|a| Value::float(float(&a.value(0)).exp_m1())),
        ("float", "ln") => native!(|a| Value::float(float(&a.value(0)).ln())),
        ("float", "log1p") => native!(|a| Value::float(float(&a.value(0)).ln_1p())),
        ("float", "log1pmx") => native!(|a| Value::float(number::log1pmx(float(&a.value(0))))),
        ("float", "log2") => native!(|a| Value::float(float(&a.value(0)).log2())),
        ("float", "log10") => native!(|a| Value::float(float(&a.value(0)).log10())),
        ("float", "atan2") => {
            native!(|a| { Value::float(float(&a.value(0)).atan2(float(&a.value(1)))) })
        }
        ("float", "pow") => {
            native!(|a| { Value::float(float(&a.value(0)).powf(float(&a.value(1)))) })
        }
        ("float", "significant") => native!(|a| {
            let (value, digits) = (a.value(0), a.value(1));
            let count = count_of(&digits);
            if count == 0 {
                panic(format!("{} is not a positive number of significant digits", show(&digits)));
            }
            Value::str(crate::operations::significant(float(&value), count))
        }),
        ("float", "is_finite") => native!(|a| Value::bool(float(&a.value(0)).is_finite())),
        ("float", "is_nan") => native!(|a| Value::bool(float(&a.value(0)).is_nan())),
        ("float", "to_num") => optional!(|a| number::from_float(float(&a.value(0)))),
        ("float", "parse") => optional!(|a| {
            let parsed = a.value(0).as_str().parse().ok();
            parsed.map(Value::float)
        }),
        ("int", "parse") => optional!(|a| number::parse_int(a.value(0).as_str())),
        ("int", "parse_radix") => {
            optional!(|a| { number::parse_radix(a.value(0).as_str(), number::radix(&a.value(1))?) })
        }
        ("int", "to_radix") => native!(|a| {
            let base = a.value(1);
            let Some(radix) = number::radix(&base) else {
                panic(format!("{} is not a base from 2 to 36", show(&base)));
            };
            Value::str(number::to_big(&a.value(0)).to_str_radix(radix))
        }),
        ("int", "to_hex") => native!(|a| Value::str(number::to_hex(&a.value(0)))),
        ("int", "parse_hex") => {
            optional!(|a| number::parse_digits(a.value(0).as_str(), 16))
        }
        ("int", "to_octal") => native!(|a| Value::str(number::to_octal(&a.value(0)))),
        ("int", "parse_octal") => {
            optional!(|a| number::parse_digits(a.value(0).as_str(), 8))
        }
        ("num", "parse") => optional!(|a| number::parse_num(a.value(0).as_str())),
        (_, "abs") => native!(|a| abs(a.value(0))),
        (_, "min") => native!(|a| pick(a, Ordering::Less)),
        (_, "max") => native!(|a| pick(a, Ordering::Greater)),
        (_, "sqrt_float") => native!(|a| Value::float(number::sqrt_float(&a.value(0)))),
        (_, "to_float") => {
            native!(|a| Value::float(number::to_float(&a.value(0))))
        }
        ("int", "div") => native!(|a| {
            let quotient = number::floor_divide(&a.value(0), &a.value(1));
            quotient.unwrap_or_else(|| panic("division by zero"))
        }),
        ("int", "div_rem") => native!(|a| {
            let (quotient, remainder) = number::div_rem(&a.value(0), &a.value(1))
                .unwrap_or_else(|| panic("division by zero"));
            pair(quotient, remainder)
        }),
        ("int", "pow") => native!(|a| {
            let (base, exponent) = (a.value(0), a.value(1));
            number::power(&base, &exponent)
                .unwrap_or_else(|| panic(format!("{} is not a valid exponent", show(&exponent))))
        }),
        ("int", "bit_and") => native!(|a| number::bit_and(&a.value(0), &a.value(1))),
        ("int", "bit_or") => native!(|a| number::bit_or(&a.value(0), &a.value(1))),
        ("int", "bit_xor") => native!(|a| number::bit_xor(&a.value(0), &a.value(1))),
        ("int", "shift_left") => native!(|a| shift(a, number::shift_left)),
        ("int", "shift_right") => native!(|a| shift(a, number::shift_right)),
        ("int", "bit_length") => native!(|a| number::bit_length(&a.value(0))),
        ("num", "floor") => native!(|a| number::floor(&a.value(0))),
        ("num", "ceil") => native!(|a| number::ceil(&a.value(0))),
        ("num", "round") => native!(|a| number::round(&a.value(0))),
        ("num", "numerator") => native!(|a| number::numerator(&a.value(0))),
        ("num", "denominator") => native!(|a| number::denominator(&a.value(0))),
        ("num", "fixed") => native!(|a| {
            let (value, digits) = (a.value(0), a.value(1));
            match digits.as_small().and_then(|digits| u32::try_from(digits).ok()) {
                Some(places) => {
                    let text = number::fixed(&value, places);
                    Value::str(number::with_thousands(&text, a.value(2).as_str()))
                }
                None => panic(format!("{} is not a valid number of digits", show(&digits))),
            }
        }),
        _ => return None,
    })
}

fn text(method: &str) -> Option<Native> {
    Some(match method {
        "from_code_point" => optional!(|a| { char_of(&a.value(0)).map(character) }),
        "from_code_points" => optional!(|a| {
            let text = a.value(0).as_list().iter().map(char_of).collect::<Option<String>>();
            text.map(Value::str)
        }),
        "code_points" => native!(|a| {
            let number = |character| Value::int(i64::from(u32::from(character)));
            Value::list(a.value(0).as_str().chars().map(number).collect())
        }),
        "is_empty" => native!(|a| Value::bool(a.value(0).as_str().is_empty())),
        "byte_len" => native!(|a| len(a.value(0).as_str().len())),
        "char_count" => native!(|a| len(a.value(0).as_str().chars().count())),
        "is_char_boundary" => native!(|a| {
            let text = a.value(0);
            Value::bool(index_of(&a.value(1)).is_some_and(|at| text.as_str().is_char_boundary(at)))
        }),
        "next_char_boundary" => optional!(|a| {
            let text = a.value(0);
            let at = index_of(&a.value(1))?;
            let next = text.as_str().get(at..)?.chars().next()?;
            Some(len(at + next.len_utf8()))
        }),
        "previous_char_boundary" => optional!(|a| {
            let text = a.value(0);
            let at = index_of(&a.value(1))?;
            let (previous, _) = text.as_str().get(..at)?.char_indices().next_back()?;
            Some(len(previous))
        }),
        "utf16_len" => native!(|a| len(utf16_len(a.value(0).as_str()))),
        "byte_offset_from_char" => optional!(|a| {
            index_of(&a.value(1))
                .and_then(|n| byte_offset(a.value(0).as_str(), n, TextUnit::Scalar))
                .map(len)
        }),
        "byte_offset_from_utf16" => optional!(|a| {
            index_of(&a.value(1))
                .and_then(|n| byte_offset(a.value(0).as_str(), n, TextUnit::Utf16))
                .map(len)
        }),
        "find" => optional!(|a| {
            let (text, part, start) = (a.value(0), a.value(1), a.value(2));
            let rest = rest(text.as_str(), &start);
            let skipped = text.as_str().len() - rest.len();
            find_part(rest, part.as_str()).map(|at| len(skipped + at))
        }),
        "count" => native!(|a| count_text(a.value(0).as_str(), a.value(1).as_str())),
        "rfind" => optional!(|a| a.value(0).as_str().rfind(a.value(1).as_str()).map(len)),
        "slice" => slice_method(),
        "byte_at" => optional!(|a| byte_at(a.value(0).as_str().as_bytes(), &a.value(1))),
        "char_at" => optional!(|a| character_at(a.value(0).as_str(), &a.value(1))),
        "chars" => native!(|a| {
            let text = a.value(0);
            Value::list(text.as_str().chars().map(character).collect())
        }),
        "lines" => native!(|a| strings(a.value(0).as_str().lines())),
        "words" => native!(|a| strings(a.value(0).as_str().split_whitespace())),
        "split" => native!(|a| split_text(a.value(0), a.value(1), usize::MAX, false)),
        "split_n" => native!(|a| split_text(a.value(0), a.value(1), count_of(&a.value(2)), false)),
        "rsplit_n" => native!(|a| split_text(a.value(0), a.value(1), count_of(&a.value(2)), true)),
        "split_once" => {
            optional!(|a| {
                let (text, separator) = (a.value(0), a.value(1));
                let (text, separator) = (text.as_str(), separator.as_str());
                find_part(text, separator).map(|at| {
                    pair(Value::str(&text[..at]), Value::str(&text[at + separator.len()..]))
                })
            })
        }
        "trim" => native!(|a| trim_text(a.value(0), str::trim)),
        "trim_start" => native!(|a| trim_text(a.value(0), str::trim_start)),
        "trim_end" => native!(|a| trim_text(a.value(0), str::trim_end)),
        "lower" => native!(|a| {
            let text = a.value(0);
            let is_lower = |byte: u8| byte.is_ascii() && !byte.is_ascii_uppercase();
            if text.as_str().bytes().all(is_lower) {
                return text;
            }
            Value::str(text.as_str().to_lowercase())
        }),
        "upper" => native!(|a| Value::str(a.value(0).as_str().to_uppercase())),
        "contains" => {
            native!(|a| Value::bool(find_part(a.value(0).as_str(), a.value(1).as_str()).is_some()))
        }
        "starts_with" => native!(|a| {
            let (text, part, start) = (a.value(0), a.value(1), a.value(2));
            Value::bool(rest(text.as_str(), &start).starts_with(part.as_str()))
        }),
        "ends_with" => native!(|a| Value::bool(a.value(0).as_str().ends_with(a.value(1).as_str()))),
        "strip_prefix" => {
            optional!(|a| { a.value(0).as_str().strip_prefix(a.value(1).as_str()).map(Value::str) })
        }
        "strip_suffix" => {
            optional!(|a| { a.value(0).as_str().strip_suffix(a.value(1).as_str()).map(Value::str) })
        }
        "replace" => native!(|a| {
            let (text, old, new) = (a.value(0), a.value(1), a.value(2));
            if find_part(text.as_str(), old.as_str()).is_none() {
                return text;
            }
            Value::str(text.as_str().replace(old.as_str(), new.as_str()))
        }),
        "repeat" => {
            native!(|a| Value::str(repeat_text(a.value(0).as_str(), count_of(&a.value(1)))))
        }
        "pad_start" => native!(|a| pad(a, true)),
        "pad_end" => native!(|a| pad(a, false)),
        "to_bytes" => native!(|a| {
            let mut text = a.value(0);
            from_bytes(take_buffer(&mut text).unwrap_or_else(|| text.as_str().as_bytes().to_vec()))
        }),
        _ => return None,
    })
}

fn count_text(text: &str, part: &str) -> Value {
    if part.is_empty() {
        return len(text.chars().count() + 1);
    }
    len(count_parts(text.as_bytes(), part.as_bytes()))
}

fn count_parts(data: &[u8], part: &[u8]) -> usize {
    match part {
        [] => data.len() + 1,
        [byte] => memchr::memchr_iter(*byte, data).count(),
        _ => memchr::memmem::find_iter(data, part).count(),
    }
}

fn split_length(source: &Value, separator: &Value) -> Value {
    let (data, part) = match source.data() {
        Some(Data::Str(text)) => (text.as_bytes(), text_separator(separator).as_bytes()),
        _ => (bytes(source), bytes(separator)),
    };
    if part.is_empty() {
        empty_byte_separator(false);
    }
    len(count_parts(data, part) + 1)
}

fn trim_text(text: Value, trim: fn(&str) -> &str) -> Value {
    let original = text.as_str();
    let part = trim(original);
    if part.len() == original.len() { text } else { Value::str(part) }
}

/// Where a part starts. This is much faster than `str::find` for the short texts of most programs.
fn find_part(text: impl AsRef<[u8]>, part: impl AsRef<[u8]>) -> Option<usize> {
    let (text, part) = (text.as_ref(), part.as_ref());
    match part {
        [byte] => memchr::memchr(*byte, text),
        // The preparation of `memmem` costs more than a search of a short text.
        [first, rest @ ..] if text.len() <= 64 => {
            let starts = text.get(..(text.len() + 1).checked_sub(part.len())?)?;
            memchr::memchr_iter(*first, starts).find(|at| text[at + 1..].starts_with(rest))
        }
        part => memchr::memmem::find(text, part),
    }
}

/// `name` describes items of this number, for the message.
fn repeat<T: Clone>(items: &[T], count: usize, name: fn(usize) -> String) -> Vec<T> {
    let mut result = Vec::new();
    let size = items.len().checked_mul(count);
    if size.is_none_or(|size| result.try_reserve_exact(size).is_err()) {
        panic(format!("there is no memory for {} {count} times", name(items.len())));
    }
    let size = items.len() * count;
    if size > 0 {
        result.extend_from_slice(items);
    }
    // To copy all that is there is much faster than one copy for each time.
    while result.len() < size {
        let part = result.len().min(size - result.len());
        result.extend_from_within(..part);
    }
    result
}

fn repeat_text(text: &str, count: usize) -> String {
    let bytes = repeat(text.as_bytes(), count, |size| format!("a text of {size} bytes"));
    String::from_utf8(bytes).expect("each part is UTF-8")
}

fn pad(args: Args, at_start: bool) -> Value {
    let (text, width, fill) = (args.value(0), count_of(&args.value(1)), args.value(2));
    let fill = fill.as_str();
    if fill.chars().count() != 1 {
        panic(format!("the text that fills must be one character, not {fill:?}"));
    }
    let content = text.as_str();
    // A UTF-8 character needs at most four bytes. A long text need not be scanned.
    if width <= content.len() / 4 {
        return text;
    }
    let count = width.saturating_sub(content.chars().count());
    if count == 0 {
        return text;
    }
    let padding = repeat_text(fill, count);
    Value::str(if at_start { padding + content } else { content.to_owned() + &padding })
}

fn encode_hex(data: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let digit = |number: u8| char::from(DIGITS[usize::from(number)]);
    data.iter().flat_map(|byte| [digit(byte >> 4), digit(byte & 15)]).collect()
}

fn trim_bytes(data: Value, set: &[u8], start: bool, end: bool) -> Value {
    let mut remove = [false; 256];
    for &byte in set {
        remove[usize::from(byte)] = true;
    }
    let input = bytes(&data);
    let length = input.len();
    let mut range = 0..length;
    while start && !range.is_empty() && remove[usize::from(input[range.start])] {
        range.start += 1;
    }
    while end && !range.is_empty() && remove[usize::from(input[range.end - 1])] {
        range.end -= 1;
    }
    slice(data, range, length)
}

fn byte_suffix<'a>(data: &'a Value, start: &Value) -> (usize, &'a [u8]) {
    let data = bytes(data);
    let at = byte_position(start, data.len());
    (at, &data[at..])
}

fn byte_at(data: &[u8], index: &Value) -> Option<Value> {
    let byte = *data.get(index_of(index)?)?;
    Some(Value::int(byte.into()))
}

fn byte_functions(method: &str) -> Option<Native> {
    Some(match method {
        "len" => native!(|a| len(bytes(&a.value(0)).len())),
        "get" => optional!(|a| byte_at(bytes(&a.value(0)), &a.value(1))),
        "slice" => slice_method(),
        "find" => optional!(|a| {
            let data = a.value(0);
            let (start, suffix) = byte_suffix(&data, &a.value(2));
            find_part(suffix, bytes(&a.value(1))).map(|at| len(start + at))
        }),
        "rfind" => {
            optional!(|a| memchr::memmem::rfind(bytes(&a.value(0)), bytes(&a.value(1))).map(len))
        }
        "count" => native!(|a| len(count_parts(bytes(&a.value(0)), bytes(&a.value(1))))),
        "contains" => native!(|a| {
            Value::bool(find_part(bytes(&a.value(0)), bytes(&a.value(1))).is_some())
        }),
        "starts_with" => native!(|a| {
            let data = a.value(0);
            let (_, suffix) = byte_suffix(&data, &a.value(2));
            Value::bool(suffix.starts_with(bytes(&a.value(1))))
        }),
        "ends_with" => {
            native!(|a| Value::bool(bytes(&a.value(0)).ends_with(bytes(&a.value(1)))))
        }
        "is_empty" => native!(|a| Value::bool(bytes(&a.value(0)).is_empty())),
        _ => return byte_transforms(method),
    })
}

fn byte_transforms(method: &str) -> Option<Native> {
    Some(match method {
        "trim" => native!(|a| trim_bytes(a.value(0), bytes(&a.value(1)), true, true)),
        "trim_start" => native!(|a| trim_bytes(a.value(0), bytes(&a.value(1)), true, false)),
        "trim_end" => native!(|a| trim_bytes(a.value(0), bytes(&a.value(1)), false, true)),
        "lower" => native!(|a| {
            let mut data = a.value(0);
            bytes_mut(&mut data).make_ascii_lowercase();
            data
        }),
        "upper" => native!(|a| {
            let mut data = a.value(0);
            bytes_mut(&mut data).make_ascii_uppercase();
            data
        }),
        "push" => native!(|a| {
            let byte = byte_of(&a.value(1));
            bytes_mut(a.place(0)).push(byte);
            changed()
        }),
        "overwrite" => overwrite_method(),
        "fill" => native!(|a| {
            let (start, count, value) = (a.value(1), a.value(2), a.value(3));
            let data = a.place(0);
            let range = fill_range(&start, &count, bytes(data).len(), "bytes");
            let byte = byte_of(&value);
            if !range.is_empty() {
                bytes_mut(data)[range].fill(byte);
            }
            changed()
        }),
        "repeat" => native!(|a| {
            let count = count_of(&a.value(1));
            Value::object(Data::Bytes(repeat(bytes(&a.value(0)), count, |size| {
                format!("{size} bytes")
            })))
        }),
        "split" => native!(|a| split_bytes(a.value(0), bytes(&a.value(1)), false)),
        "split_inclusive" => native!(|a| split_bytes(a.value(0), bytes(&a.value(1)), true)),
        "join" => native!(|a| {
            let (parts, separator) = (a.value(0), a.value(1));
            let parts: Vec<_> = parts.as_list().iter().map(bytes).collect();
            from_bytes(parts.join(bytes(&separator)))
        }),
        _ => return byte_conversions(method),
    })
}

/// Move a buffer across the str/bytes boundary only when no other value needs it.
fn take_buffer(value: &mut Value) -> Option<Vec<u8>> {
    if value.is_shared() {
        return None;
    }
    match value.data_mut() {
        Some(Data::Str(text)) if fits_buffer(text.len(), text.capacity()) => {
            Some(std::mem::take(text).into_bytes())
        }
        Some(Data::Bytes(data)) if fits_buffer(data.len(), data.capacity()) => {
            Some(std::mem::take(data))
        }
        _ => None,
    }
}

fn decode_lossy(mut data: Value) -> Value {
    let Some(buffer) = take_buffer(&mut data) else {
        // Strict validation scans ASCII a word at a time. The lossy decoder visits each byte.
        let input = bytes(&data);
        return match std::str::from_utf8(input) {
            Ok(text) => Value::str(text),
            Err(_) => Value::str(String::from_utf8_lossy(input)),
        };
    };
    match String::from_utf8(buffer) {
        Ok(text) => Value::str(text),
        Err(error) => Value::str(String::from_utf8_lossy(error.as_bytes())),
    }
}

fn byte_conversions(method: &str) -> Option<Native> {
    Some(match method {
        "from_hex" => {
            optional!(|a| { decode_hex(a.value(0).as_str()).map(from_bytes) })
        }
        "from_base64" => {
            optional!(|a| { base64::STANDARD.decode(a.value(0).as_str()).map(from_bytes) })
        }
        "from_base64_url" => {
            optional!(|a| { base64::URL.decode(a.value(0).as_str()).map(from_bytes) })
        }
        "to_base64" => native!(|a| Value::str(base64::STANDARD.encode(bytes(&a.value(0))))),
        "to_base64_url" => native!(|a| Value::str(base64::URL.encode(bytes(&a.value(0))))),
        "to_hex" => native!(|a| Value::str(encode_hex(bytes(&a.value(0))))),
        "to_list" => native!(|a| {
            Value::list(bytes(&a.value(0)).iter().map(|byte| Value::int((*byte).into())).collect())
        }),
        "to_str_lossy" => native!(|a| decode_lossy(a.value(0))),
        "to_str" => optional!(|a| {
            let mut data = a.value(0);
            match take_buffer(&mut data) {
                Some(buffer) => String::from_utf8(buffer).ok().map(Value::str),
                None => std::str::from_utf8(bytes(&data)).ok().map(Value::str),
            }
        }),
        _ => return None,
    })
}

fn option(method: &str) -> Option<Native> {
    fn inner(value: &Value) -> Option<Value> {
        value.fields().first().cloned()
    }
    Some(match method {
        "is_some" => native!(|a| Value::bool(inner(&a.value(0)).is_some())),
        "is_none" => native!(|a| Value::bool(inner(&a.value(0)).is_none())),
        "unwrap_or" => native!(|a| {
            let (option, other) = (a.value(0), a.value(1));
            inner(&option).unwrap_or(other)
        }),
        "or" => native!(|a| {
            let (option, other) = (a.value(0), a.value(1));
            if inner(&option).is_some() { option } else { other }
        }),
        "map" => optional!(|a| {
            let (option, change) = (a.value(0), a.value(1));
            inner(&option).map(|value| call_value(&change, [value]))
        }),
        "or_error" => native!(|a| {
            let (option, error) = (a.value(0), a.value(1));
            inner(&option).unwrap_or_else(|| Value::err(error))
        }),
        _ => return None,
    })
}

fn fallible(method: &str) -> Option<Native> {
    Some(match method {
        "is_ok" => native!(|a| Value::bool(!a.value(0).is_err())),
        "is_err" => native!(|a| Value::bool(a.value(0).is_err())),
        "ok" => optional!(|a| {
            let value = a.value(0);
            (!value.is_err()).then_some(value)
        }),
        "unwrap_or" => native!(|a| {
            let (value, other) = (a.value(0), a.value(1));
            if value.is_err() { other } else { value }
        }),
        "map_err" => native!(|a| {
            let (value, change) = (a.value(0), a.value(1));
            if value.is_err() {
                Value::err(call_value(&change, [value.fields()[0].clone()]))
            } else {
                value
            }
        }),
        _ => return None,
    })
}

fn reversed_list(mut list: Value) -> Value {
    if !list.is_shared() {
        let items = list_mut(&mut list);
        if fits_buffer(items.len(), items.capacity()) {
            items.reverse();
            return list;
        }
    }
    Value::list(list.as_list().iter().rev().cloned().collect())
}

fn list(method: &str) -> Option<Native> {
    Some(match method {
        "len" => native!(|a| len(a.value(0).as_list().len())),
        "is_empty" => native!(|a| Value::bool(a.value(0).as_list().is_empty())),
        "get" => optional!(|a| {
            let (list, index) = (a.value(0), a.value(1));
            index_of(&index).and_then(|index| list.as_list().get(index)).cloned()
        }),
        "first" => optional!(|a| a.value(0).as_list().first().cloned()),
        "last" => optional!(|a| a.value(0).as_list().last().cloned()),
        "slice" => slice_method(),
        "take" => native!(|a| {
            let (list, count) = (a.value(0), a.value(1));
            let length = list.as_list().len();
            slice(list, 0..count_of(&count).min(length), length)
        }),
        "skip" => native!(|a| {
            let (list, count) = (a.value(0), a.value(1));
            let length = list.as_list().len();
            slice(list, count_of(&count).min(length)..length, length)
        }),
        "reversed" => native!(|a| reversed_list(a.value(0))),
        "repeat" => {
            native!(|a| {
                let count = count_of(&a.value(1));
                Value::list(repeat(a.value(0).as_list(), count, |size| {
                    format!("a list of {size} items")
                }))
            })
        }
        "contains" => native!(|a| Value::bool(a.value(0).as_list().contains(&a.value(1)))),
        "push" => native!(|a| {
            list_mut(a.place(0)).push(a.value(1));
            changed()
        }),
        "pop" => optional!(|a| list_mut(a.place(0)).pop()),
        "overwrite" => overwrite_method(),
        "fill" => native!(|a| {
            let (start, count, value) = (a.value(1), a.value(2), a.value(3));
            let data = a.place(0);
            let range = fill_range(&start, &count, data.as_list().len(), "items");
            if !range.is_empty() {
                list_mut(data)[range].fill(value);
            }
            changed()
        }),
        "insert" => native!(|a| {
            let (index, value) = (a.value(1), a.value(2));
            let items = list_mut(a.place(0));
            match index_of(&index).filter(|index| *index <= items.len()) {
                Some(index) => items.insert(index, value),
                None => missing_item(a.place(0), &index),
            }
            changed()
        }),
        "remove" => native!(|a| {
            let index = a.value(1);
            let items = list_mut(a.place(0));
            match index_of(&index).filter(|index| *index < items.len()) {
                Some(index) => items.remove(index),
                None => missing_item(a.place(0), &index),
            }
        }),
        "map" => native!(|a| {
            let (list, change) = (a.value(0), a.value(1));
            let items = list.as_list().iter().map(|item| call_value(&change, [item.clone()]));
            Value::list(items.collect())
        }),
        "filter" => native!(|a| {
            let (list, keep) = (a.value(0), a.value(1));
            Value::list(
                list.as_list().iter().filter(|item| is_true(&keep, item)).cloned().collect(),
            )
        }),
        "find" => optional!(|a| {
            let (list, matches) = (a.value(0), a.value(1));
            list.as_list().iter().find(|item| is_true(&matches, item)).cloned()
        }),
        "position" => optional!(|a| {
            let (list, matches) = (a.value(0), a.value(1));
            list.as_list().iter().position(|item| is_true(&matches, item)).map(len)
        }),
        "partition_point" => native!(|a| {
            let (list, matches) = (a.value(0), a.value(1));
            len(list.as_list().partition_point(|item| is_true(&matches, item)))
        }),
        "enumerate" => native!(|a| {
            let list = a.value(0);
            let items = list.as_list().iter().enumerate();
            Value::list(items.map(|(index, item)| pair(len(index), item.clone())).collect())
        }),
        "zip" => native!(|a| {
            let (left, right) = (a.value(0), a.value(1));
            let items = left.as_list().iter().zip(right.as_list());
            Value::list(items.map(|(a, b)| pair(a.clone(), b.clone())).collect())
        }),
        "min_by" => optional!(|a| best_by(&a.value(0), &a.value(1), Ordering::Less)),
        "max_by" => optional!(|a| best_by(&a.value(0), &a.value(1), Ordering::Greater)),
        "any" => native!(|a| {
            let (list, matches) = (a.value(0), a.value(1));
            Value::bool(list.as_list().iter().any(|item| is_true(&matches, item)))
        }),
        "all" => native!(|a| {
            let (list, matches) = (a.value(0), a.value(1));
            Value::bool(list.as_list().iter().all(|item| is_true(&matches, item)))
        }),
        "fold" => native!(|a| {
            let (list, start, combine) = (a.value(0), a.value(1), a.value(2));
            let items = list.as_list().iter();
            items.fold(start, |sum, item| call_value(&combine, [sum, item.clone()]))
        }),
        "sorted_by" => native!(|a| sorted_by(a.value(0), Some(&a.value(1)))),
        "join" => native!(|a| {
            let (list, separator) = (a.value(0), a.value(1));
            let parts: Vec<_> = list.as_list().iter().map(show).collect();
            Value::str(parts.join(separator.as_str()))
        }),
        _ => return None,
    })
}

fn map_functions(method: &str) -> Option<Native> {
    Some(match method {
        "from" => native!(|a| {
            let pair = |entry: &Value| (entry.fields()[0].clone(), entry.fields()[1].clone());
            Value::map(a.value(0).as_list().iter().map(pair).collect())
        }),
        "len" => native!(|a| len(map(&a.value(0)).len())),
        "is_empty" => native!(|a| Value::bool(map(&a.value(0)).is_empty())),
        "get" => optional!(|a| map(&a.value(0)).get(&a.value(1)).cloned()),
        "has" => native!(|a| Value::bool(map(&a.value(0)).contains_key(&a.value(1)))),
        "keys" => native!(|a| Value::list(map(&a.value(0)).keys().cloned().collect())),
        "values" => native!(|a| Value::list(map(&a.value(0)).values().cloned().collect())),
        "entries" => native!(|a| {
            let all = a.value(0);
            let entries = map(&all).iter().map(|(key, value)| pair(key.clone(), value.clone()));
            Value::list(entries.collect())
        }),
        "insert" => optional!(|a| {
            let (key, value) = (a.value(1), a.value(2));
            map_mut(a.place(0)).insert(key, value)
        }),
        // The other entries keep their order.
        "remove" => optional!(|a| map_mut(a.place(0)).remove(&a.value(1))),
        _ => return None,
    })
}

fn set_functions(method: &str) -> Option<Native> {
    Some(match method {
        "from" => native!(|a| {
            let items = a.value(0).as_list().iter().map(|item| (item.clone(), ())).collect();
            Value::set(items)
        }),
        "len" => native!(|a| len(set(&a.value(0)).len())),
        "is_empty" => native!(|a| Value::bool(set(&a.value(0)).is_empty())),
        "has" => native!(|a| Value::bool(set(&a.value(0)).contains_key(&a.value(1)))),
        "values" => native!(|a| Value::list(set(&a.value(0)).keys().cloned().collect())),
        "insert" => native!(|a| Value::bool(set_mut(a.place(0)).insert(a.value(1), ()).is_none())),
        "remove" => {
            native!(|a| Value::bool(set_mut(a.place(0)).remove(&a.value(1)).is_some()))
        }
        _ => return None,
    })
}

fn range(method: &str) -> Option<Native> {
    Some(match method {
        "next" => native!(|a| next_in_range(a.place(0))),
        "to_list" => native!(|a| Value::list(ints(&a.value(0)).collect())),
        "reversed" => native!(|a| {
            let mut items: Vec<_> = ints(&a.value(0)).collect();
            items.reverse();
            Value::list(items)
        }),
        "step_by" => native!(|a| Value::list(steps(&a.value(0), &a.value(1)))),
        "map" => native!(|a| {
            let change = a.value(1);
            Value::list(ints(&a.value(0)).map(|int| call_value(&change, [int])).collect())
        }),
        "filter" => native!(|a| {
            let keep = a.value(1);
            Value::list(ints(&a.value(0)).filter(|int| is_true(&keep, int)).collect())
        }),
        "find" => optional!(|a| {
            let matches = a.value(1);
            ints(&a.value(0)).find(|int| is_true(&matches, int))
        }),
        "any" => native!(|a| {
            let matches = a.value(1);
            Value::bool(ints(&a.value(0)).any(|int| is_true(&matches, &int)))
        }),
        "all" => native!(|a| {
            let matches = a.value(1);
            Value::bool(ints(&a.value(0)).all(|int| is_true(&matches, &int)))
        }),
        _ => return None,
    })
}

/// The ints of a range, without a list of them.
fn ints(range: &Value) -> impl std::iter::Iterator<Item = Value> {
    let [start, end] = range.fields() else { unreachable!("a range has a start and an end") };
    let (mut next, end) = (start.clone(), end.clone());
    std::iter::from_fn(move || advance(&mut next, &end))
}

fn steps(range: &Value, step: &Value) -> Vec<Value> {
    if compare(step, &Value::int(1)) == Some(Ordering::Less) {
        panic(format!("the step {} is less than 1", show(step)));
    }
    let [start, end] = range.fields() else { unreachable!("a range has a start and an end") };
    let mut next = start.clone();
    let mut items = Vec::new();
    while compare(&next, end) == Some(Ordering::Less) {
        let after = number::add(&next, step);
        items.push(std::mem::replace(&mut next, after));
    }
    items
}

fn next_in_range(range: &mut Value) -> Value {
    let Some(Data::Record { fields, .. }) = range.data_mut() else {
        unreachable!("the type checker allows only a range here")
    };
    let [next, end] = &mut **fields else { unreachable!("a range has a start and an end") };
    Value::option(advance(next, end))
}

/// Takes the first int of a range.
fn advance(next: &mut Value, end: &Value) -> Option<Value> {
    if let (Some(position), Some(end)) = (next.as_small(), end.as_small()) {
        return (position < end).then(|| std::mem::replace(next, Value::int(position + 1)));
    }
    if compare(next, end) != Some(Ordering::Less) {
        return None;
    }
    let after = number::add(next, &Value::int(1));
    Some(std::mem::replace(next, after))
}

/// Functions that compiled code calls for the language itself.
pub mod helper {
    use super::*;

    pub fn interpolate() -> Code {
        native!(|a| Value::str(show_all(&a.taken()))).code
    }

    pub fn list() -> Code {
        native!(|a| Value::list(a.all())).code
    }

    pub fn map() -> Code {
        native!(|a| {
            let mut entries = Ordered::default();
            let mut values = a.all().into_iter();
            while let (Some(key), Some(value)) = (values.next(), values.next()) {
                entries.insert(key, value);
            }
            Value::map(entries)
        })
        .code
    }

    pub fn range() -> Code {
        native!(|a| {
            let (start, end) = (a.value(0), range_end(a.value(1), &a.value(2)));
            Value::small_record(TypeId::RANGE, 0, [start, end])
        })
        .code
    }

    fn direct_slice(a: Args, take: fn(Value, &Value, Option<&Value>) -> Value) -> Value {
        let (whole, start) = (a.value(0), a.value(1));
        let end = a.value(2);
        let end = (end != Value::UNIT).then(|| range_end(end, &a.value(3)));
        take(whole, &start, end.as_ref())
    }

    pub fn slice() -> Code {
        native!(|a| direct_slice(a, part)).code
    }

    pub fn character_slice() -> Code {
        native!(|a| direct_slice(a, character_part)).code
    }

    pub fn first_slice_char() -> Code {
        native!(|a| direct_slice(a, first_slice_character)).code
    }

    pub fn split_length() -> Code {
        native!(|a| super::split_length(&a.value(0), &a.value(1))).code
    }

    pub fn slice_char_count() -> Code {
        native!(|a| direct_slice(a, count_slice_characters)).code
    }

    pub fn character_prefix() -> Code {
        native!(|a| {
            let text = a.value(0);
            let count = count_of(&a.value(1));
            let length = text.as_str().len();
            let end = byte_offset(text.as_str(), count, TextUnit::Scalar).unwrap_or(length);
            super::slice(text, 0..end, length)
        })
        .code
    }

    pub fn text_byte() -> Code {
        native!(|a| {
            let text = a.value(0);
            let data = text.as_str().as_bytes();
            let index = a.value(1);
            byte_at(data, &index).unwrap_or_else(|| outside_bytes(&index, data.len()))
        })
        .code
    }

    pub fn index() -> Code {
        native!(|a| item_at(&a.value(0), &a.value(1))).code
    }

    pub fn iterate() -> Code {
        native!(|a| {
            let values = a.value(0);
            let mut items: Vec<Value> = match values.data() {
                Some(Data::Str(_)) => {
                    return Value::object(Data::Iterator(Iterator::Chars(values, 0)));
                }
                Some(Data::Set(items)) => items.keys().cloned().collect(),
                Some(Data::Map(entries)) => {
                    entries.iter().map(|(key, value)| pair(key.clone(), value.clone())).collect()
                }
                _ => {
                    let [start, end] = values.fields() else { unreachable!("it is a range") };
                    let range = Iterator::Range(start.clone(), end.clone());
                    return Value::object(Data::Iterator(range));
                }
            };
            items.reverse();
            Value::object(Data::Iterator(Iterator::Items(items)))
        })
        .code
    }

    /// The next item, or the word 0 at the end.
    pub fn next() -> Code {
        extern "C-unwind" fn next(first: *mut u64, count: usize) -> u64 {
            let args = Args::new(first, count);
            let item = match args.place(0).data_mut() {
                Some(Data::Iterator(Iterator::Items(items))) => items.pop(),
                Some(Data::Iterator(Iterator::Chars(text, offset))) => {
                    text.as_str()[*offset..].chars().next().map(|scalar| {
                        *offset += scalar.len_utf8();
                        character(scalar)
                    })
                }
                Some(Data::Iterator(Iterator::Range(next, end))) => advance(next, end),
                _ => unreachable!("only `iterate` makes an iterator"),
            };
            item.map_or(0, Value::into_word)
        }
        next
    }

    /// The value of a key of a map, or the word 0.
    pub fn find() -> Code {
        extern "C-unwind" fn find(first: *mut u64, count: usize) -> u64 {
            let args = Args::new(first, count);
            let (entries, key) = (args.value(0), args.value(1));
            super::map(&entries).get(&key).cloned().map_or(0, Value::into_word)
        }
        find
    }

    /// Removes the last item of a list. It is the word 0 when there is none.
    pub fn pop() -> Code {
        extern "C-unwind" fn pop(first: *mut u64, count: usize) -> u64 {
            let args = Args::new(first, count);
            list_mut(args.place(0)).pop().map_or(0, Value::into_word)
        }
        pop
    }

    /// The first argument has parameters, and the others are their types.
    pub fn shape() -> Code {
        native!(|a| {
            let all = a.all();
            let args: Vec<_> = all[1..].iter().map(|arg| Shape::from_value(arg).clone()).collect();
            Shape::from_value(&all[0]).substitute(&args).into_value()
        })
        .code
    }

    pub fn contract_failed() -> Code {
        native!(|a| break_contract(a.value(0).as_str())).code
    }

    pub fn set_byte() -> Code {
        native!(|a| {
            let (index, byte) = (a.value(1), byte_of(&a.value(2)));
            let data = a.place(0);
            match index_of(&index).filter(|index| *index < bytes(data).len()) {
                Some(index) => bytes_mut(data)[index] = byte,
                None => missing_item(data, &index),
            }
            changed()
        })
        .code
    }

    pub fn assert_failed() -> Code {
        native!(|a| {
            let values = a.all();
            let mut message = format!("the assertion is false: {}", values[0].as_str());
            if let [_, left, right] = &values[..] {
                message += &format!(
                    "\n  left:  {}\n  right: {}",
                    show_quoted_value(left),
                    show_quoted_value(right)
                );
            }
            panic(message)
        })
        .code
    }
}

/// Operations that compiled code calls when its own fast path does not apply. They have fixed
/// arguments in registers.
pub mod operation {
    use super::*;

    macro_rules! binary {
        ($name:ident, $work:expr) => {
            pub extern "C-unwind" fn $name(left: Value, right: Value) -> Value {
                let work: fn(&Value, &Value) -> Value = $work;
                work(&left, &right)
            }
        };
    }

    #[inline(always)]
    fn floats(left: &Value, right: &Value, work: fn(f64, f64) -> f64) -> Option<Value> {
        Some(Value::float(work(left.as_float()?, right.as_float()?)))
    }

    macro_rules! arithmetic {
        ($name:ident, $floats:expr, $work:expr) => {
            pub extern "C-unwind" fn $name(left: Value, right: Value) -> Value {
                let work: fn(&Value, &Value) -> Value = $work;
                floats(&left, &right, $floats).unwrap_or_else(|| work(&left, &right))
            }
        };
    }

    pub extern "C-unwind" fn add(mut left: Value, right: Value) -> Value {
        if let Some(result) = floats(&left, &right, |a, b| a + b) {
            return result;
        }
        if !left.is_shared() && append(&mut left, &right) {
            return left;
        }
        match (left.data(), right.data()) {
            // Often `left` is the constant that a variable starts with.
            (Some(Data::Str(a)), Some(Data::Str(_))) if a.is_empty() => right,
            (Some(Data::Bytes(a)), Some(Data::Bytes(_))) if a.is_empty() => right,
            (Some(Data::List(a)), Some(Data::List(_))) if a.is_empty() => right,
            (Some(Data::Str(a)), Some(Data::Str(b))) => Value::str([&**a, &**b].concat()),
            (Some(Data::Bytes(a)), Some(Data::Bytes(b))) => {
                Value::object(Data::Bytes([&**a, &**b].concat()))
            }
            (Some(Data::List(a)), Some(Data::List(b))) => Value::list([&a[..], &b[..]].concat()),
            _ => number::add(&left, &right),
        }
    }

    /// Whether the values are text, bytes or lists, so `left` now also has the contents of `right`.
    fn append(left: &mut Value, right: &Value) -> bool {
        match (left.data_mut(), right.data()) {
            (Some(Data::Str(a)), Some(Data::Str(b))) => a.push_str(b),
            (Some(Data::Bytes(a)), Some(Data::Bytes(b))) => a.extend_from_slice(b),
            (Some(Data::List(a)), Some(Data::List(b))) => a.extend_from_slice(b),
            _ => return false,
        }
        true
    }

    arithmetic!(subtract, |a, b| a - b, number::subtract);
    arithmetic!(multiply, |a, b| a * b, number::multiply);
    arithmetic!(divide, |a, b| a / b, |a, b| number::divide(a, b)
        .unwrap_or_else(|| panic("division by zero")));
    binary!(remainder, |a, b| number::remainder(a, b).unwrap_or_else(|| panic("division by zero")));
    binary!(equal, |a, b| Value::bool(a == b));
    binary!(not_equal, |a, b| Value::bool(a != b));
    binary!(less, |a, b| Value::bool(compare(a, b) == Some(Ordering::Less)));
    binary!(less_equal, |a, b| Value::bool(compare(a, b).is_some_and(Ordering::is_le)));
    binary!(greater, |a, b| Value::bool(compare(a, b) == Some(Ordering::Greater)));
    binary!(greater_equal, |a, b| Value::bool(compare(a, b).is_some_and(Ordering::is_ge)));

    pub extern "C-unwind" fn float(value: f64) -> Value {
        Value::float(value)
    }

    /// # Safety
    /// Both addresses have `length` bytes.
    pub unsafe extern "C-unwind" fn same_bytes(
        left: *const u8,
        right: *const u8,
        length: usize,
    ) -> bool {
        // SAFETY: see above.
        let [left, right] =
            [left, right].map(|start| unsafe { std::slice::from_raw_parts(start, length) });
        left == right
    }

    pub extern "C-unwind" fn negate(value: Value) -> Value {
        number::negate(&value)
    }

    pub extern "C-unwind" fn free(value: Value) {
        drop(value);
    }

    pub extern "C-unwind" fn stack_overflow() -> ! {
        panic(crate::code::STACK_IS_FULL)
    }

    pub extern "C-unwind" fn type_of(value: &Value) -> u32 {
        value.type_id().0
    }

    /// The code of a trait method for the type of this value.
    pub extern "C-unwind" fn find_method(value: &Value, method: u32) -> usize {
        crate::code::method(value.type_id(), method)
    }

    /// Builds a constant on its first use in this thread, and keeps it.
    pub extern "C-unwind" fn constant(index: usize) -> u64 {
        crate::code::constant(index)
    }

    /// # Safety
    /// `record` is the address of a live variable, and `args` has `count` owned words.
    pub unsafe extern "C-unwind" fn field_address(record: &mut Value, index: usize) -> *mut Value {
        match record.data_mut() {
            Some(Data::Record { fields, .. }) => &raw mut fields[index],
            _ => unreachable!("only a record has fields"),
        }
    }

    pub extern "C-unwind" fn item_address(
        collection: &mut Value,
        index: Value,
        create: bool,
    ) -> *mut Value {
        let exists = match collection.data() {
            Some(Data::Map(entries)) => create || entries.contains_key(&index),
            Some(Data::List(items)) => index_of(&index).is_some_and(|index| index < items.len()),
            _ => false,
        };
        if !exists {
            missing_item(collection, &index);
        }
        match collection.data_mut() {
            Some(Data::Map(entries)) => &raw mut *entries.get_or_insert(index, Value::UNIT),
            Some(Data::List(items)) => &raw mut items[index_of(&index).expect("it is in the list")],
            _ => unreachable!("only a list or a map has items"),
        }
    }

    /// Builds a record from the arguments in the outgoing area.
    ///
    /// # Safety
    /// `first` has `count` owned words.
    pub unsafe extern "C-unwind" fn record(
        first: *mut u64,
        count: usize,
        ty: u32,
        variant: u32,
    ) -> Value {
        // SAFETY: as the caller promises.
        unsafe { Value::record_of(TypeId(ty), variant, first, count) }
    }

    /// # Safety
    /// `first` has `count` owned words, and `code` is the address of a compiled closure.
    pub unsafe extern "C-unwind" fn closure(first: *mut u64, count: usize, code: usize) -> Value {
        // SAFETY: as the caller promises.
        unsafe { Value::closure_of(code, first, count) }
    }

    /// The code address of a function value.
    pub extern "C-unwind" fn code_of(function: &Value) -> usize {
        match function.data() {
            Some(Data::Closure { code, .. }) => *code,
            _ => unreachable!("the type checker allows only a function here"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: Vec<Value>) -> Value {
        let native = find("std::prelude", name).unwrap_or_else(|| panic!("{name} is missing"));
        let mut words: Vec<u64> = args.into_iter().map(Value::into_word).collect();
        // SAFETY: the words are owned and the result is a new value.
        unsafe { Value::from_word((native.code)(words.as_mut_ptr(), words.len())) }
    }

    /// Calls a function that changes its first argument, and returns the result and the new value.
    fn change(name: &str, mut place: Value, args: Vec<Value>) -> (String, String) {
        let native = find("std::prelude", name).unwrap();
        let mut words = vec![&raw mut place as u64];
        words.extend(args.into_iter().map(Value::into_word));
        // SAFETY: as in `call`; the first word is the address of a live value.
        let result = unsafe { Value::from_word((native.code)(words.as_mut_ptr(), words.len())) };
        (show(&result), show(&place))
    }

    fn ints(values: &[i64]) -> Value {
        Value::list(values.iter().map(|value| Value::int(*value)).collect())
    }

    fn message(work: impl FnOnce() + std::panic::UnwindSafe) -> String {
        let payload = std::panic::catch_unwind(work).unwrap_err();
        payload.downcast_ref::<crate::code::Panic>().unwrap().message.clone()
    }

    #[test]
    fn utf8_conversions_move_owned_buffers() {
        let text = Value::str("é🎯");
        let start = text.as_str().as_ptr();
        let data = call("str::to_bytes", vec![text]);
        assert_eq!(bytes(&data).as_ptr(), start);
        let decoded = call("bytes::to_str_lossy", vec![data]);
        assert_eq!(decoded.as_str().as_ptr(), start);
        let data = call("str::to_bytes", vec![decoded]);
        let strict = call("bytes::to_str", vec![data]);
        assert_eq!(strict.fields()[0].as_str().as_ptr(), start);
    }

    #[test]
    fn unchanged_trims_share_text_storage() {
        let original = Value::str("é had a 😀");
        for method in ["str::trim", "str::trim_start", "str::trim_end"] {
            let trimmed = call(method, vec![original.clone()]);
            assert!(std::ptr::eq(trimmed.as_str(), original.as_str()), "{method}");
        }
    }

    #[test]
    fn text_functions() {
        let text = |value: &str| Value::str(value);
        assert_eq!(show(&call("str::chars", vec![text("aé")])), r#"["a", "é"]"#);
        assert_eq!(
            show(&call("str::split_once", vec![text("a=b=c"), text("=")])),
            r#"Some(("a", "b=c"))"#
        );
        assert_eq!(show(&call("str::char_count", vec![text("aé")])), "2");
        assert_eq!(show(&call("str::byte_len", vec![text("aé")])), "3");
        assert_eq!(show(&call("str::strip_prefix", vec![text("ab"), text("x")])), "None");
        let character = |number| show(&call("str::from_code_point", vec![Value::int(number)]));
        assert_eq!(
            [0x27, 0xe9, 0xd800, -1].map(character),
            [r#"Some("'")"#, r#"Some("é")"#, "None", "None"]
        );
        let all = |numbers| show(&call("str::from_code_points", vec![ints(numbers)]));
        assert_eq!(
            [&[0x61, 0xe9, 0x1f600][..], &[], &[0x61, 0xd800], &[-1]].map(all),
            [r#"Some("aé😀")"#, r#"Some("")"#, "None", "None"]
        );
        let hex = |digits| show(&call("int::parse_hex", vec![text(digits)]));
        assert_eq!(["2F", "", "-1", "0x1"].map(hex), ["Some(47)", "None", "None", "None"]);
        let octal = |digits| show(&call("int::parse_octal", vec![text(digits)]));
        assert_eq!(["0644", "", "-1", "8"].map(octal), ["Some(420)", "None", "None", "None"]);
    }

    #[test]
    fn reversal_reuses_an_owned_list_buffer() {
        let items = ints(&[2, 3, 5]);
        let original = items.as_list().as_ptr();
        let reversed = call("List::reversed", vec![items]);
        assert_eq!(reversed.as_list().as_ptr(), original);
        assert_eq!(show(&reversed), "[5, 3, 2]");
    }

    #[test]
    fn list_functions() {
        assert_eq!(show(&call("List::take", vec![ints(&[1, 2, 3]), Value::int(-1)])), "[]");
        assert_eq!(show(&call("List::skip", vec![ints(&[1, 2, 3]), Value::int(9)])), "[]");
        assert_eq!(
            change("List::insert", ints(&[1, 3]), vec![Value::int(1), Value::int(2)]),
            ("()".into(), "[1, 2, 3]".into())
        );
        assert_eq!(change("List::pop", ints(&[1, 3]), vec![]), ("Some(3)".into(), "[1]".into()));
        let wrong = message(|| {
            change("List::remove", ints(&[1]), vec![Value::int(1)]);
        });
        assert_eq!(wrong, "the index 1 is outside a list of length 1");
    }

    #[test]
    fn maps_keep_their_order() {
        let map = || {
            let entries = [("b", 1), ("a", 2), ("c", 3)]
                .map(|(key, value)| (Value::str(key), Value::int(value)));
            Value::map(entries.into_iter().collect())
        };
        assert_eq!(show(&call("Map::keys", vec![map()])), r#"["b", "a", "c"]"#);
        assert_eq!(
            change("Map::remove", map(), vec![Value::str("b")]),
            ("Some(1)".into(), r#"["a": 2, "c": 3]"#.into())
        );
        assert_eq!(
            change("Map::insert", map(), vec![Value::str("a"), Value::int(5)]).1,
            r#"["b": 1, "a": 5, "c": 3]"#
        );
    }

    #[test]
    fn division_by_zero_panics() {
        for name in ["int::div", "int::div_rem"] {
            assert_eq!(
                message(|| drop(call(name, vec![Value::int(1), Value::int(0)]))),
                "division by zero"
            );
        }
    }
}
