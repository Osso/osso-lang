//! `std::json`: text to typed values and back.

use crate::code::{Constant, check_stack, panic};
use crate::native::{Native, native};
use crate::number;
use crate::operations::{
    TypeInfo, VariantInfo, field_default, show, show_float, type_info, type_named,
};
use crate::ordered::Ordered;
use crate::reflect::{Attribute, Shape, find_attribute};
use crate::value::{Data, TypeId, Value};
use std::borrow::Cow;
use std::fmt::Write;
use std::sync::LazyLock;

/// Deeper text is an error, so that hostile input cannot fill the stack.
const MAX_DEPTH: usize = 128;

/// The variants of `std::json::Value`, in the order of the declaration.
#[repr(u32)]
enum Any {
    Null,
    Bool,
    Number,
    String,
    Array,
    Object,
}

/// The types of `std::json` that have a meaning here.
#[derive(Clone, Copy)]
struct Types {
    json: TypeId,
    omit_none: TypeId,
    no_unknown_keys: TypeId,
    any: TypeId,
}

impl Types {
    fn find() -> Self {
        static TYPES: LazyLock<Types> = LazyLock::new(Types::search);
        *TYPES
    }

    fn search() -> Self {
        let find = |name| type_named("std::json", name);
        Self {
            json: find("Json"),
            omit_none: find("OmitNone"),
            no_unknown_keys: find("NoUnknownKeys"),
            any: find("Value"),
        }
    }

