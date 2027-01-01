//! Operations that work on every value: text and order.

use crate::code::{call, check_stack};
use crate::number;
use crate::reflect::{Attribute, Shape};
use crate::value::{Data, TypeId, Value};
use foldhash::HashMap;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::sync::OnceLock;

/// What the runtime needs to know about a declared type.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TypeInfo {
    pub module: String,
    pub name: String,
    pub is_enum: bool,
    /// One for a struct.
    pub variants: Vec<VariantInfo>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct VariantInfo {
    pub name: String,
    /// `None` when the fields have no names.
    pub fields: Option<Vec<String>>,
    /// The types of the data, in order.
    pub shapes: Vec<Shape>,
    pub attributes: Vec<Attribute>,
    /// One list for each named field.
    pub field_attributes: Vec<Vec<Attribute>>,
}

/// The code of a method that a type implements itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Hook {
    Show,
    Compare,
    /// The default value of a field.
    Default {
        variant: u32,
        field: u32,
    },
}

static TYPES: OnceLock<Vec<TypeInfo>> = OnceLock::new();
static HOOKS: OnceLock<Hooks> = OnceLock::new();

struct Hooks {
    /// By the number of the type. A comparison looks here for each value, so it is not a hash map.
    methods: Vec<Methods>,
    defaults: HashMap<(TypeId, Hook), usize>,
}

/// The addresses of the methods that a type has itself.
#[derive(Clone, Copy, Default)]
struct Methods {
    show: Option<usize>,
    compare: Option<usize>,
}

/// Sets the addresses of the types' own `show` and `compare` methods, and of their defaults.
pub fn set_hooks(hooks: HashMap<(TypeId, Hook), usize>) {
    let count = hooks.keys().map(|(ty, _)| ty.0 as usize + 1).max().unwrap_or(0);
    let mut methods = vec![Methods::default(); count];
    let mut defaults = HashMap::default();
    for ((ty, hook), code) in hooks {
        match hook {
            Hook::Show => methods[ty.0 as usize].show = Some(code),
            Hook::Compare => methods[ty.0 as usize].compare = Some(code),
            Hook::Default { .. } => {
                defaults.insert((ty, hook), code);
            }
        }
    }
    let is_new = HOOKS.set(Hooks { methods, defaults }).is_ok();
    assert!(is_new, "the hooks of the program are already set");
}

fn methods(value: &Value) -> Methods {
    let find = || HOOKS.get()?.methods.get(value.record_type()?.0 as usize).copied();
    find().unwrap_or_default()
}

/// Look up a field initializer without evaluating it.
pub(crate) fn field_default_code(ty: TypeId, variant: u32, field: usize) -> Option<usize> {
    let hook = Hook::Default { variant, field: field as u32 };
    HOOKS.get()?.defaults.get(&(ty, hook)).copied()
}

/// The value of a field that has no other, or `None` when its declaration has no default.
pub fn field_default(ty: TypeId, variant: u32, field: usize) -> Option<Value> {
    field_default_code(ty, variant, field).map(|code| call(code, []))
}

/// Sets the declared types of the program, from `TypeId::FIRST_DECLARED` on. Call it once, before
/// the program starts.
pub fn set_types(types: Vec<TypeInfo>) {
    assert!(TYPES.set(types).is_ok(), "the types of the program are already set");
}

pub fn type_info(ty: TypeId) -> &'static TypeInfo {
    let types = TYPES.get().expect("the loader sets the types");
    &types[(ty.0 - TypeId::FIRST_DECLARED.0) as usize]
}

/// The number of a type that `std` declares and the runtime builds.
pub fn type_named(module: &str, name: &str) -> TypeId {
    let types = TYPES.get().expect("the loader sets the types");
    let position = types.iter().position(|info| info.module == module && info.name == name);
    let position = position.unwrap_or_else(|| panic!("std does not declare {module}::{name}"));
    TypeId(TypeId::FIRST_DECLARED.0 + position as u32)
}

/// The text of a value on its own: a str has no quotes.
pub fn show(value: &Value) -> String {
    show_all(std::slice::from_ref(value))
}

