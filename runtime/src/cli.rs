//! `std::cli`: the arguments of a program as a typed value.

use crate::code::{Constant, call, panic};
use crate::native::{Native, native};
use crate::number;
use crate::operations::{VariantInfo, field_default_code, show, type_info, type_named};
use crate::reflect::{Attribute, Shape, find_attribute};
use crate::system::from_bytes;
use crate::value::{TypeId, Value};
use std::cmp::Ordering;
use std::collections::{HashSet, VecDeque};
use std::fmt::Write;

/// The attribute types of `std::cli`.
#[derive(Clone, Copy)]
struct Types {
    help: TypeId,
    short: TypeId,
    required: TypeId,
    at_least: TypeId,
    at_most: TypeId,
    named: TypeId,
    positional: TypeId,
}

fn attribute(attributes: &'static [Attribute], ty: TypeId) -> Option<&'static str> {
    match &find_attribute(attributes, ty)?.fields[..] {
        [Constant::Str(text)] => Some(text),
        _ => None,
    }
}

/// `MaxDepth` and `max_depth` become `max-depth`.
fn kebab(name: &str) -> String {
    let mut out = String::new();
    for (index, character) in name.chars().enumerate() {
        if character == '_' {
            out.push('-');
        } else {
            if character.is_uppercase() && index > 0 {
                out.push('-');
            }
            out.extend(character.to_lowercase());
        }
    }
    out
}

#[derive(PartialEq)]
enum Form {
    Flag,
    /// An option with a value.
    Option,
    /// A value in order.
    Value,
    /// All other values.
    Rest,
    Command,
}

struct Field {
    name: String,
    shape: Shape,
    form: Form,
    help: &'static str,
    /// A list needs at least one value.
    required: bool,
    default_code: Option<usize>,
    short: Option<&'static str>,
    /// The smallest number.
    least: Option<Value>,
    /// The largest number.
    most: Option<Value>,
}

impl Field {
    /// It collects values: all other ones, or those of an option that can come several times.
    fn is_list(&self) -> bool {
        matches!(self.shape, Shape::List(_))
    }

    fn finish(&self, value: Option<Value>, list: Vec<Value>) -> Result<Value, String> {
        if let Some(value) = value {
            return Ok(value);
        }
        if !list.is_empty() {
            return Ok(Value::list(list));
        }
        if let Some(code) = self.default_code {
            return Ok(call(code, []));
        }
        if self.is_list() && !self.required {
            return Ok(Value::list(list));
        }
        match self.form {
            Form::Flag => Ok(Value::FALSE),
            Form::Command => Err("a command is missing".into()),
            _ if matches!(self.shape, Shape::Option(_)) => Ok(Value::option(None)),
            Form::Option => Err(format!("the option `--{}` is missing", self.name)),
            Form::Value => Err(format!("the argument `<{}>` is missing", self.name)),
            Form::Rest => Err(format!("the argument `<{}...>` is missing", self.name)),
        }
    }
}

/// One command: the program itself or a variant of an enum.
struct Command {
    /// The words before the arguments, such as `phone sms`.
    path: String,
    about: String,
    fields: Vec<Field>,
}

enum Problem {
    Version,
    Help(String),
    Wrong(String),
}

impl Problem {
    fn into_error(self, program: &str, version: &str) -> Value {
        let (variant, text) = match self {
            Self::Version => (0, format!("{program} {version}")),
            Self::Help(text) if !version.is_empty() => (0, format!("{text}\n\nversion: {version}")),
            Self::Help(text) => (0, text),
            Self::Wrong(text) => (1, text),
        };
        let ty = type_named("std::cli", "CliError");
        Value::err(Value::record(ty, variant, vec![Value::str(text)]))
    }
}

type Read<T> = Result<T, Problem>;

/// Whether each variant is only a name, so the enum is one value.
fn is_choice(shape: &Shape) -> bool {
    match shape {
        Shape::Declared(ty, _) => {
            let info = type_info(*ty);
            info.is_enum && info.variants.iter().all(|variant| variant.shapes.is_empty())
        }
        _ => false,
    }
}

fn is_command(shape: &Shape) -> bool {
    matches!(shape, Shape::Declared(ty, _) if type_info(*ty).is_enum) && !is_choice(shape)
}

/// A struct in a field: its fields are arguments of the same command.
fn as_group(shape: &Shape) -> Option<(TypeId, &[Shape])> {
    match shape {
        Shape::Declared(ty, args) if !type_info(*ty).is_enum => Some((*ty, args)),
        _ => None,
    }
}

/// The values of the fields of a variant, where the values of a group make one record.
fn grouped(
    (ty, index): (TypeId, u32),
    args: &[Shape],
    values: &mut std::vec::IntoIter<Value>,
) -> Vec<Value> {
    let shapes = type_info(ty).variants[index as usize].shapes.iter();
    let value = |shape: &Shape| match as_group(&shape.substitute(args)) {
        Some((ty, args)) => Value::record(ty, 0, grouped((ty, 0), args, values)),
        None => values.next().expect("each field has a value"),
    };
    shapes.map(value).collect()
}

/// Two arguments of one command cannot have the same name or letter.
fn check_names(fields: &[Field]) {
    let names = fields.iter().map(|field| format!("--{}", field.name));
    let letters = fields.iter().filter_map(|field| Some(format!("-{}", field.short?)));
    let mut known = HashSet::new();
    for name in names.chain(letters) {
        if known.contains(&name) {
            panic(format!("two arguments of one command are `{name}`; change one of them"));
        }
        known.insert(name);
    }
}

impl Types {
    fn find() -> Self {
        let find = |name| type_named("std::cli", name);
        Self {
            help: find("Help"),
            short: find("Short"),
            required: find("Required"),
            at_least: find("AtLeast"),
            at_most: find("AtMost"),
            named: find("Named"),
            positional: find("Positional"),
        }
    }

    fn all(self) -> [TypeId; 7] {
        let Self { help, short, required, at_least, at_most, named, positional } = self;
        [help, short, required, at_least, at_most, named, positional]
    }

    fn form(self, shape: &Shape, attributes: &'static [Attribute], has_default: bool) -> Form {
        let has = |ty| find_attribute(attributes, ty).is_some();
        match shape {
            Shape::Bool => Form::Flag,
            Shape::List(_) if !has(self.named) => Form::Rest,
            _ if has(self.positional) => Form::Value,
            _ if is_command(shape) => Form::Command,
            Shape::Option(_) => Form::Option,
            _ if has_default || has(self.named) => Form::Option,
            _ => Form::Value,
        }
    }

    fn fields(self, ty: TypeId, index: u32, args: &[Shape]) -> Vec<Field> {
        let variant = &type_info(ty).variants[index as usize];
        let names = variant.fields.iter().flatten().enumerate();
        let parts = names.zip(&variant.shapes).zip(&variant.field_attributes);
        let field = |(((position, name), shape), attributes): (
            ((usize, &String), &Shape),
            &'static Vec<Attribute>,
        )| {
            let shape = shape.substitute(args);
            let has = |ty| find_attribute(attributes, ty).is_some();
            let required = matches!(shape, Shape::List(_)) && has(self.required);
            let mut default_code =
                if required { None } else { field_default_code(ty, index, position) };
            if let Some((group, args)) = as_group(&shape) {
                if default_code.is_some() || self.all().into_iter().any(has) {
                    panic(format!(
                        "`{name}` is not one argument: the fields of `{}` are; write attributes and default values there",
                        shape.show()
                    ));
                }
                return self.fields(group, 0, args);
            }
            if shape == Shape::Bool
                && default_code.take().is_some_and(|code| call(code, []) == Value::TRUE)
            {
                panic(format!(
                    "the option `--{}` makes the field true, so its default must be false",
                    kebab(name)
                ));
            }
            let limit = |ty| {
                let attribute = find_attribute(attributes, ty)?;
                let shape = shape_of_values(&shape);
                if !matches!(shape, Shape::Int | Shape::Num | Shape::Float) {
                    panic(format!(
                        "`AtLeast` and `AtMost` are for numbers; remove the attribute from `{name}`, which is {}",
                        shape.show()
                    ));
                }
                attribute.fields.first().map(Constant::value)
            };
            let form = self.form(&shape, attributes, default_code.is_some());
            let help = attribute(attributes, self.help).unwrap_or_default();
            let short = attribute(attributes, self.short);
            let (least, most) = (limit(self.at_least), limit(self.at_most));
            let name = kebab(name);
            vec![Field { name, shape, form, help, required, default_code, short, least, most }]
        };
        let fields: Vec<_> = parts.flat_map(field).collect();
        check_names(&fields);
        if let Some(second) = fields.iter().filter(|field| field.form == Form::Rest).nth(1) {
            panic(format!(
                "only one list can take all other values; write `#[Named {{}}]` at `{}` for an option that can come several times",
                second.name
            ));
        }
        fields
    }

    /// Reads a struct or an enum of commands.
    fn read(self, shape: &Shape, path: &str, about: &str, args: &mut Args) -> Read<Value> {
        let Shape::Declared(ty, type_args) = shape else {
            panic(format!(
                "the arguments of a program must be a struct or an enum, not {}",
                shape.show()
            ))
        };
        let info = type_info(*ty);
        if !info.is_enum {
            let command = Command {
                path: path.into(),
                about: about.into(),
                fields: self.fields(*ty, 0, type_args),
            };
            let values = self.read_fields(&command, args)?;
            return Ok(Value::record(
                *ty,
                0,
                grouped((*ty, 0), type_args, &mut values.into_iter()),
            ));
        }
        let usage = || self.command_usage(shape, path, about);
        let word = match args.next_word()? {
            None => return Err(Problem::Wrong(format!("a command is missing\n\n{}", usage()))),
            Some(word) if is_help(&word) => return Err(Problem::Help(usage())),
            Some(word) => word,
        };
        let word = str::from_utf8(&word)
            .map_err(|_| Problem::Wrong(format!("the command is not UTF-8\n\n{}", usage())))?;
        let position = info.variants.iter().position(|variant| kebab(&variant.name) == word);
        let Some(position) = position else {
            return Err(Problem::Wrong(format!("there is no command `{word}`\n\n{}", usage())));
        };
        let variant = &info.variants[position];
        let path = format!("{path} {word}");
        let about = attribute(&variant.attributes, self.help).unwrap_or_default();
        let fields = match &variant.shapes[..] {
            [inner] if variant.fields.is_none() => {
                vec![self.read(&inner.substitute(type_args), &path, about, args)?]
            }
            shapes if variant.fields.is_none() && !shapes.is_empty() => {
                panic(format!("the command `{word}` must have named fields or one type"))
            }
            _ => {
                let variant = (*ty, position as u32);
                let fields = self.fields(*ty, position as u32, type_args);
                let values =
                    self.read_fields(&Command { path, about: about.into(), fields }, args)?;
                grouped(variant, type_args, &mut values.into_iter())
            }
        };
        Ok(Value::record(*ty, position as u32, fields))
    }

    fn read_fields(self, command: &Command, args: &mut Args) -> Read<Vec<Value>> {
        let wrong =
            |message: String| Problem::Wrong(format!("{message}\n\n{}", self.usage(command)));
        let fields = &command.fields;
        let mut values: Vec<Option<Value>> = fields.iter().map(|_| None).collect();
        let mut lists: Vec<Vec<Value>> = fields.iter().map(|_| Vec::new()).collect();
        while let Some(word) = args.next_word()? {
            if !args.only_values && word == b"--" {
                args.only_values = true;
                continue;
            }
            if !args.only_values && is_help(&word) {
                return Err(Problem::Help(self.usage(command)));
            }
            if let Some((index, value)) = args.read_option(fields, &values, &word).map_err(wrong)? {
                if fields[index].is_list() {
                    lists[index].push(value);
                } else {
                    values[index] = Some(value);
                }
                continue;
            }
            let next = (0..fields.len()).find(|index| {
                let takes_word = matches!(fields[*index].form, Form::Value | Form::Command);
                takes_word && values[*index].is_none()
            });
            if let Some(index) = next {
                let field = &fields[index];
                if field.form == Form::Command {
                    args.words.push_front(word);
                    values[index] =
                        Some(self.read(&field.shape, &command.path, &command.about, args)?);
                } else {
                    values[index] = Some(read_value(field, word).map_err(wrong)?);
                }
            } else if let Some(index) = fields.iter().position(|field| field.form == Form::Rest) {
                lists[index].push(read_value(&fields[index], word).map_err(wrong)?);
            } else {
                return Err(wrong(format!(
                    "the argument `{}` is one too many",
                    format_word(&word)
                )));
            }
        }
        fields
            .iter()
            .zip(values)
            .zip(lists)
            .map(|((field, value), list)| field.finish(value, list).map_err(wrong))
            .collect()
    }

    // Help

    fn usage(self, command: &Command) -> String {
        let mut line = format!("usage: {}", command.path);
        let has_options =
            command.fields.iter().any(|field| matches!(field.form, Form::Flag | Form::Option));
        let has_command = command.fields.iter().any(|field| field.form == Form::Command);
        // The words after a command belong to that command.
        if has_options && has_command {
            line.push_str(" [options]");
        }
        let mut values = Vec::new();
        let mut options = Vec::new();
        // It comes last in the line, because it takes all other words.
        let mut rest = None;
        for field in &command.fields {
            match field.form {
                Form::Value => {
                    let name = &field.name;
                    let text = if can_be_missing(field) {
                        format!("[{name}]")
                    } else {
                        format!("<{name}>")
                    };
                    write!(line, " {text}").unwrap();
                    values.push((text, help_text(field)));
                }
                Form::Rest => {
                    let name = &field.name;
                    let text = if field.required {
                        format!("<{name}...>")
                    } else {
                        format!("[{name}...]")
                    };
                    rest = Some(text.clone());
                    values.push((text, help_text(field)));
                }
                Form::Command => line.push_str(" <command>"),
                Form::Flag | Form::Option => {
                    let short = field.short.map_or(String::new(), |letter| format!("-{letter}, "));
                    let value = match field.form {
                        Form::Flag => "",
                        _ if field.is_list() => " <value>...",
                        _ => " <value>",
                    };
                    options.push((format!("{short}--{}{value}", field.name), help_text(field)));
                }
            }
        }
        if let Some(rest) = rest {
            line.push(' ');
            line.push_str(&rest);
        }
        if has_options && !has_command {
            line.push_str(" [options]");
        }
        let commands = command.fields.iter().find(|field| field.form == Form::Command);
        let commands = commands.map_or(Vec::new(), |field| self.commands(&field.shape));
        page(
            &command.about,
            &line,
            &[("arguments", values), ("options", options), ("commands", commands)],
        )
    }

    fn command_usage(self, shape: &Shape, path: &str, about: &str) -> String {
        page(about, &format!("usage: {path} <command>"), &[("commands", self.commands(shape))])
    }

    fn commands(self, shape: &Shape) -> Vec<(String, String)> {
        let Shape::Declared(ty, _) = shape else { return Vec::new() };
        let row = |variant: &'static VariantInfo| {
            let help = attribute(&variant.attributes, self.help).unwrap_or_default();
            (kebab(&variant.name), help.to_string())
        };
        type_info(*ty).variants.iter().map(row).collect()
    }
}

