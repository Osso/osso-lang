//! Checks the contract of a function on generated arguments.
//!
//! The arguments are the same in each run, so a failure repeats and a pass can be reused. They are
//! small: an `int` has no overflow, and a large number would only make loops long.

use crate::code::{self, Constant, Panic};
use crate::number;
use crate::operations::{describe, type_info};
use crate::reflect::Shape;
use crate::value::{Data, TypeId, Value};
use num_traits::{Signed, Zero};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Input {
    pub name: String,
    /// Whether the function changes it, for a `mut` parameter.
    pub mutable: bool,
    pub shape: Shape,
    pub hints: Hints,
}

#[derive(Clone, Default, Hash)]
pub struct Hints {
    pub literals: Vec<Constant>,
    pub lengths: Vec<Length>,
    pub equalities: Vec<Equality>,
}

#[derive(Clone, Copy, Hash)]
pub struct Length {
    pub count: usize,
    pub utf8_bytes: bool,
}

#[derive(Clone, Copy, Hash)]
pub struct Equality {
    pub earlier: usize,
    pub conditional: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub enum Checked {
    Holds,
    /// A successful check on this many inputs that met `requires`.
    Generated(usize),
    /// The check had only this number of inputs that meet `requires`, so it says little.
    TooFew(usize),
    /// The only possible call does not meet `requires`.
    NoValidCall,
    Broken(String),
}

/// The check stops after this number of inputs that meet `requires`, or of all inputs.
const ENOUGH: usize = 500;
const MOST: usize = 10_000;
/// With fewer inputs than this, the check says little.
pub const MIN_INPUTS: usize = 20;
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
    if inputs.is_empty() {
        return match call(code, inputs, &[]) {
            Call::Returned => Checked::Generated(1),
            Call::Rejected => Checked::NoValidCall,
            Call::Panicked(panic) => Checked::Broken(smallest(code, inputs, Vec::new(), panic)),
        };
    }
    let start = Instant::now();
    // The others are frequent without this.
    let named: Vec<i64> =
        numbers.iter().copied().filter(|number| *number > MAX_ITEMS as i64).collect();
    let mut accepted = 0;
    for case in 0..MOST {
        if accepted == ENOUGH || start.elapsed() >= TIME {
            break;
        }
        let Some(args) = generate_arguments(inputs, &named, case) else { continue };
        match call(code, inputs, &args) {
            Call::Rejected => {}
            Call::Returned => accepted += 1,
            Call::Panicked(panic) => return Checked::Broken(smallest(code, inputs, args, panic)),
        }
    }
    if accepted < MIN_INPUTS { Checked::TooFew(accepted) } else { Checked::Generated(accepted) }
}

fn generate_arguments(inputs: &[Input], named: &[i64], case: usize) -> Option<Vec<Value>> {
    // Lists are short, so a position in one needs small numbers.
    let size = if case.is_multiple_of(2) {
        (case / INPUTS_PER_SIZE).min(MAX_SIZE)
    } else {
        case / 2 % (MAX_ITEMS + 1)
    };
    // A number can also be a limit, as in `byte < 256`, where such a length does not help.
    let guided = case % 4 < 2;
    let named = if guided { named } else { &[] };
    let mut source =
        Source { state: case as u64, size, named, room: MAX_NAMED_ITEMS, known: named.to_vec() };
    if !guided {
        return inputs.iter().map(|input| source.value(&input.shape, 0)).collect();
    }
    if inputs.iter().any(|input| !input.hints.equalities.is_empty()) {
        return source.shared_arguments(inputs, case.is_multiple_of(4));
    }
    inputs.iter().map(|input| source.argument(input, &input.hints.lengths)).collect()
}

