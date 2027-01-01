//! `Reader` and `Writer` of `std::fs`: files in pieces.

use crate::code::panic;
use crate::effect::Effect;
use crate::input::Input;
use crate::native::{Native, byte_of, bytes, count_of, native, read_limit};
use crate::operations::{compare, show, type_named};
use crate::system::{display_path, from_bytes, result};
use crate::task::{lock, shared};
use crate::value::{Data, Shared, TypeId, Value};
use std::cmp::Ordering;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::sync::{Arc, Mutex};

struct Reader {
    path: String,
    input: Mutex<Input<File>>,
}

/// It has no buffer: an error of the system must reach the program, and the end of a value cannot
/// give one.
struct Writer {
    path: String,
    /// The system puts each write at the end of the file.
    appends: bool,
    file: Mutex<File>,
}

/// The lock belongs to the open file, so it ends when the file closes.
struct FileLock {
    _file: File,
}

impl Shared for FileLock {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn name(&self) -> &'static str {
        "file lock"
    }

    fn type_id(&self) -> TypeId {
        type_named("std::fs", "FileLock")
    }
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

fn change(writer: &Value, work: impl FnOnce(&mut File) -> io::Result<()>) -> Value {
    let writer: &Writer = shared(writer);
    result(&writer.path, work(&mut lock(&writer.file)), |()| Value::UNIT)
}

fn write(writer: &Value, data: &[u8]) -> Value {
    change(writer, |file| file.write_all(data))
}

/// A place in a file or its length; `need` starts the message when it is negative.
fn offset(need: &str, value: &Value) -> u64 {
    if compare(value, &Value::int(0)) == Some(Ordering::Less) {
        panic(format!("{need} of at least 0, not {}", show(value)));
    }
    count_of(value) as u64
}

/// The first byte and the number of bytes of a lock. For the system, 0 bytes is the whole rest.
fn part_of_lock(part: &Value) -> (i64, i64) {
    let Some(range) = part.fields().first() else { return (0, 0) };
    let need = "a lock needs a `part`";
    let [start, end] = [0, 1].map(|index| offset(need, &range.fields()[index]));
    if end > 1 << 63 {
        panic(format!("{need} ending at or before 9223372036854775808, not {}", show(range)));
    }
    if end <= start {
        panic(format!("{need} with at least one byte, not {}", show(range)));
    }
    // Only the entire addressable range needs a length wider than off_t.
    let length = i64::try_from(end - start).unwrap_or(0);
    (start as i64, length)
}

/// Gives `None` when another lock is in the way and `waits` is false.
fn take_lock(path: &str, shared: bool, part: &Value, waits: bool) -> io::Result<Option<File>> {
    let (start, count) = part_of_lock(part);
    let file = File::options().read(shared).write(!shared).open(path)?;
    let kind = if shared { libc::F_RDLCK } else { libc::F_WRLCK };
    let wanted = libc::flock {
        l_type: kind as i16,
        l_whence: libc::SEEK_SET as i16,
        l_start: start,
        l_len: count,
        l_pid: 0,
    };
    let command = if waits { libc::F_OFD_SETLKW } else { libc::F_OFD_SETLK };
    loop {
        // SAFETY: the file is open, and the system only reads `wanted`.
        if unsafe { libc::fcntl(file.as_raw_fd(), command, &wanted) } == 0 {
            return Ok(Some(file));
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EINTR) => {}
            Some(libc::EAGAIN | libc::EACCES) if !waits => return Ok(None),
            _ => return Err(error),
        }
    }
}

fn file_lock(file: File) -> Value {
    Value::object(Data::Shared(Arc::new(FileLock { _file: file })))
}

fn open_reader(path: &OsStr) -> Value {
    let name = display_path(path);
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) => return crate::system::io_error(&name, &error),
    };
    let reader = Reader { path: name, input: Mutex::new(Input::new(file)) };
    Value::object(Data::Shared(Arc::new(reader)))
}