struct Args {
    words: VecDeque<Vec<u8>>,
    version_enabled: bool,
    /// After `--`, a word that starts with `-` is a value.
    only_values: bool,
}

impl Args {
    fn check_version(&self) -> Read<()> {
        if self.version_enabled
            && !self.only_values
            && self.words.front().is_some_and(|w| w == b"--version")
        {
            return Err(Problem::Version);
        }
        Ok(())
    }

    /// Option values are consumed directly by `read_option`, not here.
    fn next_word(&mut self) -> Read<Option<Vec<u8>>> {
        self.check_version()?;
        Ok(self.words.pop_front())
    }

    fn read_option(
        &mut self,
        fields: &[Field],
        values: &[Option<Value>],
        word: &[u8],
    ) -> Result<Option<(usize, Value)>, String> {
        if self.only_values {
            return Ok(None);
        }
        let Some((index, attached)) = find_option(fields, word) else {
            if is_option(word) {
                return Err(format!("there is no option `{}`", format_word(word)));
            }
            return Ok(None);
        };
        let field = &fields[index];
        if values[index].is_some() {
            return Err(format!("the option `--{}` is there twice", field.name));
        }
        if field.form == Form::Flag {
            if let Some(rest) = attached {
                let joined = joined_option(fields, word, &rest)
                    .ok_or_else(|| format!("the option `--{}` has no value", field.name))?;
                self.words.push_front(joined);
            }
            return Ok(Some((index, Value::TRUE)));
        }
        let data = attached
            .or_else(|| self.words.pop_front())
            .ok_or_else(|| format!("the option `--{}` needs a value", field.name))?;
        Ok(Some((index, read_value(field, data)?)))
    }
}

