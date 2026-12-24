//! `std::toml`. The text becomes JSON or comes from it, so `std::json` alone knows the types.

use crate::code::panic;
use crate::native::{Native, native};
use crate::operations::type_named;
use crate::value::Value;
use serde_json::Value as Json;
use toml::Value as Toml;

fn to_json(value: Toml) -> Result<Json, String> {
    Ok(match value {
        Toml::String(text) => text.into(),
        Toml::Integer(number) => number.into(),
        Toml::Float(number) => serde_json::Number::from_f64(number)
            .ok_or_else(|| format!("the number `{number}` is not finite"))?
            .into(),
        Toml::Boolean(value) => value.into(),
        Toml::Datetime(time) => time.to_string().into(),
        Toml::Array(items) => items.into_iter().map(to_json).collect::<Result<_, _>>()?,
        Toml::Table(fields) => {
            let fields = fields.into_iter().map(|(name, value)| Ok((name, to_json(value)?)));
            Json::Object(fields.collect::<Result<_, String>>()?)
        }
    })
}

/// `None` has no form in TOML, so the field is left out.
fn from_json(value: Json) -> Option<Toml> {
    Some(match value {
        Json::Null => return None,
        Json::Bool(value) => Toml::Boolean(value),
        Json::Number(number) => match number.as_i64() {
            Some(number) => Toml::Integer(number),
            None if number.is_f64() => Toml::Float(number.as_f64().expect("it is a float")),
            None => panic(format!("TOML has no integer as large as {number}")),
        },
        Json::String(text) => Toml::String(text),
        Json::Array(items) => {
            let item =
                |item| from_json(item).unwrap_or_else(|| panic("TOML has no `None` in a list"));
            Toml::Array(items.into_iter().map(item).collect())
        }
        Json::Object(fields) => {
            let field = |(name, value)| Some((name, from_json(value)?));
            Toml::Table(fields.into_iter().filter_map(field).collect())
        }
    })
}

/// An error has a message, and the line when it is known.
fn decode(text: &str) -> Result<String, (String, Option<i64>)> {
    let table: toml::Table = toml::from_str(text).map_err(|error| {
        let line = |start: usize| 1 + text[..start].matches('\n').count() as i64;
        (error.to_string(), error.span().map(|span| line(span.start)))
    })?;
    let json = to_json(Toml::Table(table)).map_err(|message| (message, None))?;
    Ok(json.to_string())
}

fn encode(json: &str) -> String {
    let value = serde_json::from_str(json).expect("`std::json` wrote it");
    match from_json(value) {
        Some(Toml::Table(table)) => {
            toml::to_string_pretty(&table).expect("a table has a TOML form")
        }
        _ => panic("a TOML text is a struct or a map with `str` keys"),
    }
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "to_json" => native!(|a| match decode(a.value(0).as_str()) {
            Ok(json) => Value::str(json),
            Err((message, line)) => {
                let line = Value::option(line.map(Value::int));
                let fields = vec![Value::str(message.trim_end()), line];
                Value::err(Value::record(type_named("std::toml", "SyntaxError"), 0, fields))
            }
        }),
        "from_json" => native!(|a| Value::str(encode(a.value(0).as_str()))),
        _ => return None,
    })
}
