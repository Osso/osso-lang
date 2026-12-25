//! `Reader` and `Writer` of `std::fs`: files in pieces.

use crate::code::panic;
use crate::effect::Effect;
use crate::input::Input;
use crate::native::{Native, bytes, count_of, native};
use crate::operations::{compare, show, type_named};
use crate::system::{from_bytes, result};
use crate::task::{lock, shared};
use crate::value::{Data, Shared, TypeId, Value};
use std::cmp::Ordering;
use std::fs::File;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};

struct Reader {
    path: String,
    input: Mutex<Input<File>>,
}

/// It has no buffer: an error of the system must reach the program, and the end of a value cannot
/// give one.
struct Writer {
    path: String,
    file: Mutex<File>,
}

impl Shared for Reader {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn name(&self) -> &'static str {
        "reader"
    }

    fn type_id(&self) -> TypeId {
        type_named("std::fs", "Reader")
    }
}

impl Shared for Writer {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn name(&self) -> &'static str {
        "writer"
    }

    fn type_id(&self) -> TypeId {
        type_named("std::fs", "Writer")
    }
}

fn read<T>(
    reader: &Value,
    work: impl FnOnce(&mut Input<File>) -> io::Result<T>,
    value: impl FnOnce(T) -> Value,
) -> Value {
    let reader: &Reader = shared(reader);
    result(&reader.path, work(&mut lock(&reader.input)), value)
}

fn write(writer: &Value, data: &[u8]) -> Value {
    let writer: &Writer = shared(writer);
    result(&writer.path, lock(&writer.file).write_all(data), |()| Value::UNIT)
}

fn writer(path: &str, file: io::Result<File>) -> Value {
    let object = |file| {
        let writer = Writer { path: path.to_string(), file: Mutex::new(file) };
        Value::object(Data::Shared(Arc::new(writer)))
    };
    result(path, file, object)
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "Reader::open" => native!(Effect::Files, |a| {
            let path = a.value(0);
            let object = |file| {
                let input = Mutex::new(Input::new(file));
                let reader = Reader { path: path.as_str().to_string(), input };
                Value::object(Data::Shared(Arc::new(reader)))
            };
            result(path.as_str(), File::open(path.as_str()), object)
        }),
        "Reader::read_line" => native!(|a| {
            let (reader, limit) = (a.value(0), count_of(&a.value(1)));
            let line = |line: Option<String>| Value::option(line.map(Value::str));
            read(&reader, |input| input.line(limit), line)
        }),
        "Reader::read" => native!(|a| {
            let (reader, limit) = (a.value(0), count_of(&a.value(1)));
            if limit == 0 {
                panic("`read` needs a limit of at least 1");
            }
            read(&reader, |input| input.bytes(limit), from_bytes)
        }),
        "Reader::read_exact" => native!(|a| {
            let (reader, count) = (a.value(0), count_of(&a.value(1)));
            read(&reader, |input| input.exact(count), from_bytes)
        }),
        "Reader::seek" => native!(|a| {
            let (reader, position) = (a.value(0), a.value(1));
            if compare(&position, &Value::int(0)) == Some(Ordering::Less) {
                panic(format!("`seek` needs a position of at least 0, not {}", show(&position)));
            }
            read(&reader, |input| input.seek(count_of(&position) as u64), |()| Value::UNIT)
        }),
        "Writer::create" => native!(Effect::Files, |a| {
            let path = a.value(0);
            writer(path.as_str(), File::create(path.as_str()))
        }),
        "Writer::append" => native!(Effect::Files, |a| {
            let path = a.value(0);
            let file = File::options().append(true).create(true).open(path.as_str());
            writer(path.as_str(), file)
        }),
        "Writer::write" => native!(|a| write(&a.value(0), a.value(1).as_str().as_bytes())),
        "Writer::write_bytes" => native!(|a| write(&a.value(0), bytes(&a.value(1)))),
        _ => return None,
    })
}