fn format_word(word: &[u8]) -> String {
    str::from_utf8(word).map_or_else(|_| word.escape_ascii().to_string(), str::to_owned)
}

fn is_help(word: &[u8]) -> bool {
    word == b"--help" || word == b"-h"
}

/// A negative number is a value, except `-3` in a program with the letter `3`.
fn is_option(word: &[u8]) -> bool {
    matches!(word, [b'-', first, ..] if !first.is_ascii_digit() && *first != b'.')
}

/// The option that a word names, and the value in the same word: `--limit=5` or `-l5`.
fn find_option(fields: &[Field], word: &[u8]) -> Option<(usize, Option<Vec<u8>>)> {
    let is_named = |field: &Field| matches!(field.form, Form::Flag | Form::Option);
    if let Some(long) = word.strip_prefix(b"--") {
        let mut parts = long.splitn(2, |byte| *byte == b'=');
        let name = parts.next()?;
        let index =
            fields.iter().position(|field| is_named(field) && field.name.as_bytes() == name)?;
        return Some((index, parts.next().map(<[u8]>::to_vec)));
    }
    let short = word.strip_prefix(b"-")?;
    let matching = |field: &Field| {
        let rest = short.strip_prefix(field.short?.as_bytes())?;
        if field.form == Form::Flag && is_longer_number(short) {
            return None;
        }
        is_named(field).then(|| (!rest.is_empty()).then(|| rest.to_vec()))
    };
    fields.iter().enumerate().find_map(|(index, field)| Some((index, matching(field)?)))
}