/// The texts of some values, one after the other.
pub fn show_all(values: &[Value]) -> String {
    let mut out = Output { text: String::new(), limit: usize::MAX, calls_program: true };
    for value in values {
        if let Some(int) = value.as_small() {
            out.push_int(int);
        } else if let Some(Data::Str(text)) = value.data() {
            out.push_str(text);
        } else {
            show_part(value, &mut out);
        }
    }
    out.text
}

/// The text of a value as a part of another one, so a str has quotes.
pub fn show_quoted_value(value: &Value) -> String {
    let mut out = Output { text: String::new(), limit: usize::MAX, calls_program: true };
    show_part(value, &mut out);
    out.text
}

/// The structure of a value for a report about a panic, and nothing more after `limit` bytes. It
/// calls no code of the program, which could panic again.
pub fn describe(value: &Value, limit: usize) -> String {
    let mut out = Output { text: String::new(), limit, calls_program: false };
    show_part(value, &mut out);
    out.text
}

struct Output {
    text: String,
    limit: usize,
    /// Whether a type shows itself with its own `show`.
    calls_program: bool,
}

impl Output {
    fn push(&mut self, character: char) {
        self.text.push(character);
    }

    fn push_str(&mut self, text: &str) {
        self.text.push_str(text);
    }

    fn push_int(&mut self, int: i64) {
        self.text.push_str(itoa::Buffer::new().format(int));
    }
}

/// The text of a value inside another one: a str has quotes, so its limits are clear.
fn show_part(value: &Value, out: &mut Output) {
    if out.text.len() >= out.limit {
        return;
    }
    if out.calls_program {
        check_stack();
    }
    if out.calls_program
        && let Some(code) = methods(value).show
    {
        return out.push_str(call(code, [value.clone()]).as_str());
    }
    if let Some((ty, variant)) = value.as_tag() {
        return show_record(ty, variant, &[], out);
    }
    if let Some(int) = value.as_small() {
        return out.push_int(int);
    }
    if let Some(float) = value.as_float() {
        return out.push_str(&show_float(float));
    }
    match value.data() {
        None | Some(Data::Big(_) | Data::Wide(_) | Data::Ratio(_) | Data::Float(_)) => {
            out.push_str(&number::show(value))
        }
        Some(Data::Str(text)) => show_quoted(text, out),
        Some(Data::Bytes(bytes)) => {
            out.push_str("b\"");
            for byte in bytes.iter() {
                match byte {
                    b'"' | b'\\' => out.push_str(&format!("\\{}", *byte as char)),
                    b'\n' => out.push_str("\\n"),
                    b' '..=b'~' => out.push(*byte as char),
                    _ => out.push_str(&format!("\\x{byte:02x}")),
                }
            }
            out.push('"');
        }
        Some(Data::List(items)) => show_items(("[", "]"), items.iter(), out),
        Some(Data::Set(items)) => show_items(("Set[", "]"), items.keys(), out),
        Some(Data::Map(entries)) if entries.is_empty() => out.push_str("[:]"),
        Some(Data::Map(entries)) => {
            out.push('[');
            for (index, (key, value)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                show_part(key, out);
                out.push_str(": ");
                show_part(value, out);
            }
            out.push(']');
        }
        Some(Data::Record { ty, variant, fields }) => show_record(*ty, *variant, fields, out),
        Some(Data::Closure { .. } | Data::Iterator(_)) => out.push_str("<function>"),
        Some(Data::Shared(shared)) => out.push_str(&format!("<{}>", shared.name())),
    }
}

/// The shortest text that reads back as the same float. A whole float keeps `.0`.
pub(crate) fn show_float(value: f64) -> String {
    let mut buffer = zmij::Buffer::new();
    let text = buffer.format(value);
    // Osso uses an exponent at 1e-5; zmij still writes that decade as a fraction.
    if let Some(digits) = text.trim_start_matches('-').strip_prefix("0.0000") {
        let (first, rest) = digits.split_at(1);
        let sign = if value.is_sign_negative() { "-" } else { "" };
        let point = if rest.is_empty() { "" } else { "." };
        return format!("{sign}{first}{point}{rest}e-5");
    }
    text.replace("e+", "e")
}

