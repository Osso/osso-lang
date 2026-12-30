//! Checks the contract of a function on generated arguments.
//!
//! The arguments are the same in each run, so a failure repeats and a pass can be reused. They are
//! small: an `int` has no overflow, and a large number would only make loops long.

use crate::code::{self, Panic};
use crate::number;
use crate::operations::{describe, type_info};
use crate::reflect::Shape;
use crate::value::{Data, TypeId, Value};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Input {
    pub name: String,
    pub shape: Shape,
}

pub enum Checked {
    Holds,
    /// The check had only this number of inputs that meet `requires`, so it says little.
    TooFew(usize),
    Broken(String),
}

/// The check stops after this number of inputs that meet `requires`, or of all inputs.
const ENOUGH: usize = 500;
const MOST: usize = 10_000;
/// With fewer inputs than this, the check says little.
const LEAST: usize = 20;
const TIME: Duration = Duration::from_secs(2);
/// The largest number, and the number of inputs before each larger one.
const MAX_SIZE: usize = 100;
const INPUTS_PER_SIZE: usize = 5;
const MAX_ITEMS: usize = 8;
/// The most items in one input from lengths that `requires` names.
const MAX_NAMED_ITEMS: usize = 4096;
/// A value with more levels is given up.
const MAX_DEPTH: usize = 10;

/// Calls the function at `code`, which checks its own contract. The thread must be running a
/// program. `numbers` are those that `requires` names, such as 32 in `key.len() == 32`.
pub fn check(code: usize, inputs: &[Input], numbers: &[i64]) -> Checked {
    let start = Instant::now();
    // The others are frequent without this.
    let named: Vec<i64> =
        numbers.iter().copied().filter(|number| *number > MAX_ITEMS as i64).collect();
    let mut accepted = 0;
    for case in 0..MOST {
        // Lists are short, so a position in one needs small numbers.
        let size = if case % 2 == 0 {
            (case / INPUTS_PER_SIZE).min(MAX_SIZE)
        } else {
            case / 2 % (MAX_ITEMS + 1)
        };
        // A number can also be a limit, as in `byte < 256`, where such a length does not help.
        let named = if case % 4 < 2 { &named[..] } else { &[] };
        let mut source = Source {
            state: case as u64,
            size,
            named,
            room: MAX_NAMED_ITEMS,
            known: named.to_vec(),
        };
        let args: Option<Vec<Value>> =
            inputs.iter().map(|input| source.value(&input.shape, 0)).collect();
        let Some(args) = args else { continue };
        match call(code, &args) {
            Call::Rejected => {}
            Call::Returned => accepted += 1,
            Call::Panicked(panic) => return Checked::Broken(smallest(code, inputs, args, panic)),
        }
        if accepted == ENOUGH || start.elapsed() > TIME {
            break;
        }
    }
    if accepted < LEAST { Checked::TooFew(accepted) } else { Checked::Holds }
}

/// Calls the function with one input. Gives the failure, if there is one.
pub fn check_input(code: usize, inputs: &[Input], args: Vec<Value>) -> Option<String> {
    match call(code, &args) {
        Call::Panicked(panic) => Some(smallest(code, inputs, args, panic)),
        Call::Returned | Call::Rejected => None,
    }
}

enum Call {
    Returned,
    /// The arguments do not meet the `requires` of the function itself.
    Rejected,
    Panicked(Panic),
}

fn call(code: usize, args: &[Value]) -> Call {
    let args = args.to_vec();
    let payload = match catch_unwind(AssertUnwindSafe(|| drop(code::call_with(code, args)))) {
        Ok(()) => return Call::Returned,
        Err(payload) => payload,
    };
    let panic = *payload.downcast::<Panic>().unwrap_or_else(|other| resume_unwind(other));
    if panic.is_requires && calls(&panic.trace) <= 1 {
        Call::Rejected
    } else {
        Call::Panicked(panic)
    }
}