/// A digit flag wins for `-3`, but not for `-30`, `-3.5`, `-3e2` or `-3/4`.
fn is_longer_number(short: &[u8]) -> bool {
    if short.len() < 2 || !short[0].is_ascii_digit() {
        return false;
    }
    let Ok(text) = str::from_utf8(short) else { return false };
    text.parse::<f64>().is_ok() || (text.contains('/') && number::parse_num(text).is_some())
}

/// The next option in a word of joined letters: `-n5` after the `v` of `-vn5`.
fn joined_option(fields: &[Field], word: &[u8], rest: &[u8]) -> Option<Vec<u8>> {
    let next = [b"-", rest].concat();
    let is_known = is_help(&next) || find_option(fields, &next).is_some();
    (!word.starts_with(b"--") && !rest.starts_with(b"-") && is_known).then_some(next)
}

/// The type of one value: `T` for `Option<T>` and `List<T>`.
fn shape_of_values(shape: &Shape) -> &Shape {
    match shape {
        Shape::Option(item) | Shape::List(item) => item,
        shape => shape,
    }
}

/// `None` for a float that is not a number.
fn compare_with_limit(value: &Value, limit: &Value) -> Option<Ordering> {
    match value.as_float() {
        Some(float) => float.partial_cmp(&number::to_float(limit)),
        None => number::compare(value, limit),
    }
}