/// General decimal notation. Choose the form after rounding, since a carry can change the exponent.
pub(crate) fn significant(value: f64, digits: usize) -> String {
    if !value.is_finite() {
        return show_float(value);
    }
    // No binary64 needs more significant digits than (2^53 - 1) * 5^1074.
    let digits = digits.min(767);
    let places = digits - 1;
    let mut rounded = format!("{value:.places$e}");
    let (mantissa, power) = rounded.split_once('e').expect("finite scientific notation");
    let exponent: i32 = power.parse().expect("binary64 exponent");
    if exponent < -4 || exponent >= digits as i32 {
        return format!("{}e{exponent:+03}", trim_decimal(mantissa));
    }
    // Move the point in the rounded digits instead of converting the float a second time.
    rounded.truncate(mantissa.len());
    let first = usize::from(value.is_sign_negative());
    if places != 0 {
        rounded.remove(first + 1);
    }
    if exponent < 0 {
        rounded.insert_str(first, &"0.000"[..(1 - exponent) as usize]);
    } else if exponent < places as i32 {
        rounded.insert(first + 1 + exponent as usize, '.');
    } else {
        return rounded;
    }
    rounded.truncate(trim_decimal(&rounded).len());
    rounded
}

fn trim_decimal(text: &str) -> &str {
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.') } else { text }
}

fn show_quoted(text: &str, out: &mut Output) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ if character.is_control() => out.push_str(&format!("\\u{{{:x}}}", character as u32)),
            _ => out.push(character),
        }
    }
    out.push('"');
}

fn show_items<'a>(
    brackets: (&str, &str),
    items: impl Iterator<Item = &'a Value>,
    out: &mut Output,
) {
    out.push_str(brackets.0);
    for (index, item) in items.enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        show_part(item, out);
    }
    out.push_str(brackets.1);
}

fn show_record(ty: TypeId, variant: u32, fields: &[Value], out: &mut Output) {
    match ty {
        TypeId::TUPLE => {
            let close = if fields.len() == 1 { ",)" } else { ")" };
            return show_items(("(", close), fields.iter(), out);
        }
        TypeId::BOOL => return out.push_str(if variant == 1 { "true" } else { "false" }),
        TypeId::OPTION if fields.is_empty() => return out.push_str("None"),
        TypeId::OPTION => return show_items(("Some(", ")"), fields.iter(), out),
        TypeId::RANGE => {
            show_part(&fields[0], out);
            out.push_str("..");
            return show_part(&fields[1], out);
        }
        TypeId::ERR => return show_items(("Err(", ")"), fields.iter(), out),
        _ => {}
    }
    let info = type_info(ty);
    let variant = &info.variants[variant as usize];
    out.push_str(&info.name);
    if info.is_enum {
        out.push_str("::");
        out.push_str(&variant.name);
    }
    match &variant.fields {
        None if fields.is_empty() => {}
        None => show_items(("(", ")"), fields.iter(), out),
        Some(names) if names.is_empty() => out.push_str(" {}"),
        Some(names) => {
            out.push_str(" { ");
            for (index, (name, value)) in names.iter().zip(fields).enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                out.push_str(name);
                out.push_str(": ");
                show_part(value, out);
            }
            out.push_str(" }");
        }
    }
}

/// A call through `T: Ord` returns the method's integer, not just its sign.
pub fn compare_result(left: Value, right: Value) -> Value {
    match methods(&left).compare {
        Some(code) => call(code, [left, right]),
        None => Value::int(order(&left, &right) as i64),
    }
}

/// The order of `compare` and of sorting. NaN is after all other floats.
pub fn order(left: &Value, right: &Value) -> Ordering {
    let is_nan = |value: &Value| value.as_float().is_some_and(f64::is_nan);
    compare(left, right).unwrap_or_else(|| is_nan(left).cmp(&is_nan(right)))
}