    /// The key of a field or variant: the name in its `Json` attribute, or its own name.
    fn key(self, attributes: &'static [Attribute], name: &'static str) -> &'static str {
        match find_attribute(attributes, self.json).map(|attribute| &attribute.fields[..]) {
            Some([Constant::Str(name)]) => name,
            _ => name,
        }
    }

    /// Whether the attributes of a field keep `None` out of the text.
    fn omits_none(self, attributes: &'static [Attribute]) -> bool {
        find_attribute(attributes, self.omit_none).is_some()
    }

    fn variant_key(self, variant: &'static VariantInfo) -> &'static str {
        self.key(&variant.attributes, &variant.name)
    }

    /// The key of a map entry as text. `None` for a type whose values are not just a name or a number.
    fn key_text(self, key: &Value) -> Option<String> {
        if let Some((ty, index)) = key.as_tag() {
            return self
                .is_names(ty)
                .then(|| self.variant_key(&type_info(ty).variants[index as usize]).to_string());
        }
        let is_text = key.type_id() == TypeId::STR || key.type_id() == TypeId::INT;
        is_text.then(|| show(key))
    }

    /// Whether every key of this type has a text.
    fn has_text_keys(self, shape: &Shape) -> bool {
        match shape {
            Shape::Str | Shape::Int => true,
            Shape::Declared(ty, _) => self.is_names(*ty),
            _ => false,
        }
    }

    /// Whether the type is an enum of the program where no variant has data.
    fn is_names(self, ty: TypeId) -> bool {
        let is_builtin = [TypeId::BOOL, TypeId::OPTION, TypeId::TUPLE, self.any].contains(&ty);
        !is_builtin && {
            let info = type_info(ty);
            info.is_enum && info.variants.iter().all(|variant| variant.shapes.is_empty())
        }
    }

    fn field_keys(self, variant: &'static VariantInfo) -> impl Iterator<Item = &'static str> {
        let names = variant.fields.iter().flatten().zip(&variant.field_attributes);
        names.map(move |(name, attributes)| self.key(attributes, name))
    }
}

// Writing

struct Encoder {
    types: Types,
    out: String,
    /// The current indentation, when the text has one value on each line.
    indentation: Option<usize>,
    /// Whether each field that is `None` stays out of the text, also without `OmitNone`.
    omits_none: bool,
}

impl Encoder {
    fn line(&mut self) {
        if let Some(depth) = self.indentation {
            self.out.push('\n');
            self.out.extend(std::iter::repeat_n("  ", depth));
        }
    }

    /// Writes the items between brackets.
    fn items<T>(
        &mut self,
        brackets: (char, char),
        items: impl Iterator<Item = T>,
        mut write: impl FnMut(&mut Self, T),
    ) {
        self.out.push(brackets.0);
        let mut is_empty = true;
        self.indentation = self.indentation.map(|depth| depth + 1);
        for (index, item) in items.enumerate() {
            if index > 0 {
                self.out.push(',');
            }
            is_empty = false;
            self.line();
            write(self, item);
        }
        self.indentation = self.indentation.map(|depth| depth - 1);
        if !is_empty {
            self.line();
        }
        self.out.push(brackets.1);
    }

    fn key(&mut self, key: &str) {
        self.text(key);
        self.out.push_str(if self.indentation.is_some() { ": " } else { ":" });
    }

    fn array(&mut self, items: &[Value]) {
        self.items(('[', ']'), items.iter(), Self::value);
    }

    fn map(&mut self, entries: &Ordered<Value>) {
        let types = self.types;
        let keys: Option<Vec<_>> = entries.keys().map(|key| types.key_text(key)).collect();
        match keys {
            Some(keys) => {
                let entries = keys.into_iter().zip(entries.iter());
                self.items(('{', '}'), entries, |encoder, (key, (_, value))| {
                    encoder.key(&key);
                    encoder.value(value);
                });
            }
            None => self.items(('[', ']'), entries.iter(), |encoder, (key, value)| {
                encoder.array(&[key.clone(), value.clone()]);
            }),
        }
    }

    fn text(&mut self, text: &str) {
        self.out.push('"');
        for character in text.chars() {
            match character {
                '"' => self.out.push_str("\\\""),
                '\\' => self.out.push_str("\\\\"),
                '\n' => self.out.push_str("\\n"),
                '\r' => self.out.push_str("\\r"),
                '\t' => self.out.push_str("\\t"),
                '\0'..' ' => write!(self.out, "\\u{:04x}", character as u32).unwrap(),
                _ => self.out.push(character),
            }
        }
        self.out.push('"');
    }

    fn float(&mut self, float: f64) {
        if !float.is_finite() {
            panic(format!("the float {} has no JSON form", show_float(float)));
        }
        self.out.push_str(&show_float(float));
    }

    fn value(&mut self, value: &Value) {
        check_stack();
        if let Some((ty, variant)) = value.as_tag() {
            return self.record(ty, variant, &[]);
        }
        if let Some(float) = value.as_float() {
            return self.float(float);
        }
        match value.data() {
            None | Some(Data::Big(_) | Data::Wide(_) | Data::Float(_)) => {
                self.out.push_str(&number::show(value))
            }
            Some(Data::Ratio(_)) => {
                let text = number::show(value);
                // JSON has no fractions, so 1/3 becomes the nearest float.
                if text.contains('/') {
                    self.float(number::to_float(value));
                } else {
                    self.out.push_str(&text);
                }
            }
            Some(Data::Str(text)) => self.text(text),
            Some(Data::Bytes(bytes)) => self.items(('[', ']'), bytes.iter(), |encoder, byte| {
                encoder.out.push_str(&byte.to_string());
            }),
            Some(Data::List(items)) => self.array(items),
            Some(Data::Set(items)) => self.items(('[', ']'), items.keys(), Self::value),
            Some(Data::Map(entries)) => self.map(entries),
            Some(Data::Record { ty, variant, fields }) => self.record(*ty, *variant, fields),
            Some(Data::Closure { .. } | Data::Iterator(_) | Data::Shared(_)) => {
                unreachable!("the type checker allows only types with `Reflect` here")
            }
        }
    }

    fn record(&mut self, ty: TypeId, variant: u32, fields: &[Value]) {
        match ty {
            TypeId::BOOL => self.out.push_str(if variant == 1 { "true" } else { "false" }),
            TypeId::TUPLE | TypeId::OPTION if fields.is_empty() => self.out.push_str("null"),
            TypeId::TUPLE => self.array(fields),
            // `Some(None)` is `[null]`, because `null` is `None`.
            TypeId::OPTION if fields[0].type_id() == TypeId::OPTION => self.array(fields),
            TypeId::OPTION => self.value(&fields[0]),
            _ if ty == self.types.any => match fields {
                [value] => self.value(value),
                _ => self.out.push_str("null"),
            },
            _ => {
                let info = type_info(ty);
                let variant = &info.variants[variant as usize];
                if info.is_enum {
                    self.variant(variant, fields)
                } else {
                    self.fields(variant, fields)
                }
            }
        }
    }

    /// `"Name"` for a variant without data, otherwise `{"Name": data}`.
    fn variant(&mut self, variant: &'static VariantInfo, fields: &[Value]) {
        let name = self.types.variant_key(variant);
        if fields.is_empty() {
            return self.text(name);
        }
        self.items(('{', '}'), std::iter::once(fields), |encoder, fields| {
            encoder.key(name);
            match fields {
                _ if variant.fields.is_some() => encoder.fields(variant, fields),
                [value] => encoder.value(value),
                _ => encoder.array(fields),
            }
        });
    }

    fn fields(&mut self, variant: &'static VariantInfo, fields: &[Value]) {
        let types = self.types;
        let all = types.field_keys(variant).zip(&variant.field_attributes).zip(fields);
        let omits_none = self.omits_none;
        let written = all.filter(|((_, attributes), value)| {
            let is_none = value.type_id() == TypeId::OPTION && value.fields().is_empty();
            !(is_none && (omits_none || types.omits_none(attributes)))
        });
        let fields: Vec<_> = written.map(|((key, _), value)| (key, value)).collect();
        self.items(('{', '}'), fields.into_iter(), |encoder, (key, value)| {
            encoder.key(key);
            encoder.value(value);
        });
    }
}

fn encode(value: &Value, indentation: Option<usize>) -> Value {
    Value::str(text(value, indentation, false))
}

/// JSON text in which only `None` outside a field is `null`.
pub fn text_without_none_fields(value: &Value) -> String {
    text(value, None, true)
}

fn text(value: &Value, indentation: Option<usize>, omits_none: bool) -> String {
    let mut encoder = Encoder { types: Types::find(), out: String::new(), indentation, omits_none };
    encoder.value(value);
    encoder.out
}

// Reading

enum Step {
    Key(Cow<'static, str>),
    Index(usize),
}

struct Decoder<'a> {
    types: Types,
    text: &'a str,
    at: usize,
    depth: usize,
    /// The way from the outer value to the current one.
    path: Vec<Step>,
}

/// The message; the path is still in the decoder.
type Decoded<T> = Result<T, String>;

impl<'a> Decoder<'a> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn skip_space(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek() {
            self.at += 1;
        }
    }

    /// The line of the current position; the first is 1.
    fn line(&self) -> usize {
        self.text[..self.at].matches('\n').count() + 1
    }

    /// Fails at an earlier position, where the wrong value starts.
    fn fail_at<T>(&mut self, start: usize, message: String) -> Decoded<T> {
        self.at = start;
        Err(message)
    }

    fn syntax<T>(&self, expected: &str) -> Decoded<T> {
        let rest = &self.text[self.at..];
        let found = rest.chars().next().map_or("the end".into(), |next| format!("`{next}`"));
        let before = &self.text[..self.at];
        let line = self.line();
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        Err(format!("expected {expected}, found {found} at line {line}, column {column}"))
    }

    /// Skips spaces and takes this byte if it is next.
    fn take(&mut self, byte: u8) -> bool {
        self.skip_space();
        let is_next = self.peek() == Some(byte);
        self.at += usize::from(is_next);
        is_next
    }

    fn need(&mut self, byte: u8) -> Decoded<()> {
        if self.take(byte) { Ok(()) } else { self.syntax(&format!("`{}`", byte as char)) }
    }

    /// The kind of the next value, for messages.
    fn kind(&mut self) -> Decoded<&'static str> {
        self.skip_space();
        Ok(match self.peek() {
            Some(b'"') => "string",
            Some(b'{') => "object",
            Some(b'[') => "array",
            Some(b'-' | b'0'..=b'9') => "number",
            Some(b't' | b'f') => "bool",
            Some(b'n') => "null",
            _ => return self.syntax("a value"),
        })
    }

    fn wrong<T>(&mut self, shape: &Shape) -> Decoded<T> {
        let found = self.kind()?;
        Err(format!("expected {}, found {found}", shape.show()))
    }

    fn expect_kind(&mut self, kind: &str, shape: &Shape) -> Decoded<()> {
        if self.kind()? == kind { Ok(()) } else { self.wrong(shape) }
    }

    fn word(&mut self, word: &str) -> Decoded<()> {
        if !self.text[self.at..].starts_with(word) {
            return self.syntax(&format!("`{word}`"));
        }
        self.at += word.len();
        Ok(())
    }

    fn bool(&mut self) -> Decoded<bool> {
        let value = self.peek() == Some(b't');
        self.word(if value { "true" } else { "false" })?;
        Ok(value)
    }

    fn digits(&mut self) -> Decoded<()> {
        let start = self.at;
        while let Some(b'0'..=b'9') = self.peek() {
            self.at += 1;
        }
        if self.at == start { self.syntax("a digit") } else { Ok(()) }
    }

    /// The text of a number.
    fn number(&mut self) -> Decoded<&'a str> {
        let start = self.at;
        self.at += usize::from(self.peek() == Some(b'-'));
        if self.peek() == Some(b'0') {
            self.at += 1;
            if let Some(b'0'..=b'9') = self.peek() {
                return self.syntax("no digit after a first 0");
            }
        } else {
            self.digits()?;
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            self.digits()?;
        }
        if let Some(b'e' | b'E') = self.peek() {
            self.at += 1;
            self.at += usize::from(matches!(self.peek(), Some(b'+' | b'-')));
            self.digits()?;
        }
        Ok(&self.text[start..self.at])
    }

    fn exact_number(&mut self) -> Decoded<Value> {
        let text = self.number()?;
        let exponent = text.split_once(['e', 'E']).map_or(Ok(0i32), |(_, digits)| digits.parse());
        match exponent {
            Ok(exponent) if exponent.abs() <= number::MAX_EXPONENT => {
                Ok(number::parse_num(text).expect("a JSON number is a number of the language"))
            }
            _ => Err(format!("the exponent of {text} is too large")),
        }
    }

    fn string(&mut self) -> Decoded<Cow<'a, str>> {
        self.need(b'"')?;
        let start = self.at;
        let mut decoded = String::new();
        let mut plain = start;
        loop {
            match self.peek() {
                Some(b'"') => {
                    let last = &self.text[plain..self.at];
                    self.at += 1;
                    if plain == start {
                        return Ok(Cow::Borrowed(last));
                    }
                    decoded.push_str(last);
                    return Ok(Cow::Owned(decoded));
                }
                Some(b'\\') => {
                    decoded.push_str(&self.text[plain..self.at]);
                    self.at += 1;
                    decoded.push(self.escape()?);
                    plain = self.at;
                }
                None | Some(0..b' ') => return self.syntax("`\"`"),
                Some(_) => self.at += 1,
            }
        }
    }

    fn escape(&mut self) -> Decoded<char> {
        let simple = match self.peek() {
            Some(byte @ (b'"' | b'\\' | b'/')) => byte as char,
            Some(b'b') => '\u{8}',
            Some(b'f') => '\u{c}',
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b't') => '\t',
            Some(b'u') => {
                self.at += 1;
                return self.unicode_escape();
            }
            _ => return self.syntax("an escape"),
        };
        self.at += 1;
        Ok(simple)
    }

    /// One `\uXXXX`, or two that form one character.
    fn unicode_escape(&mut self) -> Decoded<char> {
        let first = self.hex()?;
        let code = if (0xd800..0xdc00).contains(&first) {
            self.word("\\u")?;
            let second = self.hex()?;
            if !(0xdc00..0xe000).contains(&second) {
                return self.syntax("the second half of a character");
            }
            0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00)
        } else {
            first
        };
        char::from_u32(code).map_or_else(|| self.syntax("the first half of a character"), Ok)
    }

    fn hex(&mut self) -> Decoded<u32> {
        let digits = self.text.get(self.at..self.at + 4);
        let digits = digits.filter(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let Some(digits) = digits else { return self.syntax("4 hex digits") };
        self.at += 4;
        Ok(u32::from_str_radix(digits, 16).expect("the digits are checked"))
    }

    /// Calls `item` for each item between brackets. The first bracket is next.
    fn sequence(
        &mut self,
        close: u8,
        mut item: impl FnMut(&mut Self, usize) -> Decoded<()>,
    ) -> Decoded<()> {
        self.at += 1;
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(format!("the text has more than {MAX_DEPTH} levels"));
        }
        if !self.take(close) {
            for index in 0.. {
                item(self, index)?;
                if self.take(close) {
                    break;
                }
                if !self.take(b',') {
                    return self.syntax(&format!("`,` or `{}`", close as char));
                }
            }
        }
        self.depth -= 1;
        Ok(())
    }

    /// Calls `item` for each item of the array, with the index in the path.
    fn array(&mut self, mut item: impl FnMut(&mut Self, usize) -> Decoded<()>) -> Decoded<()> {
        self.sequence(b']', |decoder, index| {
            decoder.path.push(Step::Index(index));
            item(decoder, index)?;
            decoder.path.pop();
            Ok(())
        })
    }

    fn object(
        &mut self,
        mut entry: impl FnMut(&mut Self, Cow<'a, str>) -> Decoded<()>,
    ) -> Decoded<()> {
        self.sequence(b'}', |decoder, _| {
            let key = decoder.string()?;
            decoder.need(b':')?;
            entry(decoder, key)
        })
    }

    /// Decodes with one more step in the path. After an error the path stays as it is.
    fn at_key(&mut self, key: Cow<'static, str>, shape: &Shape, args: &[Shape]) -> Decoded<Value> {
        self.path.push(Step::Key(key));
        let value = self.value(shape, args)?;
        self.path.pop();
        Ok(value)
    }

    fn skip(&mut self) -> Decoded<()> {
        match self.kind()? {
            "string" => self.string().map(drop),
            "number" => self.number().map(drop),
            "bool" => self.bool().map(drop),
            "null" => self.word("null"),
            "array" => self.sequence(b']', |decoder, _| decoder.skip()),
            _ => self.object(|decoder, _| decoder.skip()),
        }
    }

    /// Any value, as `std::json::Value`.
    fn any(&mut self) -> Decoded<Value> {
        let (variant, value) = match self.kind()? {
            "null" => {
                self.word("null")?;
                return Ok(Value::tag(self.types.any, Any::Null as u32));
            }
            "bool" => (Any::Bool, Value::bool(self.bool()?)),
            "number" => (Any::Number, self.exact_number()?),
            "string" => (Any::String, Value::str(self.string()?)),
            "array" => {
                let mut items = Vec::new();
                self.array(|decoder, _| {
                    items.push(decoder.any()?);
                    Ok(())
                })?;
                (Any::Array, Value::list(items))
            }
            _ => {
                let mut entries = Ordered::default();
                self.object(|decoder, key| {
                    decoder.path.push(Step::Key(key.clone().into_owned().into()));
                    let value = decoder.any()?;
                    decoder.path.pop();
                    entries.insert(Value::str(key), value);
                    Ok(())
                })?;
                (Any::Object, Value::map(entries))
            }
        };
        Ok(Value::record(self.types.any, variant as u32, vec![value]))
    }

    /// Reads a value of the type `shape`, whose parameters are `args`.
    fn value(&mut self, shape: &Shape, args: &[Shape]) -> Decoded<Value> {
        self.skip_space();
        match shape {
            Shape::Param(index) => self.value(&args[*index as usize], &[]),
            Shape::Bool => {
                self.expect_kind("bool", shape)?;
                self.bool().map(Value::bool)
            }
            Shape::Int | Shape::Num => {
                self.expect_kind("number", shape)?;
                let start = self.at;
                let value = self.exact_number()?;
                if *shape == Shape::Int && value.type_id() != TypeId::INT {
                    return Err(format!("expected int, found {}", &self.text[start..self.at]));
                }
                Ok(value)
            }
            Shape::Float => {
                self.expect_kind("number", shape)?;
                let text = self.number()?;
                let float: f64 = text.parse().expect("a JSON number is a float");
                if float.is_infinite() {
                    return Err(format!("{text} is too large for a float"));
                }
                Ok(Value::float(float))
            }
            Shape::Str => {
                self.expect_kind("string", shape)?;
                self.string().map(Value::str)
            }
            Shape::Option(_) if self.peek() == Some(b'n') => {
                self.word("null")?;
                Ok(Value::option(None))
            }
            Shape::Option(item) if matches!(item.substitute(args), Shape::Option(_)) => {
                self.expect_kind("array", shape)?;
                let mut items = self.tuple(std::slice::from_ref(&**item), args)?;
                Ok(Value::option(items.pop()))
            }
            Shape::Option(item) => self.value(item, args).map(Value::some),
            Shape::List(item) => self.list(shape, item, args).map(Value::list),
            Shape::Set(item) => {
                let items = self.list(shape, item, args)?;
                Ok(Value::set(items.into_iter().map(|item| (item, ())).collect()))
            }
            Shape::Bytes => {
                let items = self.list(shape, &Shape::Int, args)?;
                let byte = |item: &Value| item.as_small().and_then(|byte| u8::try_from(byte).ok());
                match items.iter().map(byte).collect::<Option<Vec<u8>>>() {
                    Some(bytes) => Ok(Value::object(Data::Bytes(bytes))),
                    None => Err("expected bytes, found a number outside 0 to 255".into()),
                }
            }
            Shape::Map(entry) => self.map(shape, entry, args),
            Shape::Tuple(items) if items.is_empty() => {
                self.expect_kind("null", shape)?;
                self.word("null").map(|()| Value::UNIT)
            }
            Shape::Tuple(items) => {
                self.expect_kind("array", shape)?;
                let values = self.tuple(items, args)?;
                Ok(Value::record(TypeId::TUPLE, 0, values))
            }
            Shape::Declared(ty, _) if *ty == self.types.any => self.any(),
            Shape::Declared(ty, own) => {
                let own: Vec<_> = own.iter().map(|arg| arg.substitute(args)).collect();
                let info = type_info(*ty);
                if info.is_enum {
                    return self.variant(*ty, info, shape, &own);
                }
                self.expect_kind("object", shape)?;
                let fields = self.fields(*ty, 0, &own)?;
                Ok(Value::record(*ty, 0, fields))
            }
            Shape::Opaque => unreachable!("the type checker allows only types with `Reflect`"),
        }
    }

    fn list(&mut self, shape: &Shape, item: &Shape, args: &[Shape]) -> Decoded<Vec<Value>> {
        self.expect_kind("array", shape)?;
        let mut items = Vec::new();
        self.array(|decoder, _| {
            items.push(decoder.value(item, args)?);
            Ok(())
        })?;
        Ok(items)
    }

    fn map(&mut self, shape: &Shape, entry: &(Shape, Shape), args: &[Shape]) -> Decoded<Value> {
        let key_shape = entry.0.substitute(args);
        let mut entries = Ordered::default();
        if !self.types.has_text_keys(&key_shape) && self.kind()? == "array" {
            let pair = Shape::Tuple(vec![key_shape, entry.1.substitute(args)]);
            for pair in self.list(shape, &pair, args)? {
                let [key, value] = pair.fields() else { unreachable!("a pair has two values") };
                entries.insert(key.clone(), value.clone());
            }
            return Ok(Value::map(entries));
        }
        self.expect_kind("object", shape)?;
        self.object(|decoder, text| {
            let key = match key_shape {
                Shape::Str => Value::str(text.clone()),
                Shape::Declared(ty, _) if decoder.types.has_text_keys(&key_shape) => {
                    Value::tag(ty, decoder.variant_index(type_info(ty), &key_shape, &text)?)
                }
                Shape::Int | Shape::Num => number::parse_int(&text)
                    .ok_or_else(|| format!("expected an int as the key, found \"{text}\""))?,
                _ => {
                    let shape = shape.substitute(args).show();
                    return Err(format!("expected `{shape}` as an array of [key, value]"));
                }
            };
            let value = decoder.at_key(text.into_owned().into(), &entry.1, args)?;
            entries.insert(key, value);
            Ok(())
        })?;
        Ok(Value::map(entries))
    }

    fn tuple(&mut self, shapes: &[Shape], args: &[Shape]) -> Decoded<Vec<Value>> {
        let start = self.at;
        let mut values = Vec::new();
        self.array(|decoder, index| {
            if let Some(shape) = shapes.get(index) {
                values.push(decoder.value(shape, args)?);
                return Ok(());
            }
            decoder.path.pop();
            Err(format!("expected {} items, found more", shapes.len()))
        })?;
        if values.len() < shapes.len() {
            let message = format!("expected {} items, found {}", shapes.len(), values.len());
            return self.fail_at(start, message);
        }
        Ok(values)
    }

    /// The named fields of a struct or variant.
    fn fields(&mut self, ty: TypeId, index: u32, args: &[Shape]) -> Decoded<Vec<Value>> {
        let variant = &type_info(ty).variants[index as usize];
        let keys: Vec<_> = self.types.field_keys(variant).collect();
        let is_strict = find_attribute(&variant.attributes, self.types.no_unknown_keys).is_some();
        let mut values: Vec<Option<Value>> = vec![None; keys.len()];
        let start = self.at;
        self.object(|decoder, key| {
            let Some(index) = keys.iter().position(|known| *known == key) else {
                if !is_strict {
                    return decoder.skip();
                }
                let known: Vec<_> = keys.iter().map(|known| format!("`{known}`")).collect();
                return Err(format!("there is no key `{key}`; the keys are {}", known.join(", ")));
            };
            let shape = &variant.shapes[index];
            values[index] = Some(decoder.at_key(keys[index].into(), shape, args)?);
            Ok(())
        })?;
        let is_option = |shape: &Shape| match shape {
            Shape::Param(index) => matches!(args[*index as usize], Shape::Option(_)),
            _ => matches!(shape, Shape::Option(_)),
        };
        let mut fields = Vec::with_capacity(keys.len());
        for ((value, key), shape) in values.into_iter().zip(keys).zip(&variant.shapes) {
            fields.push(match value.or_else(|| field_default(ty, index, fields.len())) {
                Some(value) => value,
                None if is_option(shape) => Value::option(None),
                None => {
                    self.path.push(Step::Key(key.into()));
                    let expected = shape.substitute(args).show();
                    let message = format!("the key is missing; expected {expected}");
                    return self.fail_at(start, message);
                }
            });
        }
        Ok(fields)
    }

    fn variant_index(&self, info: &'static TypeInfo, shape: &Shape, key: &str) -> Decoded<u32> {
        let types = self.types;
        let position = info.variants.iter().position(|v| types.variant_key(v) == key);
        position.map(|index| index as u32).ok_or_else(|| {
            let known = info.variants.iter().map(|v| format!("`{}`", types.variant_key(v)));
            let known = known.collect::<Vec<_>>().join(", ");
            format!("`{}` has no variant `{key}`; it has {known}", shape.show())
        })
    }

    fn variant(
        &mut self,
        ty: TypeId,
        info: &'static TypeInfo,
        shape: &Shape,
        args: &[Shape],
    ) -> Decoded<Value> {
        let types = self.types;
        if self.kind()? == "string" {
            let key = self.string()?;
            let index = self.variant_index(info, shape, &key)?;
            if !info.variants[index as usize].shapes.is_empty() {
                return Err(format!("the variant `{key}` needs its data: {{\"{key}\": ...}}"));
            }
            return Ok(Value::tag(ty, index));
        }
        self.expect_kind("object", shape)?;
        let start = self.at;
        let mut found = None;
        self.object(|decoder, key| {
            if found.is_some() {
                return Err(format!("expected one key for `{}`, found more", shape.show()));
            }
            let index = decoder.variant_index(info, shape, &key)?;
            let variant = &info.variants[index as usize];
            decoder.path.push(Step::Key(types.variant_key(variant).into()));
            found = Some(decoder.variant_data(ty, index, variant, args)?);
            decoder.path.pop();
            Ok(())
        })?;
        let message = || format!("expected one key for `{}`, found none", shape.show());
        found.map_or_else(|| self.fail_at(start, message()), Ok)
    }

    fn variant_data(
        &mut self,
        ty: TypeId,
        index: u32,
        variant: &'static VariantInfo,
        args: &[Shape],
    ) -> Decoded<Value> {
        let fields = match &variant.shapes[..] {
            [] => {
                self.value(&Shape::Tuple(Vec::new()), &[])?;
                Vec::new()
            }
            shapes if variant.fields.is_some() => {
                self.expect_kind("object", &Shape::Declared(ty, args.to_vec()))?;
                debug_assert_eq!(shapes.len(), variant.field_attributes.len());
                self.fields(ty, index, args)?
            }
            [shape] => vec![self.value(shape, args)?],
            shapes => {
                self.expect_kind("array", &Shape::Tuple(shapes.to_vec()))?;
                self.tuple(shapes, args)?
            }
        };
        Ok(Value::record(ty, index, fields))
    }

    fn whole(&mut self, shape: &Shape) -> Decoded<Value> {
        let value = self.value(shape, &[])?;
        self.skip_space();
        if self.at < self.text.len() { self.syntax("the end") } else { Ok(value) }
    }

    /// The path as the source of a program would write it: `items[2].name`.
    fn show_path(&self) -> String {
        let mut path = String::new();
        for step in &self.path {
            match step {
                Step::Index(index) => write!(path, "[{index}]").unwrap(),
                Step::Key(key) if path.is_empty() => path.push_str(key),
                Step::Key(key) => write!(path, ".{key}").unwrap(),
            }
        }
        path
    }
}

fn decode(text: &str, shape: &Shape) -> Value {
    let mut decoder = Decoder { types: Types::find(), text, at: 0, depth: 0, path: Vec::new() };
    decoder.whole(shape).unwrap_or_else(|message| {
        let line = Value::int(decoder.line() as i64);
        let fields = vec![Value::str(decoder.show_path()), line, Value::str(message)];
        Value::err(Value::record(type_named("std::json", "DecodeError"), 0, fields))
    })
}

pub fn find(name: &str) -> Option<Native> {
    // The last argument is the type. A value also knows its own type, so `encode` ignores it.
    Some(match name {
        "encode" => native!(|a| {
            drop(a.value(1));
            encode(&a.value(0), None)
        }),
        "encode_pretty" => native!(|a| {
            drop(a.value(1));
            encode(&a.value(0), Some(0))
        }),
        "decode" => native!(|a| decode(a.value(0).as_str(), Shape::from_value(&a.value(1)))),
        _ => return None,
    })
}