fn calls(trace: &str) -> usize {
    trace.lines().filter(|line| line.starts_with("  at ")).count()
}

/// Makes the arguments smaller while the call still fails, and describes the failure.
fn smallest(code: usize, inputs: &[Input], mut args: Vec<Value>, mut panic: Panic) -> String {
    let start = Instant::now();
    while let Some((smaller, reason)) = smaller_failure(code, inputs, &args, start) {
        (args, panic) = (smaller, reason);
    }
    // When the function itself fails, the trace has its variables too, except in a release build.
    let is_direct = calls(&panic.trace) == 1;
    let is_shown =
        |text: &String| !is_direct || !panic.trace.lines().any(|line| line.trim_start() == text);
    let values = inputs.iter().zip(&args);
    let lines =
        values.map(|(input, value)| format!("{} = {}", input.name, describe(value, usize::MAX)));
    let lines: String = lines.filter(is_shown).map(|line| format!("\n    {line}")).collect();
    let input = if lines.is_empty() { lines } else { format!("\n  with the input:{lines}") };
    format!("{}{input}\n{}", panic.message, panic.trace)
}

fn smaller_failure(
    code: usize,
    inputs: &[Input],
    args: &[Value],
    start: Instant,
) -> Option<(Vec<Value>, Panic)> {
    for (index, input) in inputs.iter().enumerate() {
        for value in smaller(&input.shape, &args[index]) {
            if start.elapsed() > TIME {
                return None;
            }
            let mut next = args.to_vec();
            next[index] = value;
            if let Call::Panicked(panic) = call(code, &next) {
                return Some((next, panic));
            }
        }
    }
    None
}

/// Whether `check` can make values of this type. `fields` gives the shapes inside a declared type, as
/// its declaration writes them.
pub fn can_generate<'a>(shape: &'a Shape, fields: &dyn Fn(TypeId) -> Vec<&'a Shape>) -> bool {
    let mut open = vec![shape];
    // Each declaration is read once, because a generic type can contain itself with larger arguments.
    let mut seen = Vec::new();
    while let Some(shape) = open.pop() {
        match shape {
            Shape::Opaque => return false,
            Shape::Option(item) | Shape::List(item) | Shape::Set(item) => open.push(item),
            Shape::Map(entry) => open.extend([&entry.0, &entry.1]),
            Shape::Tuple(items) => open.extend(items),
            Shape::Declared(ty, args) => {
                open.extend(args);
                if !seen.contains(ty) {
                    seen.push(*ty);
                    open.extend(fields(*ty));
                }
            }
            // A parameter stands for a type argument, which has its own check.
            _ => {}
        }
    }
    true
}

const CHARS: [char; 8] = ['a', 'b', 'Z', '0', ' ', '-', '\n', 'é'];

/// Pseudorandom values up to a size.
struct Source<'a> {
    state: u64,
    size: usize,
    /// Large numbers of `requires`, which can be the length that it wants.
    named: &'a [i64],
    /// How many more items such lengths can give.
    room: usize,
    /// `named`, and the numbers and lengths in this input. A `requires` often compares them, as in
    /// `i < items.len()`.
    known: Vec<i64>,
}

