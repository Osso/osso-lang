//! Files, programs, the environment and the clock.

use crate::code::panic;
use crate::effect::Effect;
use crate::native::{Native, byte_of, count_of, native, read_limit};
use crate::number;
use crate::operations::{show, type_named};
use crate::value::{Data, TypeId, Value};
use std::ffi::{CString, OsStr, OsString};
use std::fs;
use std::io::{self, BufRead, ErrorKind, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The variants of `std::fs::IoErrorKind`, in the order of the declaration.
#[repr(u32)]
enum Kind {
    NotFound,
    PermissionDenied,
    AlreadyExists,
    TimedOut,
    Other,
}

pub(crate) fn io_error(path: &str, error: &io::Error) -> Value {
    let kind = match error.kind() {
        ErrorKind::NotFound => Kind::NotFound,
        ErrorKind::PermissionDenied => Kind::PermissionDenied,
        ErrorKind::AlreadyExists => Kind::AlreadyExists,
        ErrorKind::TimedOut => Kind::TimedOut,
        _ => Kind::Other,
    };
    let kind = Value::tag(type_named("std::fs", "IoErrorKind"), kind as u32);
    let text = error.to_string();
    // Rust adds the number of the error, which says nothing to a reader.
    let message = text.rsplit_once(" (os error ").map_or(&*text, |(message, _)| message);
    let fields = vec![kind, Value::str(path), Value::str(message)];
    Value::err(Value::record(type_named("std::fs", "IoError"), 0, fields))
}

pub(crate) fn result<T>(
    path: &str,
    result: io::Result<T>,
    value: impl FnOnce(T) -> Value,
) -> Value {
    result.map_or_else(|error| io_error(path, &error), value)
}

/// The system does not tell which of the two paths it refused, so the error names both.
fn between(action: &str, to: &str, outcome: io::Result<()>) -> io::Result<()> {
    outcome.map_err(|error| {
        io::Error::new(error.kind(), format!("the {action} to {to} failed: {error}"))
    })
}

/// `fs::copy` alone would first empty a file that is its own target, also through a link.
fn copy_file(from: &str, to: &str) -> io::Result<()> {
    if let (Ok(source), Ok(target)) = (fs::metadata(from), fs::metadata(to))
        && (source.dev(), source.ino()) == (target.dev(), target.ino())
    {
        return Err(io::Error::other("both are the same file"));
    }
    fs::copy(from, to).map(|_| ())
}

fn done(path: &str, outcome: io::Result<()>) -> Value {
    result(path, outcome, |()| Value::UNIT)
}

pub(crate) fn data(value: &Value) -> &[u8] {
    match value.data() {
        Some(Data::Bytes(bytes)) => bytes,
        _ => unreachable!("the type checker allows only bytes here"),
    }
}

pub(crate) fn from_bytes(bytes: Vec<u8>) -> Value {
    Value::object(Data::Bytes(bytes))
}

/// The names in a directory, sorted: those that are UTF-8, and the others with replacements.
fn list_directory(path: &str) -> io::Result<[Vec<String>; 2]> {
    let (mut names, mut lossy) = (Vec::new(), Vec::new());
    for entry in fs::read_dir(path)? {
        match entry?.file_name().into_string() {
            Ok(name) => names.push(name),
            Err(name) => lossy.push(name.to_string_lossy().into_owned()),
        }
    }
    names.sort();
    lossy.sort();
    Ok([names, lossy])
}

fn list_utf8(path: &str) -> io::Result<Vec<String>> {
    let [names, lossy] = list_directory(path)?;
    match lossy.first() {
        Some(name) => Err(io::Error::other(format!("the name {name} is not UTF-8"))),
        None => Ok(names),
    }
}

fn str_list(names: Vec<String>) -> Value {
    Value::list(names.into_iter().map(Value::str).collect())
}

fn with_byte_path(path: &Value, action: impl FnOnce(&OsStr) -> io::Result<Value>) -> Value {
    let path = OsStr::from_bytes(data(path));
    action(path).unwrap_or_else(|error| io_error(&display_path(path), &error))
}

fn directory_items<T>(
    path: &OsStr,
    sort: bool,
    detail: impl Fn(&fs::DirEntry) -> io::Result<T>,
    item: impl Fn(Vec<u8>, T) -> Value,
) -> io::Result<Value> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        entries.push((entry.file_name().into_vec(), detail(&entry)?));
    }
    if sort {
        entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    }
    Ok(Value::list(entries.into_iter().map(|(name, info)| item(name, info)).collect()))
}