fn argument_groups(
    inputs: &[Input],
    mut select: impl FnMut(usize, Equality) -> bool,
) -> Vec<Vec<usize>> {
    let mut parents: Vec<_> = (0..inputs.len()).collect();
    for (i, input) in inputs.iter().enumerate() {
        for &edge in &input.hints.equalities {
            if select(i, edge) {
                let from = representative(&mut parents, i);
                parents[from] = representative(&mut parents, edge.earlier);
            }
        }
    }
    let mut groups = vec![Vec::new(); inputs.len()];
    for i in 0..parents.len() {
        let root = representative(&mut parents, i);
        groups[root].push(i);
    }
    groups.retain(|members| members.len() > 1);
    groups
}

fn representative(parents: &mut [usize], mut index: usize) -> usize {
    while parents[index] != index {
        parents[index] = parents[parents[index]];
        index = parents[index];
    }
    index
}

/// Calls the function with one input. Gives the failure, if there is one.
pub fn check_input(code: usize, inputs: &[Input], args: Vec<Value>) -> Option<String> {
    match call(code, inputs, &args) {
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

fn call(code: usize, inputs: &[Input], args: &[Value]) -> Call {
    let args = args.iter().cloned().zip(inputs.iter().map(|input| input.mutable)).collect();
    let payload = match catch_unwind(AssertUnwindSafe(|| drop(code::call_changing(code, args)))) {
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

fn shrink_groups(inputs: &[Input], args: &[Value]) -> Vec<Vec<usize>> {
    let mut conditional = false;
    let mut joined = argument_groups(inputs, |i, edge| {
        let equal = args[i] == args[edge.earlier];
        conditional |= equal && edge.conditional;
        equal
    });
    // With a == b && (b == c || c == 10), a and b may shrink without c.
    if conditional {
        for group in
            argument_groups(inputs, |i, edge| !edge.conditional && args[i] == args[edge.earlier])
        {
            if !joined.contains(&group) {
                joined.push(group);
            }
        }
    }
    joined
}

fn smaller_failure(
    code: usize,
    inputs: &[Input],
    args: &[Value],
    start: Instant,
) -> Option<(Vec<Value>, Panic)> {
    let joined = shrink_groups(inputs, args);
    for group in joined.into_iter().chain((0..inputs.len()).map(|i| vec![i])) {
        let index = group[0];
        for value in smaller(&inputs[index].shape, &args[index]) {
            if start.elapsed() > TIME {
                return None;
            }
            let mut next = args.to_vec();
            for &member in &group {
                next[member] = value.clone();
            }
            if let Call::Panicked(panic) = call(code, inputs, &next) {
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

const ASCII: [char; 7] = ['a', 'b', 'Z', '0', ' ', '-', '\n'];
const BY_WIDTH: [&[char]; 4] = [&ASCII, &['é', 'λ', 'Ж'], &['猫', '€', '中'], &['🌱', '🦀', '𐐀']];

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

    fn count(&mut self, target: Option<usize>) -> usize {
        let count = match target.or_else(|| self.named_count()) {
            Some(count) if count <= self.room => {
                self.room -= count;
                count
            }
            _ => self.below(self.size.min(MAX_ITEMS) + 1),
        };
        self.known.push(count as i64);
        count
    }

    /// In a complete group, prefer direct hints. Otherwise each independent
    /// pair halves the chance of keeping its hint.
    fn choose_source(&mut self, inputs: &[Input], group: &[usize], all: bool) -> usize {
        let hinted: Vec<_> = group
            .iter()
            .copied()
            .filter(|&i| {
                let hints = &inputs[i].hints;
                all && (!hints.literals.is_empty() || !hints.lengths.is_empty())
            })
            .collect();
        let choices = if hinted.is_empty() { group } else { &hinted };
        choices[self.below(choices.len())]
    }

    /// Draw once at the first position of each group. Later positions reuse
    /// that draw without spending more length budget.
    fn shared_arguments(&mut self, inputs: &[Input], all: bool) -> Option<Vec<Value>> {
        let mut sources: Vec<_> = (0..inputs.len()).map(|i| (i, Vec::new())).collect();
        let groups = argument_groups(inputs, |_, _| all || self.below(2) == 0);
        for group in groups {
            let first = group[0];
            let source = self.choose_source(inputs, &group, all);
            let lengths = if matches!(inputs[first].shape, Shape::Str) {
                group.iter().flat_map(|&i| inputs[i].hints.lengths.iter().copied()).collect()
            } else {
                Vec::new()
            };
            sources[first] = (source, lengths);
            for &i in &group[1..] {
                sources[i].0 = first;
            }
        }
        let mut args: Vec<Value> = Vec::with_capacity(inputs.len());
        for (source, lengths) in sources {
            let input = &inputs[source];
            let value = match args.get(source) {
                Some(previous) => previous.clone(),
                None if lengths.is_empty() => self.argument(input, &input.hints.lengths)?,
                None => self.argument(input, &lengths)?,
            };
            args.push(value);
        }
        Some(args)
    }

    fn argument(&mut self, input: &Input, lengths: &[Length]) -> Option<Value> {
        let literals = &input.hints.literals;
        if !literals.is_empty() && self.below(2) == 0 {
            let literal = &literals[self.below(literals.len())];
            let size = match literal {
                Constant::Str(text) => text.len(),
                Constant::Bytes(data) => data.len(),
                Constant::Number(_) | Constant::Float(_) => return Some(literal.value()),
                _ => unreachable!("only text, bytes and numeric literals guide arguments"),
            };
            if size <= self.room {
                self.room -= size;
                self.known.push(size as i64);
                return Some(literal.value());
            }
        }
        let target =
            (!lengths.is_empty() && self.below(2) == 0).then(|| lengths[self.below(lengths.len())]);
        if let Some(length) = target
            && matches!(input.shape, Shape::Str)
            && let Some(text) = self.paired_text(length, lengths)
        {
            return Some(Value::str(text));
        }
        self.draw(&input.shape, 0, target)
    }

    fn paired_text(&mut self, target: Length, lengths: &[Length]) -> Option<String> {
        let mut others = lengths.iter().filter(|other| other.utf8_bytes != target.utf8_bytes);
        let count = others.clone().count();
        let other = match count {
            0 => return None,
            1 => others.next()?,
            _ => others.nth(self.below(count))?,
        };
        let (bytes, chars) = if target.utf8_bytes {
            (target.count, other.count)
        } else {
            (other.count, target.count)
        };
        if bytes > self.room || chars > bytes || bytes > 4 * chars || self.below(2) == 0 {
            return None;
        }
        self.count(Some(bytes));
        let mut text = String::with_capacity(bytes);
        for left in (0..chars).rev() {
            // Leave between one and four bytes for each subsequent scalar.
            let remaining = bytes - text.len();
            let min = remaining.saturating_sub(4 * left).max(1);
            let max = (remaining - left).min(4);
            let width = min + self.below(max - min + 1);
            let choices = BY_WIDTH[width - 1];
            text.push(choices[self.below(choices.len())]);
        }
        Some(text)
    }

    fn ordinary_char(&mut self) -> char {
        let index = self.below(ASCII.len() + 1);
        if index == ASCII.len() { 'é' } else { ASCII[index] }
    }

    fn string(&mut self, target: Option<Length>) -> String {
        let direct_bytes = target.map(|t| t.utf8_bytes && t.count <= self.room);
        let count = self.count(target.map(|t| t.count));
        let bytes = direct_bytes.unwrap_or_else(|| count > MAX_ITEMS && self.below(2) != 0);
        if !bytes {
            return (0..count).map(|_| self.ordinary_char()).collect();
        }
        let mut text = String::with_capacity(count);
        while text.len() < count {
            let remaining = count - text.len();
            let ch = self.ordinary_char();
            let ch = if ch.len_utf8() <= remaining { ch } else { 'a' };
            text.push(ch);
        }
        text
    }

    /// `None` when the value would have too many levels.
    fn value(&mut self, shape: &Shape, depth: usize) -> Option<Value> {
        self.draw(shape, depth, None)
    }

    fn draw(&mut self, shape: &Shape, depth: usize, target: Option<Length>) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        let next = depth + 1;
        let length = target.map(|t| t.count);
        Some(match shape {
            Shape::Bool => Value::bool(self.below(2) == 1),
            Shape::Int => Value::int(self.int()),
            Shape::Num => {
                let divisor = Value::int([1, 2, 3, 10][self.below(4)]);
                number::divide(&Value::int(self.int()), &divisor)?
            }
            Shape::Float => Value::float(self.float()),
            Shape::Str => Value::str(self.string(target)),
            Shape::Bytes => {
                let count = self.count(length);
                Value::object(Data::Bytes((0..count).map(|_| self.next() as u8).collect()))
            }
            Shape::Option(_) if self.below(3) == 0 => Value::option(None),
            Shape::Option(item) => Value::some(self.value(item, next)?),
            Shape::List(item) => Value::list(self.items(item, next, false, length)?),
            Shape::Set(item) => {
                let items = self.items(item, next, true, length)?;
                Value::set(items.into_iter().map(|item| (item, ())).collect())
            }
            Shape::Map(entry) => self.map(entry, next, length)?,
            Shape::Tuple(items) => {
                let fields =
                    items.iter().map(|item| self.value(item, next)).collect::<Option<_>>()?;
                Value::record(TypeId::TUPLE, 0, fields)
            }
            Shape::Declared(ty, args) => self.record(*ty, args, next)?,
            Shape::Param(_) | Shape::Opaque => return None,
        })
    }

    fn float(&mut self) -> f64 {
        match self.below(50) {
            0 => f64::NAN,
            1 => f64::INFINITY,
            2 => f64::NEG_INFINITY,
            3 => -0.0,
            _ => self.int() as f64 / [1.0, 2.0, 10.0][self.below(3)],
        }
    }

    fn map(
        &mut self,
        (key, value): &(Shape, Shape),
        depth: usize,
        length: Option<usize>,
    ) -> Option<Value> {
        let keys = self.items(key, depth, true, length)?;
        let entries: Option<_> =
            keys.into_iter().map(|k| Some((k, self.value(value, depth)?))).collect();
        Some(Value::map(entries?))
    }

    fn record(&mut self, ty: TypeId, args: &[Shape], depth: usize) -> Option<Value> {
        let variants = &type_info(ty).variants;
        let variant = self.below(variants.len());
        let shapes = variants[variant].shapes.iter();
        let fields = shapes
            .map(|shape| self.value(&shape.substitute(args), depth))
            .collect::<Option<_>>()?;
        Some(Value::record(ty, variant as u32, fields))
    }

    fn items(
        &mut self,
        item: &Shape,
        depth: usize,
        keys: bool,
        target: Option<usize>,
    ) -> Option<Vec<Value>> {
        let direct = target.is_some_and(|n| n <= self.room);
        // Nested lists would grow with a power of the depth.
        let count = self.count(target);
        let count = if depth > 3 { count.min(1) } else { count };
        if keys && (direct || count > MAX_ITEMS) && matches!(item, Shape::Int) {
            return Some(self.distinct_keys(count));
        }
        (0..count).map(|_| self.value(item, depth)).collect()
    }

    /// Keep related draws in order. Fill only the missing keys without replacement.
    fn distinct_keys(&mut self, count: usize) -> Vec<Value> {
        let mut seen = std::collections::HashSet::with_capacity(count);
        let mut keys = Vec::with_capacity(count);
        for _ in 0..count {
            let key = self.int();
            if seen.insert(key) {
                keys.push(Value::int(key));
            }
        }
        if keys.len() < count {
            let limit = self.size.max(count) as i64;
            let mut pool: Vec<_> = (-limit..=limit).filter(|k| !seen.contains(k)).collect();
            while keys.len() < count {
                let key = pool.swap_remove(self.below(pool.len()));
                self.known.push(key);
                keys.push(Value::int(key));
            }
        }
        keys
    }
}

/// Values that are simpler than this one. No chain of them has a cycle.
fn smaller<'a>(shape: &Shape, value: &'a Value) -> Box<dyn Iterator<Item = Value> + 'a> {
    match (shape, value.data()) {
        (Shape::Bool, _) if value.is_true() => Box::new(std::iter::once(Value::FALSE)),
        (Shape::Num, Some(Data::Ratio(_))) => Box::new(smaller_ratios(value)),
        (Shape::Int | Shape::Num, _) => Box::new(smaller_ints(value).into_iter()),
        (Shape::Float, _) => {
            let number = value.as_float().expect("the shape is the one of the value");
            Box::new(smaller_floats(number).into_iter().map(Value::float))
        }
        (Shape::Str, Some(Data::Str(text))) => Box::new(smaller_text(text).map(Value::str)),
        (Shape::Bytes, Some(Data::Bytes(bytes))) => {
            Box::new(shorter(bytes).map(|bytes| Value::object(Data::Bytes(bytes))))
        }
        (_, Some(Data::Record { ty, variant, fields })) => {
            smaller_record(shape, *ty, *variant, fields)
        }
        (Shape::List(item), Some(Data::List(items))) => {
            let shapes = std::iter::repeat((**item).clone());
            Box::new(shorter(items).chain(one_smaller(shapes, items)).map(Value::list))
        }
        (Shape::Set(_), Some(Data::Set(items))) => {
            let items: Vec<_> = items.keys().map(|item| (item.clone(), ())).collect();
            Box::new(shorter(items).map(|i| Value::set(i.into_iter().collect())))
        }
        (Shape::Map(_), Some(Data::Map(entries))) => {
            let entries: Vec<_> = entries.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            Box::new(shorter(entries).map(|entries| Value::map(entries.into_iter().collect())))
        }
        _ => Box::new(std::iter::empty()),
    }
}

fn smaller_record<'a>(
    shape: &Shape,
    ty: TypeId,
    variant: u32,
    fields: &'a [Value],
) -> Box<dyn Iterator<Item = Value> + 'a> {
    let record = move |fields| Value::record(ty, variant, fields);
    match shape {
        Shape::Option(item) => {
            let inner = smaller(item, &fields[0]).map(Value::some);
            Box::new(std::iter::once(Value::option(None)).chain(inner))
        }
        Shape::Tuple(shapes) => {
            Box::new(one_smaller(shapes.clone().into_iter(), fields).map(record))
        }
        Shape::Declared(_, args) => {
            let variants = &type_info(ty).variants;
            let empty = (0..variants.len())
                .filter(move |index| variants[*index].shapes.is_empty())
                .map(move |index| Value::tag(ty, index as u32));
            let shapes = &variants[variant as usize].shapes;
            let shapes: Vec<_> = shapes.iter().map(|shape| shape.substitute(args)).collect();
            let inner = one_smaller(shapes.into_iter(), fields);
            Box::new(empty.chain(inner.map(record)))
        }
        _ => Box::new(std::iter::empty()),
    }
}

/// Closer to 0, and positive before negative.
fn smaller_ints(value: &Value) -> Vec<Value> {
    let number = number::to_big(value);
    if number.is_zero() {
        return Vec::new();
    }
    let mut found =
        vec![Value::int(0), Value::big(&*number / 2), Value::big(&*number - number.signum())];
    if number.is_negative() {
        found.push(Value::big(-&*number));
    }
    found
}

fn smaller_ratios(value: &Value) -> impl Iterator<Item = Value> {
    let denominator = number::denominator(value);
    let numerators = smaller_ints(&number::numerator(value));
    let ratios = numerators.into_iter().map(move |n| {
        number::divide(&n, &denominator).expect("a reduced fraction has a positive denominator")
    });
    std::iter::once(number::floor(value)).chain(ratios)
}

fn smaller_floats(number: f64) -> Vec<f64> {
    if number == 0.0 {
        Vec::new()
    } else if !number.is_finite() {
        vec![0.0, 1.0]
    } else if number.fract() != 0.0 {
        vec![number.trunc()]
    } else {
        let mut found = vec![0.0, (number / 2.0).trunc()];
        // For large magnitudes, a step of one can round back to the same float.
        let nearer = number - number.signum();
        if nearer != number {
            found.push(nearer);
        }
        if number < 0.0 {
            found.push(-number);
        }
        found
    }
}

fn smaller_text(text: &str) -> impl Iterator<Item = String> + '_ {
    let len = text.chars().count();
    let changes = len - text.bytes().filter(|&byte| byte == b'a').count();
    let ascii_changes = text.bytes().filter(|&byte| byte.is_ascii() && byte != b'a').count();
    let all_a = std::iter::once(len).filter(move |_| changes > 0).map(|len| "a".repeat(len));
    let simplify_ascii = ascii_changes > 0 && ascii_changes < changes;
    let ascii_a = std::iter::once(text).filter(move |_| simplify_ascii).map(|text| {
        text.chars().map(|ch| if ch.is_ascii() { 'a' } else { ch }).collect::<String>()
    });
    let replacements = text.char_indices().filter(move |&(_, ch)| {
        // If only one scalar changes, the bulk candidate already made this edit.
        let bulk_changes = if ch.is_ascii() { ascii_changes } else { changes };
        ch != 'a' && bulk_changes > 1
    });
    short_text_parts(text, len)
        .map(str::to_owned)
        .chain(all_a)
        .chain(ascii_a)
        .chain(text_deletions(text, len))
        .chain(replacements.map(move |(start, ch)| edit_scalar(text, start, ch, "a")))
}

fn short_text_parts(text: &str, len: usize) -> impl Iterator<Item = &str> + '_ {
    let parts = match len {
        0 | 2 => [None; 3],
        1 => [Some(""), None, None],
        _ => {
            let (middle, _) = text.char_indices().nth(len / 2).expect("the middle scalar exists");
            let (first, last) = text.split_at(middle);
            [Some(""), Some(first), (first != last).then_some(last)]
        }
    };
    parts.into_iter().flatten()
}