impl Source<'_> {
    /// SplitMix64.
    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut word = self.state;
        word = (word ^ (word >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        word = (word ^ (word >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        word ^ (word >> 31)
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }

    fn int(&mut self) -> i64 {
        let is_related = !self.known.is_empty() && self.below(2) == 0;
        let number = if is_related {
            let index = self.below(self.known.len());
            self.known[index].saturating_add(self.below(3) as i64 - 1)
        } else {
            self.below(2 * self.size + 1) as i64 - self.size as i64
        };
        self.known.push(number);
        number
    }

    /// At times, a number that `requires` names.
    fn named_count(&mut self) -> Option<usize> {
        if self.named.is_empty() || self.below(2) == 0 {
            return None;
        }
        let index = self.below(self.named.len());
        Some(self.named[index] as usize)
    }

    fn count(&mut self) -> usize {
        let count = match self.named_count() {
            Some(count) if count <= self.room => {
                self.room -= count;
                count
            }
            _ => self.below(self.size.min(MAX_ITEMS) + 1),
        };
        self.known.push(count as i64);
        count
    }

    fn string(&mut self) -> String {
        let count = self.count();
        if count <= MAX_ITEMS || self.below(2) == 0 {
            return (0..count).map(|_| CHARS[self.below(CHARS.len())]).collect();
        }
        let mut text = String::with_capacity(count);
        while text.len() < count {
            let remaining = count - text.len();
            let ch = CHARS[self.below(CHARS.len())];
            let ch = if ch.len_utf8() <= remaining { ch } else { 'a' };
            text.push(ch);
        }
        text
    }

    /// `None` when the value would have too many levels.
    fn value(&mut self, shape: &Shape, depth: usize) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        let next = depth + 1;
        Some(match shape {
            Shape::Bool => Value::bool(self.below(2) == 1),
            Shape::Int => Value::int(self.int()),
            Shape::Num => {
                let divisor = Value::int([1, 2, 3, 10][self.below(4)]);
                number::divide(&Value::int(self.int()), &divisor)?
            }
            Shape::Float => Value::float(match self.below(50) {
                0 => f64::NAN,
                1 => f64::INFINITY,
                2 => f64::NEG_INFINITY,
                _ => self.int() as f64 / [1.0, 2.0, 10.0][self.below(3)],
            }),
            Shape::Str => Value::str(self.string()),
            Shape::Bytes => {
                let count = self.count();
                Value::object(Data::Bytes((0..count).map(|_| self.next() as u8).collect()))
            }
            Shape::Option(_) if self.below(3) == 0 => Value::option(None),
            Shape::Option(item) => Value::some(self.value(item, next)?),
            Shape::List(item) => Value::list(self.items(item, next)?),
            Shape::Set(item) => {
                let items = self.items(item, next)?;
                Value::set(items.into_iter().map(|item| (item, ())).collect())
            }
            Shape::Map(entry) => {
                let keys = self.items(&entry.0, next)?;
                let entries: Option<_> =
                    keys.into_iter().map(|key| Some((key, self.value(&entry.1, next)?))).collect();
                Value::map(entries?)
            }
            Shape::Tuple(items) => {
                let fields =
                    items.iter().map(|item| self.value(item, next)).collect::<Option<_>>()?;
                Value::record(TypeId::TUPLE, 0, fields)
            }
            Shape::Declared(ty, args) => {
                let variants = &type_info(*ty).variants;
                let variant = self.below(variants.len());
                let shapes = variants[variant].shapes.iter();
                let fields = shapes
                    .map(|shape| self.value(&shape.substitute(args), next))
                    .collect::<Option<_>>()?;
                Value::record(*ty, variant as u32, fields)
            }
            Shape::Param(_) | Shape::Opaque => return None,
        })
    }

    fn items(&mut self, item: &Shape, depth: usize) -> Option<Vec<Value>> {
        // Nested lists would grow with a power of the depth.
        let count = if depth > 3 { self.count().min(1) } else { self.count() };
        (0..count).map(|_| self.value(item, depth)).collect()
    }
}

/// Values that are simpler than this one. No chain of them has a cycle.
fn smaller(shape: &Shape, value: &Value) -> Vec<Value> {
    match (shape, value.data()) {
        (Shape::Bool, _) if value.is_true() => vec![Value::FALSE],
        (Shape::Int | Shape::Num, None) => {
            smaller_ints(value.as_small().unwrap_or(0)).into_iter().map(Value::int).collect()
        }
        (Shape::Num, Some(_)) => vec![number::floor(value)],
        (Shape::Float, _) => {
            let number = value.as_float().expect("the shape is the one of the value");
            smaller_floats(number).into_iter().map(Value::float).collect()
        }
        (Shape::Str, Some(Data::Str(text))) => {
            let chars: Vec<char> = text.chars().collect();
            shorter(&chars)
                .chain(simpler_chars(&chars))
                .map(|c| Value::str(String::from_iter(c)))
                .collect()
        }
        (Shape::Bytes, Some(Data::Bytes(bytes))) => {
            shorter(bytes).map(|bytes| Value::object(Data::Bytes(bytes))).collect()
        }
        (Shape::Option(item), Some(Data::Record { fields, .. })) => {
            let inner = smaller(item, &fields[0]).into_iter().map(Value::some);
            std::iter::once(Value::option(None)).chain(inner).collect()
        }
        (Shape::List(item), Some(Data::List(items))) => {
            let shapes = vec![(**item).clone(); items.len()];
            shorter(items).chain(one_smaller(&shapes, items)).map(Value::list).collect()
        }
        (Shape::Set(_), Some(Data::Set(items))) => {
            let items: Vec<_> = items.keys().map(|item| (item.clone(), ())).collect();
            shorter(&items).map(|i| Value::set(i.into_iter().collect())).collect()
        }
        (Shape::Map(_), Some(Data::Map(entries))) => {
            let entries: Vec<_> = entries.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            shorter(&entries).map(|entries| Value::map(entries.into_iter().collect())).collect()
        }
        (Shape::Tuple(shapes), Some(Data::Record { ty, fields, .. })) => {
            one_smaller(shapes, fields).map(|fields| Value::record(*ty, 0, fields)).collect()
        }
        (Shape::Declared(ty, args), Some(Data::Record { variant, fields, .. })) => {
            let variants = &type_info(*ty).variants;
            let empty = (0..variants.len())
                .filter(|index| variants[*index].shapes.is_empty())
                .map(|index| Value::tag(*ty, index as u32));
            let shapes = &variants[*variant as usize].shapes;
            let shapes: Vec<_> = shapes.iter().map(|shape| shape.substitute(args)).collect();
            let inner = one_smaller(&shapes, fields).map(|f| Value::record(*ty, *variant, f));
            empty.chain(inner).collect()
        }
        _ => Vec::new(),
    }
}

/// Closer to 0, and positive before negative.
fn smaller_ints(number: i64) -> Vec<i64> {
    let mut found = match number {
        0 => Vec::new(),
        _ => vec![0, number / 2, number - number.signum()],
    };
    if number < 0 {
        found.push(-number);
    }
    found
}

fn smaller_floats(number: f64) -> Vec<f64> {
    if number == 0.0 {
        Vec::new()
    } else if !number.is_finite() {
        vec![0.0, 1.0]
    } else if number.fract() != 0.0 {
        vec![number.trunc()]
    } else {
        smaller_ints(number as i64).into_iter().map(|number| number as f64).collect()
    }
}

fn simpler_chars(chars: &[char]) -> impl Iterator<Item = Vec<char>> {
    (0..chars.len()).filter(|index| chars[*index] != 'a').map(move |index| {
        let mut chars = chars.to_vec();
        chars[index] = 'a';
        chars
    })
}

/// Nothing, each half, and all but one item. A long value would need too many calls without the
/// first ones.
fn shorter<T: Clone>(items: &[T]) -> impl Iterator<Item = Vec<T>> {
    let middle = items.len() / 2;
    let parts = [&items[..0], &items[..middle], &items[middle..]];
    let parts = parts.into_iter().filter(|_| items.len() > 2).map(<[T]>::to_vec);
    parts.chain((0..items.len()).map(move |index| {
        let mut items = items.to_vec();
        items.remove(index);
        items
    }))
}

fn one_smaller(shapes: &[Shape], values: &[Value]) -> impl Iterator<Item = Vec<Value>> {
    (0..values.len()).flat_map(move |index| {
        smaller(&shapes[index], &values[index]).into_iter().map(move |value| {
            let mut values = values.to_vec();
            values[index] = value;
            values
        })
    })
}