// Do not scan the program's type declarations for each entry in a directory walk.
static FILE_KIND: LazyLock<TypeId> = LazyLock::new(|| type_named("std::fs", "FileKind"));
static METADATA: LazyLock<TypeId> = LazyLock::new(|| type_named("std::fs", "Metadata"));

fn entries_bytes(path: &OsStr) -> io::Result<Value> {
    let entry = type_named("std::fs", "DirEntry");
    let kind = *FILE_KIND;
    directory_items(path, true, fs::DirEntry::file_type, |name, file_type| {
        let tag = Value::tag(kind, file_kind(file_type) as u32);
        Value::record(entry, 0, vec![from_bytes(name), tag])
    })
}

pub(crate) fn display_path(path: &OsStr) -> String {
    path.to_str().map_or_else(|| path.as_bytes().escape_ascii().to_string(), str::to_owned)
}

/// The variants of `std::fs::FileKind`, in the order of the declaration.
#[repr(u32)]
enum FileKind {
    File,
    Dir,
    Link,
    Other,
}

fn file_kind(file_type: fs::FileType) -> FileKind {
    match file_type {
        kind if kind.is_file() => FileKind::File,
        kind if kind.is_dir() => FileKind::Dir,
        kind if kind.is_symlink() => FileKind::Link,
        _ => FileKind::Other,
    }
}

pub(crate) fn metadata(found: fs::Metadata) -> Value {
    let kind = file_kind(found.file_type());
    let fields = vec![
        Value::tag(*FILE_KIND, kind as u32),
        Value::int(found.len() as i64),
        number::seconds(found.mtime().into(), found.mtime_nsec()),
        Value::int(i64::from(found.mode() & 0o7777)),
        Value::int(i64::from(found.uid())),
        Value::int(i64::from(found.gid())),
        Value::wide(i128::from(found.nlink())),
        Value::wide(i128::from(found.ino())),
        Value::wide(i128::from(found.dev())),
        // Linux st_blocks counts 512-byte units, not the preferred I/O block size.
        Value::wide(i128::from(found.blocks()) * 512),
    ];
    Value::record(*METADATA, 0, fields)
}

fn utf8_path(path: PathBuf) -> io::Result<String> {
    let not_text = |path: OsString| io::Error::other(format!("{} is not UTF-8", path.display()));
    path.into_os_string().into_string().map_err(not_text)
}

pub fn create_temp_dir() -> io::Result<String> {
    let base = utf8_path(std::env::temp_dir())?;
    utf8_path(create_temp_dir_in(Path::new(&base))?)
}

pub fn create_temp_dir_in(base: &Path) -> io::Result<PathBuf> {
    let name = base.join("osso-XXXXXX").into_os_string().into_encoded_bytes();
    let mut name = CString::new(name)?.into_bytes_with_nul();
    // SAFETY: the name is writable and ends with a zero byte.
    if unsafe { libc::mkdtemp(name.as_mut_ptr().cast()) }.is_null() {
        return Err(io::Error::last_os_error());
    }
    name.pop();
    Ok(OsString::from_vec(name).into())
}

fn append(path: &str, text: &str) -> io::Result<()> {
    fs::OpenOptions::new().append(true).create(true).open(path)?.write_all(text.as_bytes())
}