fn read_value(field: &Field, word: Vec<u8>) -> Result<Value, String> {
    let shape = shape_of_values(&field.shape);
    let value = if *shape == Shape::Bytes {
        from_bytes(word)
    } else {
        let text = str::from_utf8(&word).map_err(|_| format!("`{}` is not UTF-8", field.name))?;
        read_text(field, shape, text)?
    };
    if matches!(field.shape, Shape::Option(_)) { Ok(Value::some(value)) } else { Ok(value) }
}

fn read_text(field: &Field, shape: &Shape, text: &str) -> Result<Value, String> {
    let value = match shape {
        Shape::Str => Some(Value::str(text)),
        Shape::Int => number::parse_int(text),
        Shape::Num => number::parse_num(text),
        Shape::Float => text.parse().ok().map(Value::float),
        Shape::Declared(ty, _) if is_choice(shape) => {
            let variants = &type_info(*ty).variants;
            let position = variants.iter().position(|variant| kebab(&variant.name) == text);
            position.map(|position| Value::tag(*ty, position as u32))
        }
        _ => panic(format!("an argument of a program cannot be {}", shape.show())),
    };
    let limits =
        [(&field.least, Ordering::Less, "at least"), (&field.most, Ordering::Greater, "at most")];
    for (limit, wrong, words) in limits {
        if let (Some(value), Some(limit)) = (&value, limit)
            && compare_with_limit(value, limit).is_none_or(|order| order == wrong)
        {
            return Err(format!("`{}` must be {words} {}, not `{text}`", field.name, show(limit)));
        }
    }
    match value {
        Some(value) => Ok(value),
        None => Err(format!("`{}` must be {}, not `{text}`", field.name, expected(shape))),
    }
}