fn writer(path: &str, appends: bool, file: io::Result<File>) -> Value {
    let object = |file| {
        let writer = Writer { path: path.to_string(), appends, file: Mutex::new(file) };
        Value::object(Data::Shared(Arc::new(writer)))
    };
    result(path, file, object)
}

pub fn find(name: &str) -> Option<Native> {
    Some(match name {
        "Reader::open" => native!(Effect::Files, |a| open_reader(OsStr::new(a.value(0).as_str()))),
        "Reader::open_bytes" => {
            native!(Effect::Files, |a| open_reader(OsStr::from_bytes(bytes(&a.value(0)))))
        }
        "Reader::metadata" => {
            native!(|a| { read(&a.value(0), |input| input.metadata(), crate::system::metadata) })
        }
        "Reader::read_line" => native!(|a| {
            let (reader, limit) = (a.value(0), count_of(&a.value(1)));
            let line = |line: Option<String>| Value::option(line.map(Value::str));
            read(&reader, |input| input.line(limit), line)
        }),
        "Reader::read" => native!(|a| {
            let (reader, limit) = (a.value(0), read_limit("read", &a.value(1)));
            read(&reader, |input| input.bytes(limit), from_bytes)
        }),
        "Reader::read_until" => native!(|a| {
            let (reader, byte) = (a.value(0), byte_of(&a.value(1)));
            let limit = read_limit("read_until", &a.value(2));
            read(&reader, |input| input.until(byte, limit), from_bytes)
        }),
        "Reader::read_up_to" => native!(|a| {
            let (reader, count) = (a.value(0), count_of(&a.value(1)));
            read(&reader, |input| input.up_to(count), from_bytes)
        }),
        "Reader::read_exact" => native!(|a| {
            let (reader, count) = (a.value(0), count_of(&a.value(1)));
            read(&reader, |input| input.exact(count), from_bytes)
        }),
        "Reader::seek" => native!(|a| {
            let (reader, position) = (a.value(0), offset("`seek` needs a position", &a.value(1)));
            read(&reader, |input| input.seek(position), |()| Value::UNIT)
        }),
        "FileLock::take" => native!(Effect::Files, |a| {
            let (path, shared, part) = (a.value(0), a.value(1), a.value(2));
            let taken = take_lock(path.as_str(), shared.is_true(), &part, true);
            result(path.as_str(), taken, |file| file_lock(file.expect("it waited for the lock")))
        }),
        "FileLock::try_take" => native!(Effect::Files, |a| {
            let (path, shared, part) = (a.value(0), a.value(1), a.value(2));
            let taken = take_lock(path.as_str(), shared.is_true(), &part, false);
            result(path.as_str(), taken, |file| Value::option(file.map(file_lock)))
        }),
        "Writer::create" => native!(Effect::Files, |a| {
            let path = a.value(0);
            writer(path.as_str(), false, File::create(path.as_str()))
        }),
        "Writer::open" => native!(Effect::Files, |a| {
            let path = a.value(0);
            writer(path.as_str(), false, File::options().write(true).open(path.as_str()))
        }),
        "Writer::append" => native!(Effect::Files, |a| {
            let path = a.value(0);
            let file = File::options().append(true).create(true).open(path.as_str());
            writer(path.as_str(), true, file)
        }),
        "Writer::seek" => native!(|a| {
            let (writer, position) = (a.value(0), offset("`seek` needs a position", &a.value(1)));
            if shared::<Writer>(&writer).appends {
                panic(
                    "`append` writes only at the end of the file; use `Writer::open` with `seek`",
                );
            }
            change(&writer, |file| file.seek(SeekFrom::Start(position)).map(|_| ()))
        }),
        "Writer::set_len" => native!(|a| {
            let (writer, length) = (a.value(0), offset("`set_len` needs a length", &a.value(1)));
            change(&writer, |file| file.set_len(length))
        }),
        "Writer::write" => native!(|a| write(&a.value(0), a.value(1).as_str().as_bytes())),
        "Writer::write_bytes" => native!(|a| write(&a.value(0), bytes(&a.value(1)))),
        _ => return None,
    })
}