/// Writes a new file next to the old one and gives it the name, so nobody sees a part of it.
fn replace(path: &str, data: &[u8], sync: bool) -> io::Result<()> {
    let target = replacement_target(Path::new(path))?;
    let permissions = match fs::metadata(&target) {
        Ok(known) if known.is_file() => Some(known.permissions()),
        Ok(_) => return Err(io::Error::other("only a regular file can be replaced")),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    write_atomic(&target, sync, |file| {
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.write_all(data)
    })
}

/// `canonicalize` detects cycles but cannot give the destination of a dangling link.
fn replacement_target(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Ok(target) => return Ok(target),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut target = path.to_path_buf();
    loop {
        match fs::read_link(&target) {
            Ok(next) if next.is_absolute() => target = next,
            Ok(next) => target = containing_directory(&target).canonicalize()?.join(next),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(target),
            Err(error) => return Err(error),
        }
    }
}

fn containing_directory(path: &Path) -> &Path {
    path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

/// Publish a complete file by rename. The caller chooses whether to resolve symbolic links.
pub fn write_atomic(
    target: &Path,
    sync: bool,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let directory = containing_directory(target);
    let (new, mut file) = create_beside(directory, target)?;
    let written = write(&mut file).and_then(|()| if sync { file.sync_all() } else { Ok(()) });
    drop(file);
    written.and_then(|()| fs::rename(&new, target)).inspect_err(|_| {
        if let Err(error) = fs::remove_file(&new) {
            crate::native::report_error(format_args!("cannot remove {}: {error}", new.display()));
        }
    })?;
    if sync { fs::File::open(directory)?.sync_all() } else { Ok(()) }
}

/// Makes a file with a name that no other file in the directory has.
fn create_beside(directory: &Path, target: &Path) -> io::Result<(PathBuf, fs::File)> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    loop {
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(".new-{}-{count}", std::process::id()));
        if path.file_name() == target.file_name() {
            continue;
        }
        match fs::File::create_new(&path) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            file => return Ok((path, file?)),
        }
    }
}

fn set_mode(path: &str, mode: &Value) -> io::Result<()> {
    let bits = mode.as_small().and_then(|mode| u32::try_from(mode).ok());
    match bits.filter(|bits| *bits <= 0o7777) {
        Some(bits) => fs::set_permissions(path, fs::Permissions::from_mode(bits)),
        None => panic(format!("{} is not a valid mode", show(mode))),
    }
}

