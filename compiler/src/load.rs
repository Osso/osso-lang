//! Puts an image in memory, connects it to the runtime, and runs it.

use crate::image::{Export, Header, Image, Stored};
use crate::llvm;
use crate::trace::{MAX_CALLS, Trace};
use addr2line::gimli::{self, EndianSlice, LittleEndian};
use object::{Object as _, ObjectSection, ObjectSymbol};
use osso_binding::Library;
use osso_runtime::code::{self, Constant, Frame, Panic, Tables};
use osso_runtime::operations::{set_hooks, set_types};
use osso_runtime::{foreign, native, system};
use std::ffi::{CStr, CString, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{FromRawFd, IntoRawFd};
use std::path::Path;
use std::sync::LazyLock;

pub enum Outcome {
    Done,
    /// `main` returned this error.
    Failed(String),
    Panicked(Panic),
}

/// Programs opt into non-text arguments by linking `env::args_bytes`. For existing programs,
/// reject such arguments before `main` can have any side effects.
fn set_args(header: &Header, args: Vec<OsString>) -> Result<(), String> {
    if let Some(arg) = args.iter().find(|arg| arg.to_str().is_none())
        && !header.natives.iter().any(|(module, name)| module == "std::env" && name == "args_bytes")
    {
        return Err(format!("the argument {} is not UTF-8", arg.display()));
    }
    system::set_args(args);
    Ok(())
}

/// Runs a program. A process can do this once, because the runtime tables are global.
///
/// `args` are the arguments of the program.
pub fn run(
    image: Image,
    libraries: &[&'static Library],
    args: Vec<OsString>,
) -> Result<Outcome, String> {
    set_args(&image.header, args)?;
    let trace = image.trace;
    start(image.header, &image.code, libraries, move || trace)
}

/// Runs a program that `osso build` wrote.
pub fn run_stored(image: Stored, args: Vec<OsString>) -> Result<Outcome, String> {
    set_args(&image.header, args)?;
    let trace = image.trace;
    let mut libraries = osso_std::libraries();
    if !image.object.is_empty() {
        libraries.extend(load_object(&image.object)?);
    }
    start(image.header, &image.code, &libraries, move || {
        postcard::from_bytes(&trace).expect("the file of the program is complete")
    })
}

/// The functions of a library from `osso build --library`.
pub struct Guest {
    pub interface: String,
    functions: Vec<Export>,
}

impl Guest {
    /// Makes the library ready. A copy of the runtime can do this once.
    pub fn open(image: Stored) -> Result<Self, String> {
        let mut header = image.header;
        let exports = header.exports.take().ok_or("this is a program and not a library")?;
        let trace = image.trace;
        let mut libraries = osso_std::libraries();
        if !image.object.is_empty() {
            libraries.extend(load_object(&image.object)?);
        }
        let address = prepare(header, &image.code, &libraries, move || {
            postcard::from_bytes(&trace).expect("the file of the library is complete")
        })?;
        let mut functions = exports.functions;
        functions.iter_mut().for_each(|function| function.code = address(function.code));
        Ok(Self { interface: exports.interface, functions })
    }

    /// Calls a function with encoded arguments, on the stack of the caller.
    pub fn call(&self, index: usize, input: &[u8]) -> Vec<u8> {
        let function = &self.functions[index];
        foreign::answer(function.code, &function.params, input)
    }
}

/// As `run`, but only makes the code ready. Its functions are for `run_function`.
pub fn load(image: Image, libraries: &[&'static Library]) -> Result<Address, String> {
    system::set_args(Vec::new());
    let trace = image.trace;
    prepare(image.header, &image.code, libraries, move || trace)
}

fn load_code(code: &[u8], natives: &[(String, String)]) -> Result<usize, String> {
    let memory = Memory::new(code.len())?;
    memory.write(0, code);
    for (index, name) in natives.iter().enumerate() {
        memory.write(8 * index, &find_native(name)?.to_le_bytes());
    }
    memory.finish()?;
    Ok(memory.address)
}

fn find_native((module, name): &(String, String)) -> Result<usize, String> {
    let function = native::find_code(module, name);
    let function = function.ok_or_else(|| format!("the runtime has no `{module}::{name}`"))?;
    Ok(function as *const () as usize)
}

/// Code from LLVM.
struct Object {
    table: *const usize,
}

impl Object {
    fn open(bytes: &[u8], natives: &[(String, String)]) -> Result<Self, String> {
        let name = CString::new(memory_file(bytes)?).expect("the name has no zero");
        // SAFETY: the names are C strings, and the object comes from `llvm::generate`, so it has
        // both tables. The native table has one word for each function.
        unsafe {
            let object = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if object.is_null() {
                let error = CStr::from_ptr(libc::dlerror()).to_string_lossy().into_owned();
                return Err(format!("the code cannot be loaded: {error}"));
            }
            let find = |name: &str| {
                let name = CString::new(name).expect("the name has no zero");
                libc::dlsym(object, name.as_ptr()).cast::<usize>()
            };
            let (table, addresses) = (find(llvm::CODE), find(llvm::NATIVES));
            for (index, name) in natives.iter().enumerate() {
                addresses.add(index).write(find_native(name)?);
            }
            let mut place: libc::Dl_info = std::mem::zeroed();
            libc::dladdr(table.cast(), &raw mut place);
            let (base, bytes) = (place.dli_fbase.addr(), bytes.to_vec());
            if let Some(detail) = wanted_names() {
                let functions = object_functions(&bytes)?;
                let start = functions.iter().map(|(start, ..)| start).min().unwrap_or(&0);
                let end = functions.iter().map(|(_, end, _)| end).max().unwrap_or(&0);
                detach_from_file(base + start, base + end)?;
                write_names(
                    match detail {
                        Detail::Functions => functions,
                        Detail::Lines => object_lines(&bytes, functions)?,
                    },
                    base,
                )?;
            }
            code::set_tracer(Box::new(move |frames| {
                describe_object(&bytes, base, frames)
                    .unwrap_or_else(|error| format!("  the positions cannot be read: {error}\n"))
            }));
            Ok(Self { table })
        }
    }

    fn code(&self, index: usize) -> usize {
        // SAFETY: the compiler gives only indexes of the table.
        unsafe { self.table.add(index).read() }
    }
}

/// What a profile shows for each address.
enum Detail {
    Functions,
    Lines,
}

/// The profile that the user wants.
fn wanted_names() -> Option<Detail> {
    match std::env::var("OSSO_PERF").as_deref() {
        Ok("1") => Some(Detail::Functions),
        Ok("lines") => Some(Detail::Lines),
        _ => None,
    }
}

/// Tells `perf` the names of the functions in memory, in the file where it looks for them.
fn write_names(
    functions: impl IntoIterator<Item = (usize, usize, String)>,
    base: usize,
) -> Result<(), String> {
    let path = format!("/tmp/perf-{}.map", std::process::id());
    write_map(Path::new(&path), functions, base).map_err(|error| format!("{path}: {error}"))
}

fn write_map(
    path: &Path,
    functions: impl IntoIterator<Item = (usize, usize, String)>,
    base: usize,
) -> io::Result<()> {
    system::write_atomic(path, false, |file| {
        let mut output = io::BufWriter::new(file);
        for (start, end, name) in functions {
            writeln!(output, "{:x} {:x} {name}", base + start, end - start)?;
        }
        output.flush()
    })
}

#[test]
fn profile_map_replaces_only_its_own_entry() {
    use std::fs;
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target");
    let root = system::create_temp_dir_in(&target).unwrap();
    let source = root.join("main.osl");
    let map = root.join("profile.map");
    let original = b"fn main() {}\n";
    fs::write(&source, original).unwrap();
    std::os::unix::fs::symlink(&source, &map).unwrap();
    let names = [(10, 27, "main".into()), (27, 28, "next".into())];
    let entries = names.into_iter().inspect(|_| assert_eq!(fs::read(&map).unwrap(), original));
    write_map(&map, entries, 256).unwrap();
    assert_eq!(fs::read(&map).unwrap(), b"10a 11 main\n11b 1 next\n");
    assert_eq!(fs::read(&source).unwrap(), original);
    fs::remove_dir_all(root).unwrap();
}

/// Replaces code from a file with a copy in plain memory, because `perf` reads the file of
/// `write_names` only for such memory.
///
/// # Safety
/// `start..end` is executable code that no thread runs now.
unsafe fn detach_from_file(start: usize, end: usize) -> Result<(), String> {
    const PAGE: usize = 4096;
    let start = start / PAGE * PAGE;
    let size = end.next_multiple_of(PAGE) - start;
    let address = start as *mut libc::c_void;
    // SAFETY: the caller owns the range, and the copy has the same bytes at the same addresses.
    unsafe {
        let code = std::slice::from_raw_parts(address.cast::<u8>(), size).to_vec();
        let access = libc::PROT_READ | libc::PROT_WRITE;
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED;
        if libc::mmap(address, size, access, flags, -1, 0) == libc::MAP_FAILED {
            return Err(format!("no memory for code: {}", io::Error::last_os_error()));
        }
        std::ptr::copy_nonoverlapping(code.as_ptr(), address.cast(), size);
        if libc::mprotect(address, size, libc::PROT_READ | libc::PROT_EXEC) != 0 {
            return Err(format!("code cannot run: {}", io::Error::last_os_error()));
        }
    }
    Ok(())
}

type ReleaseObject<'a> = object::read::elf::ElfFile64<'a, object::LittleEndian>;

/// The functions of a shared object, with the names in the program.
fn object_functions(object: &[u8]) -> Result<Vec<(usize, usize, String)>, String> {
    let (object, context) = positions(object)?;
    let mut functions = Vec::new();
    for symbol in object.symbols().filter(|symbol| symbol.size() > 0) {
        let calls = context.find_frames(symbol.address()).skip_all_loads();
        let mut calls = calls.map_err(|error| error.to_string())?;
        let mut name = None;
        // The last one is the function itself; the others are in it.
        while let Some(call) = calls.next().map_err(|error| error.to_string())? {
            name = call.function;
        }
        let Some(name) = name else { continue };
        let name = name.raw_name().map_err(|error| error.to_string())?.into_owned();
        let start = symbol.address() as usize;
        functions.push((start, start + symbol.size() as usize, name));
    }
    Ok(functions)
}

/// The source lines of functions. Code that the compiler added has the name of its function.
fn object_lines(
    object: &[u8],
    functions: Vec<(usize, usize, String)>,
) -> Result<Vec<(usize, usize, String)>, String> {
    let (_, context) = positions(object)?;
    let mut lines = Vec::new();
    for (start, end, function) in functions {
        let places = context.find_location_range(start as u64, end as u64);
        for (address, size, place) in places.map_err(|error| error.to_string())? {
            let name = match (place.file, place.line) {
                (Some(file), Some(line)) => format!("{file}:{line}"),
                _ => function.clone(),
            };
            let address = address as usize;
            lines.push((address.max(start), end.min(address + size as usize), name));
        }
    }
    Ok(lines)
}

type Positions<'a> = addr2line::Context<EndianSlice<'a, LittleEndian>>;

fn positions(bytes: &[u8]) -> Result<(ReleaseObject<'_>, Positions<'_>), String> {
    let object = ReleaseObject::parse(bytes).map_err(|error| error.to_string())?;
    let section = |id: gimli::SectionId| {
        let data = object.section_by_name(id.name()).and_then(|section| section.data().ok());
        Ok::<_, gimli::Error>(EndianSlice::new(data.unwrap_or_default(), LittleEndian))
    };
    let context = gimli::Dwarf::load(section)
        .and_then(addr2line::Context::from_dwarf)
        .map_err(|error| error.to_string())?;
    Ok((object, context))
}

/// The calls of a panic, the newest first, with the calls that LLVM put into their callers.
fn describe_object(object: &[u8], base: usize, frames: &[Frame]) -> Result<String, String> {
    let (_, context) = positions(object)?;
    let mut lines = Vec::new();
    for frame in frames {
        // The address is after the call.
        let Some(address) = frame.address.checked_sub(base + 1) else { continue };
        let found = context.find_frames(address as u64).skip_all_loads();
        let mut calls = found.map_err(|error| error.to_string())?;
        while let Some(call) = calls.next().map_err(|error| error.to_string())? {
            let (Some(name), Some(place)) = (call.function, call.location) else { continue };
            let name = name.raw_name().map_err(|error| error.to_string())?;
            // Code that the compiler added has no line.
            let (Some(file), Some(line @ 1..)) = (place.file, place.line) else { continue };
            let column = place.column.unwrap_or(0);
            lines.push(format!("  at {file}:{line}:{column} in {name}\n"));
        }
    }
    if lines.len() > MAX_CALLS {
        lines.truncate(MAX_CALLS);
        lines.push("  ...\n".into());
    }
    Ok(lines.concat())
}

/// Loads a shared object that is in the memory.
fn load_object(object: &[u8]) -> Result<Vec<&'static Library>, String> {
    foreign::load(Path::new(&memory_file(object)?))
}

/// Puts an object in a file in memory and returns its path. The file stays open: `dlopen` knows an
/// object by its path, and a closed file would give its number, and so its path, to the next one.
fn memory_file(bytes: &[u8]) -> Result<String, String> {
    // SAFETY: the name is a C string, and the new descriptor belongs to the file alone.
    let mut file = unsafe {
        let descriptor = libc::memfd_create(c"code".as_ptr(), libc::MFD_CLOEXEC);
        if descriptor < 0 {
            return Err(format!("no memory for code: {}", io::Error::last_os_error()));
        }
        File::from_raw_fd(descriptor)
    };
    file.write_all(bytes).map_err(|error| format!("no memory for code: {error}"))?;
    Ok(format!("/proc/self/fd/{}", file.into_raw_fd()))
}

fn start(
    header: Header,
    code: &[u8],
    libraries: &[&'static Library],
    trace: impl FnOnce() -> Trace + Send + Sync + 'static,
) -> Result<Outcome, String> {
    let main = header.main;
    let address = prepare(header, code, libraries, trace)?;
    Ok(run_function(address(main)))
}

/// Gives the address of a function from its offset in the header.
pub type Address = Box<dyn Fn(usize) -> usize>;

/// Makes the code of an image ready to run.
fn prepare(
    header: Header,
    code: &[u8],
    libraries: &[&'static Library],
    trace: impl FnOnce() -> Trace + Send + Sync + 'static,
) -> Result<Address, String> {
    let address: Address = if header.is_object {
        let object = Object::open(code, &header.natives)?;
        Box::new(move |index| object.code(index))
    } else {
        let base = load_code(code, &header.natives)?;
        let trace: &'static LazyLock<Trace, _> = Box::leak(Box::new(LazyLock::new(trace)));
        if wanted_names().is_some() {
            let functions = trace.functions();
            write_names(functions.map(|(start, end, name)| (start, end, name.into())), base)?;
        }
        code::set_tracer(Box::new(move |frames| trace.describe(base, frames)));
        code::set_owner(Box::new(move |address, visit| {
            if let Some(offset) = address.checked_sub(base) {
                trace.owned(offset, visit);
            }
        }));
        Box::new(move |offset| base + offset)
    };
    foreign::set_libraries(libraries);
    set_types(header.types);
    set_hooks(header.hooks.into_iter().map(|(key, offset)| (key, address(offset))).collect());
    let methods = header.methods.into_iter().map(|(key, offset)| (key, address(offset))).collect();
    let place = |constant| match constant {
        Constant::Computed(offset) => Constant::Computed(address(offset)),
        other => other,
    };
    let constants = header.constants.into_iter().map(place).collect();
    code::set_tables(Tables { constants, methods });
    Ok(address)
}

/// Runs a function without parameters.
pub fn run_function(entry: usize) -> Outcome {
    let result = in_main_thread(move || {
        let result = code::call(entry, []);
        let error = || osso_runtime::operations::show(&result.fields()[0]);
        result.is_err().then(error)
    });
    match result {
        Ok(None) => Outcome::Done,
        Ok(Some(error)) => Outcome::Failed(error),
        Err(panic) => Outcome::Panicked(panic),
    }
}

/// The command and each forked test already have the large main stack.
pub fn in_main_thread<T>(work: impl FnOnce() -> T) -> Result<T, Panic> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| code::run(work))).map_err(|payload| {
        match payload.downcast::<Panic>() {
            Ok(panic) => *panic,
            Err(other) => std::panic::resume_unwind(other),
        }
    })
}

/// Memory for code. It stays until the process ends.
struct Memory {
    address: usize,
    size: usize,
}

unsafe extern "C" {
    /// Tells the unwinder of the C runtime about frames in a new code region.
    fn __register_frame(table: *const u8);
}

impl Memory {
    fn new(size: usize) -> Result<Self, String> {
        let size = size.max(1);
        // SAFETY: a new private mapping does not touch existing memory.
        let address = unsafe {
            let access = libc::PROT_READ | libc::PROT_WRITE;
            let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
            libc::mmap(std::ptr::null_mut(), size, access, flags, -1, 0)
        };
        if address == libc::MAP_FAILED {
            return Err(format!("no memory for code: {}", std::io::Error::last_os_error()));
        }
        Ok(Self { address: address as usize, size })
    }

    fn write(&self, offset: usize, bytes: &[u8]) {
        assert!(offset + bytes.len() <= self.size);
        // SAFETY: the assertion keeps the copy inside the mapping, which is still writable.
        unsafe {
            let to = (self.address + offset) as *mut u8;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
        }
    }

    /// Makes the code executable and registers its frames, so that a panic can pass through them.
    fn finish(&self) -> Result<(), String> {
        // SAFETY: the mapping belongs to this struct, and nothing writes to it any more.
        let result = unsafe {
            let access = libc::PROT_READ | libc::PROT_EXEC;
            libc::mprotect(self.address as *mut libc::c_void, self.size, access)
        };
        if result != 0 {
            return Err(format!("code cannot run: {}", std::io::Error::last_os_error()));
        }
        let table: &'static [u8] = Vec::leak(self.unwind_table());
        // SAFETY: the table has the format of `.eh_frame`, ends with a zero, and is never freed.
        unsafe { __register_frame(table.as_ptr()) };
        Ok(())
    }

    /// One rule for the whole region: the frame is at `rbp`, below the return address. It holds at
    /// every call, and a panic starts only in calls.
    fn unwind_table(&self) -> Vec<u8> {
        let entry = |mut body: Vec<u8>| {
            // Zero is the instruction `nop`.
            body.resize((body.len() + 4).next_multiple_of(8) - 4, 0);
            [&(body.len() as u32).to_le_bytes()[..], &body].concat()
        };
        let mut common = vec![0, 0, 0, 0, 1];
        common.extend(b"zPR\0");
        // Code alignment 1, data alignment -8, return address in column 16, and 10 bytes: the
        // function that frees the values of a frame, and the form of its address and all others.
        common.extend([1, 0x78, 16, 10, 0]);
        common.extend((code::free_frame as *const () as u64).to_le_bytes());
        common.push(0);
        // The caller's frame is at rbp + 16; rbp is 16 below it, the return address 8 below it.
        common.extend([0x0c, 6, 16, 0x80 | 6, 2, 0x80 | 16, 1]);
        let common = entry(common);
        let mut region = (common.len() as u32 + 4).to_le_bytes().to_vec();
        region.extend((self.address as u64).to_le_bytes());
        region.extend((self.size as u64).to_le_bytes());
        region.push(0);
        [common, entry(region), vec![0; 4]].concat()
    }
}