fn text_deletions(text: &str, len: usize) -> impl Iterator<Item = String> + '_ {
    let mut previous = None;
    let distinct = text.char_indices().filter(move |&(_, ch)| previous.replace(ch) != Some(ch));
    // Removing the first scalar already gave the empty string or the second half.
    let skip = usize::from(len == 1 || len == 3);
    distinct.skip(skip).map(move |(start, ch)| edit_scalar(text, start, ch, ""))
}

fn edit_scalar(text: &str, start: usize, ch: char, replacement: &str) -> String {
    let end = start + ch.len_utf8();
    let mut edited = String::with_capacity(text.len() - ch.len_utf8() + replacement.len());
    edited.push_str(&text[..start]);
    edited.push_str(replacement);
    edited.push_str(&text[end..]);
    edited
}

/// Nothing, each half, and all but one item. A long value would need too many calls without the
/// first ones.
fn shorter<T: Clone>(items: impl AsRef<[T]>) -> impl Iterator<Item = Vec<T>> {
    let len = items.as_ref().len();
    let middle = len / 2;
    let parts = [0..0, 0..middle, middle..len];
    let halves = parts.into_iter().filter(move |_| len > 2).map(|part| (part, 0..0));
    let deletions = (0..len).map(move |index| (0..index, index + 1..len));
    halves.chain(deletions).map(move |(first, last)| {
        let items = items.as_ref();
        [&items[first], &items[last]].concat()
    })
}

fn one_smaller<'a>(
    shapes: impl Iterator<Item = Shape> + 'a,
    values: &'a [Value],
) -> impl Iterator<Item = Vec<Value>> + 'a {
    values.iter().zip(shapes).enumerate().flat_map(move |(index, (value, shape))| {
        smaller(&shape, value).map(move |value| {
            let mut values = values.to_vec();
            values[index] = value;
            values
        })
    })
}