/// Sets the time of the path itself, also when it is a symbolic link.
fn set_modified(path: &str, modified: &Value) -> io::Result<()> {
    let whole = number::floor(modified);
    let part = number::subtract(modified, &whole);
    let nanoseconds =
        number::floor(&number::multiply(&part, &Value::int(number::NANOS_PER_SECOND)));
    let (Some(seconds), Some(nanoseconds)) = (whole.as_small(), nanoseconds.as_small()) else {
        panic(format!("{} is not a valid time", show(modified)))
    };
    let access = libc::timespec { tv_sec: 0, tv_nsec: libc::UTIME_OMIT };
    let times = [access, libc::timespec { tv_sec: seconds, tv_nsec: nanoseconds }];
    let name = CString::new(path)?;
    let flags = libc::AT_SYMLINK_NOFOLLOW;
    // SAFETY: the name ends with a zero byte, and `times` has the two times that the call reads.
    if unsafe { libc::utimensat(libc::AT_FDCWD, name.as_ptr(), times.as_ptr(), flags) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn path_text(path: Option<&OsStr>) -> Value {
    // A part of a str that is cut at `/` is UTF-8.
    Value::option(path.and_then(OsStr::to_str).filter(|text| !text.is_empty()).map(Value::str))
}

pub fn find_fs(name: &str) -> Option<Native> {
    Some(match name {
        "read_text" => native!(Effect::Files, |a| {
            let path = a.value(0);
            result(path.as_str(), fs::read_to_string(path.as_str()), Value::str)
        }),
        "read_bytes" => native!(Effect::Files, |a| {
            let path = a.value(0);
            result(path.as_str(), fs::read(path.as_str()), from_bytes)
        }),
        "write_text" => native!(Effect::Files, |a| {
            let (path, text) = (a.value(0), a.value(1));
            done(path.as_str(), fs::write(path.as_str(), text.as_str()))
        }),
        "write_bytes" => native!(Effect::Files, |a| {
            let (path, bytes) = (a.value(0), a.value(1));
            done(path.as_str(), fs::write(path.as_str(), data(&bytes)))
        }),
        "replace_text" => native!(Effect::Files, |a| {
            let (path, text, sync) = (a.value(0), a.value(1), a.value(2));
            done(path.as_str(), replace(path.as_str(), text.as_str().as_bytes(), sync.is_true()))
        }),
        "replace_bytes" => native!(Effect::Files, |a| {
            let (path, bytes, sync) = (a.value(0), a.value(1), a.value(2));
            done(path.as_str(), replace(path.as_str(), data(&bytes), sync.is_true()))
        }),
        "append_text" => native!(Effect::Files, |a| {
            let (path, text) = (a.value(0), a.value(1));
            done(path.as_str(), append(path.as_str(), text.as_str()))
        }),
        "set_mode" => native!(Effect::Files, |a| {
            let (path, mode) = (a.value(0), a.value(1));
            done(path.as_str(), set_mode(path.as_str(), &mode))
        }),
        "set_modified" => native!(Effect::Files, |a| {
            let (path, modified) = (a.value(0), a.value(1));
            done(path.as_str(), set_modified(path.as_str(), &modified))
        }),
        "exists" => {
            native!(Effect::Files, |a| Value::bool(Path::new(a.value(0).as_str()).exists()))
        }
        "is_file" => {
            native!(Effect::Files, |a| Value::bool(Path::new(a.value(0).as_str()).is_file()))
        }
        "is_dir" => {
            native!(Effect::Files, |a| Value::bool(Path::new(a.value(0).as_str()).is_dir()))
        }
        "metadata" => native!(Effect::Files, |a| {
            let path = a.value(0);
            result(path.as_str(), fs::symlink_metadata(path.as_str()), metadata)
        }),
        "metadata_bytes" => native!(Effect::Files, |a| {
            with_byte_path(&a.value(0), |path| fs::symlink_metadata(path).map(metadata))
        }),
        "target_metadata_bytes" => native!(Effect::Files, |a| {
            with_byte_path(&a.value(0), |path| fs::metadata(path).map(metadata))
        }),
        "canonical" => native!(Effect::Files, |a| {
            let path = a.value(0);
            result(path.as_str(), fs::canonicalize(path.as_str()).and_then(utf8_path), Value::str)
        }),
        "create_link" => native!(Effect::Files, |a| {
            let (target, path) = (a.value(0), a.value(1));
            done(path.as_str(), symlink(target.as_str(), path.as_str()))
        }),
        "create_hard_link" => native!(Effect::Files, |a| {
            let (from, path) = (a.value(0), a.value(1));
            let linked = fs::hard_link(from.as_str(), path.as_str());
            done(from.as_str(), between("link", path.as_str(), linked))
        }),
        "read_link" => native!(Effect::Files, |a| {
            let path = a.value(0);
            result(path.as_str(), fs::read_link(path.as_str()).and_then(utf8_path), Value::str)
        }),
        "read_link_bytes" => native!(Effect::Files, |a| {
            with_byte_path(&a.value(0), |path| {
                Ok(from_bytes(fs::read_link(path)?.into_os_string().into_vec()))
            })
        }),
        "create_temp_dir" => native!(Effect::Files, |_| {
            let base = std::env::temp_dir();
            result(&base.to_string_lossy(), create_temp_dir(), Value::str)
        }),
        "list" => native!(Effect::Files, |a| {
            let path = a.value(0);
            result(path.as_str(), list_utf8(path.as_str()), str_list)
        }),
        "list_lossy" => native!(Effect::Files, |a| {
            let path = a.value(0);
            result(path.as_str(), list_directory(path.as_str()), |lists| {
                let fields = lists.map(str_list).into();
                Value::record(type_named("std::fs", "Listing"), 0, fields)
            })
        }),
        "list_bytes" => native!(Effect::Files, |a| {
            let sort = a.value(1).is_true();
            with_byte_path(&a.value(0), |path| {
                directory_items(path, sort, |_| Ok(()), |name, ()| from_bytes(name))
            })
        }),
        "entries_bytes" => native!(Effect::Files, |a| with_byte_path(&a.value(0), entries_bytes)),
        "create_dir" => native!(Effect::Files, |a| {
            let path = a.value(0);
            done(path.as_str(), fs::create_dir_all(path.as_str()))
        }),
        "copy" => native!(Effect::Files, |a| {
            let (from, to) = (a.value(0), a.value(1));
            let copied = copy_file(from.as_str(), to.as_str());
            done(from.as_str(), between("copy", to.as_str(), copied))
        }),
        "rename" => native!(Effect::Files, |a| {
            let (from, to) = (a.value(0), a.value(1));
            let moved = fs::rename(from.as_str(), to.as_str());
            done(from.as_str(), between("move", to.as_str(), moved))
        }),
        "sync" => native!(Effect::Files, |a| {
            let path = a.value(0);
            done(path.as_str(), fs::File::open(path.as_str()).and_then(|file| file.sync_all()))
        }),
        "remove_file" => native!(Effect::Files, |a| {
            let path = a.value(0);
            done(path.as_str(), fs::remove_file(path.as_str()))
        }),
        "remove_dir" => native!(Effect::Files, |a| {
            let path = a.value(0);
            done(path.as_str(), fs::remove_dir(path.as_str()))
        }),
        "remove_dir_all" => native!(Effect::Files, |a| {
            let path = a.value(0);
            done(path.as_str(), fs::remove_dir_all(path.as_str()))
        }),
        "join" => native!(|a| {
            let (base, part) = (a.value(0), a.value(1));
            path_text(Some(Path::new(base.as_str()).join(part.as_str()).as_os_str()))
                .fields()
                .first()
                .cloned()
                .unwrap_or_else(|| Value::str(""))
        }),
        "join_bytes" => native!(|a| {
            let (base, part) = (a.value(0), a.value(1));
            let base = Path::new(OsStr::from_bytes(data(&base)));
            let joined = base.join(OsStr::from_bytes(data(&part)));
            from_bytes(joined.into_os_string().into_vec())
        }),
        "parent" => {
            native!(|a| { path_text(Path::new(a.value(0).as_str()).parent().map(Path::as_os_str)) })
        }
        "file_name" => native!(|a| path_text(Path::new(a.value(0).as_str()).file_name())),
        _ => return None,
    })
}

static ARGS: std::sync::OnceLock<Vec<OsString>> = std::sync::OnceLock::new();

/// Sets the arguments that the program sees. Call it once, before the program starts.
pub fn set_args(args: Vec<OsString>) {
    assert!(ARGS.set(args).is_ok(), "the arguments are already set");
}

pub fn find_env(name: &str) -> Option<Native> {
    Some(match name {
        "args" => native!(Effect::Environment, |_| {
            let text = |arg: &OsString| {
                let Some(word) = arg.to_str() else {
                    panic("a program argument is not UTF-8; use `env::args_bytes()`");
                };
                Value::str(word)
            };
            Value::list(ARGS.get().into_iter().flatten().map(text).collect())
        }),
        "args_bytes" => native!(Effect::Environment, |_| {
            let bytes = |arg: &OsString| from_bytes(arg.as_encoded_bytes().to_vec());
            Value::list(ARGS.get().into_iter().flatten().map(bytes).collect())
        }),
        "var" => native!(Effect::Environment, |a| {
            let name = a.value(0);
            // The system function panics for these names.
            let is_valid = !name.as_str().is_empty() && !name.as_str().contains(['=', '\0']);
            let value = if is_valid { std::env::var(name.as_str()).ok() } else { None };
            Value::option(value.map(Value::str))
        }),
        "vars" => native!(Effect::Environment, |_| {
            let all = std::env::vars_os().filter_map(|(name, value)| {
                let (name, value) = (name.into_string().ok()?, value.into_string().ok()?);
                Some((Value::str(name), Value::str(value)))
            });
            Value::map(all.collect())
        }),
        "current_dir" => native!(Effect::Environment, |_| {
            result(".", std::env::current_dir(), |path| Value::str(path.display().to_string()))
        }),
        _ => return None,
    })
}

/// Data that ends before the wanted count is an error.
pub(crate) fn require_count(found: usize, count: usize) -> io::Result<()> {
    if found < count {
        let message = format!("the data ends after {found} of {count} bytes");
        return Err(io::Error::new(ErrorKind::UnexpectedEof, message));
    }
    Ok(())
}

fn read_line() -> io::Result<Option<String>> {
    let mut line = String::new();
    if io::stdin().lock().read_line(&mut line)? == 0 {
        return Ok(None);
    }
    if line.ends_with('\n') {
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
    }
    Ok(Some(line))
}

/// What is there now, at most `limit` bytes. It is empty only at the end.
fn read_input(limit: usize) -> io::Result<Vec<u8>> {
    let mut input = io::stdin().lock();
    let found = input.fill_buf()?;
    let data = found[..limit.min(found.len())].to_vec();
    input.consume(data.len());
    Ok(data)
}

fn read_up_to(count: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    io::stdin().lock().take(count as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn read_until(byte: u8, limit: usize) -> io::Result<Vec<u8>> {
    crate::input::read_record(&mut io::stdin().lock(), byte, limit, &mut Vec::new())
}

const INPUT: &str = "standard input";

pub fn find_io(name: &str) -> Option<Native> {
    Some(match name {
        "write" => native!(|a| {
            crate::native::write_out(a.value(0).as_str().as_bytes());
            Value::UNIT
        }),
        "write_bytes" => native!(|a| {
            crate::native::write_out(crate::native::bytes(&a.value(0)));
            Value::UNIT
        }),
        "write_error" => native!(|a| {
            crate::native::write_error(crate::native::bytes(&a.value(0)));
            Value::UNIT
        }),
        "read_line" => {
            native!(Effect::Input, |_| {
                result(INPUT, read_line(), |line| Value::option(line.map(Value::str)))
            })
        }
        "read" => native!(Effect::Input, |a| {
            let limit = read_limit("read", &a.value(0));
            result(INPUT, read_input(limit), from_bytes)
        }),
        "read_until" => native!(Effect::Input, |a| {
            let byte = byte_of(&a.value(0));
            let limit = read_limit("read_until", &a.value(1));
            result(INPUT, read_until(byte, limit), from_bytes)
        }),
        "read_up_to" => native!(Effect::Input, |a| {
            result(INPUT, read_up_to(count_of(&a.value(0))), from_bytes)
        }),
        "read_exact" => native!(Effect::Input, |a| {
            let count = count_of(&a.value(0));
            let complete = read_up_to(count).and_then(|bytes| {
                require_count(bytes.len(), count)?;
                Ok(bytes)
            });
            result(INPUT, complete, from_bytes)
        }),
        "read_all" => native!(Effect::Input, |_| {
            let mut text = String::new();
            let read = io::stdin().lock().read_to_string(&mut text);
            result(INPUT, read.map(|_| text), Value::str)
        }),
        "read_all_bytes" => native!(Effect::Input, |_| {
            let mut bytes = Vec::new();
            let read = io::stdin().lock().read_to_end(&mut bytes);
            result(INPUT, read.map(|_| bytes), from_bytes)
        }),
        _ => return None,
    })
}

// Time

fn seconds(duration: Duration) -> Value {
    number::seconds(duration.as_secs().into(), duration.subsec_nanos().into())
}

/// `action` is what the program wants to do for this time.
pub(crate) fn duration(seconds: &Value, action: &str) -> Duration {
    Duration::try_from_secs_f64(number::to_float(seconds))
        .unwrap_or_else(|_| panic(format!("cannot {action} for {} seconds", show(seconds))))
}

fn whole_seconds(unix: &Value) -> libc::time_t {
    let whole = number::floor(unix);
    whole.as_small().unwrap_or_else(|| panic(format!("the time {} is too large", show(unix))))
}

/// A time of the C library as `std::time::DateTime`.
fn date_time(unix: &Value, convert: Convert) -> Value {
    let whole = whole_seconds(unix);
    // SAFETY: zero is a valid value for each field, and both pointers are valid.
    let time = unsafe {
        let mut time: libc::tm = std::mem::zeroed();
        if convert(&raw const whole, &raw mut time).is_null() {
            panic(format!("the time {} is too large", show(unix)));
        }
        time
    };
    let fields = [
        i64::from(time.tm_year) + 1900,
        i64::from(time.tm_mon) + 1,
        time.tm_mday.into(),
        time.tm_hour.into(),
        time.tm_min.into(),
        time.tm_sec.into(),
        // The C library starts with Sunday.
        i64::from(time.tm_wday + 6) % 7,
        time.tm_gmtoff,
    ];
    Value::record(type_named("std::time", "DateTime"), 0, fields.map(Value::int).into())
}

type Convert = unsafe extern "C" fn(*const libc::time_t, *mut libc::tm) -> *mut libc::tm;

/// The time of the C library from year, month, day, hour, minute and second.
fn parts_to_tm(parts: &[Value]) -> libc::tm {
    let part = |index: usize, change: i64| {
        let part = parts[index].as_small().and_then(|part| part.checked_add(change));
        part.and_then(|part| i32::try_from(part).ok())
            .unwrap_or_else(|| panic(format!("{} is not a part of a date", show(&parts[index]))))
    };
    // SAFETY: zero is a valid value for each field.
    let mut time: libc::tm = unsafe { std::mem::zeroed() };
    time.tm_year = part(0, -1900);
    time.tm_mon = part(1, -1);
    time.tm_mday = part(2, 0);
    time.tm_hour = part(3, 0);
    time.tm_min = part(4, 0);
    time.tm_sec = part(5, 0);
    // The C library finds out whether summer time applies.
    time.tm_isdst = -1;
    time
}

fn calendar_seconds(
    parts: &[Value],
    convert: unsafe extern "C" fn(*mut libc::tm) -> libc::time_t,
) -> Value {
    let mut time = parts_to_tm(parts);
    // -1 is also a valid timestamp. Only successful conversions set the weekday.
    time.tm_wday = -1;
    // SAFETY: the pointer refers to an initialized, writable calendar.
    let seconds = unsafe { convert(&raw mut time) };
    if time.tm_wday == -1 {
        panic("the date is outside the system calendar");
    }
    Value::int(seconds)
}

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

pub fn find_time(name: &str) -> Option<Native> {
    Some(match name {
        "now" => native!(Effect::Clock, |_| {
            let now = SystemTime::now().duration_since(UNIX_EPOCH);
            seconds(now.expect("the clock is after 1970"))
        }),
        "monotonic" => native!(Effect::Clock, |_| seconds(START.elapsed())),
        "sleep" => native!(|a| {
            std::thread::sleep(duration(&a.value(0), "sleep"));
            Value::UNIT
        }),
        "utc" => native!(|a| date_time(&a.value(0), libc::gmtime_r)),
        "local" => native!(Effect::Clock, |a| date_time(&a.value(0), libc::localtime_r)),
        "from_local" => native!(Effect::Clock, |a| {
            let parts: Vec<_> = (0..6).map(|index| a.value(index)).collect();
            calendar_seconds(&parts, libc::mktime)
        }),
        "unix_seconds" => native!(|a| {
            let value = a.value(0);
            let utc = calendar_seconds(value.fields(), libc::timegm);
            number::subtract(&utc, &value.fields()[7])
        }),
        _ => return None,
    })
}