/// The order of `<` for numbers, text, bytes, bools and tuples of them: `None` for a NaN beside
/// another float.
pub fn compare(left: &Value, right: &Value) -> Option<Ordering> {
    if let (Some(a), Some(b)) = (left.as_small(), right.as_small()) {
        return Some(a.cmp(&b));
    }
    // Text and tuples have no `compare` of the program.
    match (left.data(), right.data()) {
        (Some(Data::Str(a)), Some(Data::Str(b))) => return Some(a.cmp(b)),
        (
            Some(Data::Record { ty: TypeId::TUPLE, fields: a, .. }),
            Some(Data::Record { fields: b, .. }),
        ) => return Some(compare_parts(a, b)),
        _ => {}
    }
    if let Some(code) = methods(left).compare {
        let order = call(code, [left.clone(), right.clone()]);
        return number::compare(&order, &Value::int(0));
    }
    if let (Some((_, a)), Some((_, b))) = (left.as_tag(), right.as_tag()) {
        return Some(a.cmp(&b));
    }
    match (left.data(), right.data()) {
        (Some(Data::Bytes(a)), Some(Data::Bytes(b))) => Some(a.cmp(b)),
        (Some(Data::Record { fields: a, .. }), Some(Data::Record { fields: b, .. })) => {
            Some(compare_parts(a, b))
        }
        _ => number::compare(left, right),
    }
}

fn compare_parts(left: &[Value], right: &[Value]) -> Ordering {
    for (a, b) in left.iter().zip(right) {
        let order = if let (Some(a), Some(b)) = (a.as_small(), b.as_small()) {
            a.cmp(&b)
        } else {
            check_stack();
            order(a, b)
        };
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_show_as_the_language_writes_them() {
        let text = || Value::str("a \"b\"\n");
        assert_eq!(show(&text()), "a \"b\"\n");
        assert_eq!(show(&Value::list(vec![text(), Value::int(-3)])), r#"["a \"b\"\n", -3]"#);
        assert_eq!(show(&Value::option(None)), "None");
        assert_eq!(show(&Value::some(Value::TRUE)), "Some(true)");
        assert_eq!(show(&Value::UNIT), "()");
        assert_eq!(show(&Value::record(TypeId::TUPLE, 0, vec![Value::int(1)])), "(1,)");
        assert_eq!(show(&Value::float(2.0)), "2.0");
        assert_eq!(show(&Value::float(0.75)), "0.75");
        assert_eq!(show(&Value::object(Data::Bytes([b'a', 0, b'"'].into()))), r#"b"a\x00\"""#);
        assert_eq!(show(&Value::map(Default::default())), "[:]");
    }

    #[test]
    fn declared_types_show_their_names() {
        let variant = |name: &str, fields: Option<&[&str]>| VariantInfo {
            name: name.into(),
            fields: fields.map(|names| names.iter().map(|name| name.to_string()).collect()),
            ..VariantInfo::default()
        };
        let point = TypeInfo {
            module: "app".into(),
            name: "Point".into(),
            is_enum: false,
            variants: vec![variant("Point", Some(&["x", "y"]))],
        };
        let tree = TypeInfo {
            module: "app".into(),
            name: "Tree".into(),
            is_enum: true,
            variants: vec![variant("Leaf", None), variant("Node", None)],
        };
        set_types(vec![point, tree]);
        let first = TypeId::FIRST_DECLARED;
        let second = TypeId(first.0 + 1);
        let value = Value::record(first, 0, vec![Value::int(1), Value::str("b")]);
        assert_eq!(show(&value), r#"Point { x: 1, y: "b" }"#);
        assert_eq!(show(&Value::tag(second, 0)), "Tree::Leaf");
        assert_eq!(show(&Value::record(second, 1, vec![Value::int(1)])), "Tree::Node(1)");
    }

    #[test]
    fn tuples_compare_part_by_part() {
        let pair = |a, b| Value::record(TypeId::TUPLE, 0, vec![Value::int(a), Value::str(b)]);
        assert_eq!(compare(&pair(1, "b"), &pair(1, "a")), Some(Ordering::Greater));
        assert_eq!(compare(&pair(1, "b"), &pair(2, "a")), Some(Ordering::Less));
        assert_eq!(compare(&Value::FALSE, &Value::TRUE), Some(Ordering::Less));
    }
}
