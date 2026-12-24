//! `std::toml`. The text becomes JSON or comes from it, so `std::json` alone knows the types.

use crate::code::panic;
use crate::native::{Native, native};
use crate::operations::type_named;
use crate::value::{TypeId, Value};
use num_bigint::BigInt;
use serde_json::Value as Json;
use toml::Spanned;
use toml::Value as Toml;
use toml::de::{DeInteger, DeTable, DeValue};

/// The message and the position of an error.
type Wrong = (String, usize);

/// JSON text with one line for each entry of a table or an array.
struct Writer {
    json: String,
    /// The position in the TOML text of the entry on each line.
    places: Vec<usize>,
}

impl Writer {
    fn value(&mut self, value: &Spanned<DeValue>) -> Result<(), Wrong> {
        let start = value.span().start;
        let json = match value.get_ref() {
            DeValue::String(text) => Json::from(&**text).to_string(),
            DeValue::Integer(number) => integer(number).to_string(),
            DeValue::Float(number) => {
                let number: f64 = number.as_str().parse().expect("the parser checked it");
                let finite = serde_json::Number::from_f64(number);
                finite
                    .ok_or_else(|| (format!("the number `{number}` is not finite"), start))?
                    .to_string()
            }
            DeValue::Boolean(value) => value.to_string(),
            DeValue::Datetime(time) => Json::from(time.to_string()).to_string(),
            DeValue::Array(items) => {
                return self.entries('[', ']', items.iter(), |writer, item| {
                    writer.places.push(item.span().start);
                    writer.value(item)
                });
            }
            DeValue::Table(fields) => return self.table(fields),
        };
        self.json += &json;
        Ok(())
    }

    fn table(&mut self, fields: &DeTable) -> Result<(), Wrong> {
        self.entries('{', '}', fields.iter(), |writer, (key, value)| {
            writer.places.push(key.span().start);
            writer.json += &Json::from(&**key.get_ref()).to_string();
            writer.json.push(':');
            writer.value(value)
        })
    }

    fn entries<T>(
        &mut self,
        open: char,
        close: char,
        entries: impl Iterator<Item = T>,
        mut write: impl FnMut(&mut Self, T) -> Result<(), Wrong>,
    ) -> Result<(), Wrong> {
        self.json.push(open);
        for (index, entry) in entries.enumerate() {
            self.json += if index == 0 { "\n" } else { ",\n" };
            write(self, entry)?;
        }
        self.json.push(close);
        Ok(())
    }
}

fn integer(number: &DeInteger) -> BigInt {
    BigInt::parse_bytes(number.as_str().as_bytes(), number.radix()).expect("the parser checked it")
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

fn decode(text: &str) -> Result<(String, Vec<usize>), Wrong> {
    let table = DeTable::parse(text).map_err(|error| {
        let start = error.span().map_or(0, |span| span.start);
        (error.to_string().trim_end().to_string(), start)
    })?;
    let mut writer = Writer { json: String::new(), places: vec![0] };
    writer.table(table.get_ref())?;
    Ok((writer.json, writer.places))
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
        "to_json" => native!(|a| {
            let text = a.value(0);
            let breaks: Vec<_> = text.as_str().match_indices('\n').map(|(at, _)| at).collect();
            let line = |place| Value::int(1 + breaks.partition_point(|at| *at < place) as i64);
            match decode(text.as_str()) {
                Ok((json, places)) => {
                    let lines = Value::list(places.into_iter().map(line).collect());
                    Value::record(TypeId::TUPLE, 0, vec![Value::str(json), lines])
                }
                Err((message, place)) => {
                    let fields = vec![Value::str(message), line(place)];
                    Value::err(Value::record(type_named("std::toml", "SyntaxError"), 0, fields))
                }
            }
        }),
        "from_json" => native!(|a| Value::str(encode(a.value(0).as_str()))),
        _ => return None,
    })
}