fn expected(shape: &Shape) -> String {
    match shape {
        Shape::Declared(ty, _) => {
            let names: Vec<_> =
                type_info(*ty).variants.iter().map(|variant| kebab(&variant.name)).collect();
            format!("one of {}", names.join(", "))
        }
        _ => format!("a value of type {}", shape.show()),
    }
}

fn can_be_missing(field: &Field) -> bool {
    field.default_code.is_some()
        || matches!(field.shape, Shape::Option(_))
        || (field.is_list() && !field.required)
}

fn help_text(field: &Field) -> String {
    let mut text = field.help.to_string();
    let shape = shape_of_values(&field.shape);
    if is_choice(shape) {
        write!(text, " ({})", expected(shape)).unwrap();
    }
    if field.form == Form::Option && !can_be_missing(field) {
        text.push_str(" (required)");
    }
    for (limit, words) in [(&field.least, "at least"), (&field.most, "at most")] {
        if let Some(limit) = limit {
            write!(text, " ({words} {})", show(limit)).unwrap();
        }
    }
    if let Some(default) = default_text(field) {
        write!(text, " (default: {default})").unwrap();
    }
    text.trim_start().to_string()
}

/// The default as the user would write it. The text of `None`, a flag, a list or an
/// empty text would not help.
fn default_text(field: &Field) -> Option<String> {
    if field.is_list() {
        return None;
    }
    let value = call(field.default_code?, []);
    let value = match value.type_id() {
        TypeId::OPTION => value.fields().first()?,
        _ => &value,
    };
    let text = match value.as_tag() {
        Some((ty, variant)) => kebab(&type_info(ty).variants[variant as usize].name),
        None => show(value),
    };
    let needs_quotes = text.trim() != text || text.contains(char::is_control);
    if text.is_empty() {
        None
    } else if needs_quotes {
        Some(format!("{text:?}"))
    } else {
        Some(text)
    }
}

fn page(about: &str, usage: &str, sections: &[(&str, Vec<(String, String)>)]) -> String {
    let mut page = String::new();
    if !about.is_empty() {
        write!(page, "{about}\n\n").unwrap();
    }
    page.push_str(usage);
    let rows = sections.iter().flat_map(|(_, rows)| rows);
    let width = rows.map(|(name, _)| name.chars().count()).max().unwrap_or(0);
    for (title, rows) in sections.iter().filter(|(_, rows)| !rows.is_empty()) {
        write!(page, "\n\n{title}:").unwrap();
        for (name, help) in rows {
            let row = format!("  {name:width$}  {help}");
            write!(page, "\n{}", row.trim_end()).unwrap();
        }
    }
    page
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "read_bytes" => native!(|a| {
            let (program, about, words) = (a.value(0), a.value(1), a.value(2));
            let (version, shape) = (a.value(3), a.value(4));
            let (program, version) = (program.as_str(), version.as_str());
            let words = words.as_list().iter().map(|word| word.as_bytes().to_vec()).collect();
            let mut args = Args { words, version_enabled: !version.is_empty(), only_values: false };
            // A leading --version must not evaluate field defaults.
            args.check_version()
                .and_then(|()| {
                    Types::find().read(
                        Shape::from_value(&shape),
                        program,
                        about.as_str(),
                        &mut args,
                    )
                })
                .unwrap_or_else(|problem| problem.into_error(program, version))
        }),
        _ => return None,
    })
}
