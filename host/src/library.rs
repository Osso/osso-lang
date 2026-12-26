use osso_binding::{
    Buffer, Data, Input, Interface, LIBRARY_CALL, LIBRARY_FREE, LIBRARY_INTERFACE, LIBRARY_VERSION,
    OK, VERSION,
};
use std::ffi::{CStr, CString, c_void};
use std::fs::File;
use std::io::{self, Write};
use std::marker::PhantomData;
use std::os::fd::{FromRawFd, IntoRawFd};
use std::path::Path;

type Call = unsafe extern "C" fn(usize, *const u8, usize) -> Buffer;
type Free = unsafe extern "C" fn(Buffer);

/// A loaded library. It stays in memory until the process ends, so its functions are always valid.
pub struct Library {
    interface: Interface,
    call: Call,
    free: Free,
}

impl Library {
    /// Loads the file as it is now. Later changes of the file have no effect.
    pub fn open(path: &Path) -> Result<Self, String> {
        let fail = |error: String| format!("{}: {error}", path.display());
        let bytes = std::fs::read(path).map_err(|error| fail(error.to_string()))?;
        Self::load(&bytes).map_err(fail)
    }

    fn load(bytes: &[u8]) -> Result<Self, String> {
        // SAFETY: a library of this version has these four functions with these types.
        unsafe {
            let object = open_object(&memory_file(bytes).map_err(|error| error.to_string())?)?;
            let version = find(object, LIBRARY_VERSION)?;
            let version = std::mem::transmute::<*mut c_void, extern "C" fn() -> u32>(version)();
            if version != VERSION {
                return Err("it is from another version of osso; build it again".into());
            }
            let interface = find(object, LIBRARY_INTERFACE)?;
            let call = find(object, LIBRARY_CALL)?;
            let free = find(object, LIBRARY_FREE)?;
            let interface =
                std::mem::transmute::<*mut c_void, extern "C" fn() -> Buffer>(interface);
            let call = std::mem::transmute::<*mut c_void, Call>(call);
            let free = std::mem::transmute::<*mut c_void, Free>(free);
            let text: String = Answer { buffer: interface(), free }.read()?;
            Ok(Self { interface: Interface::parse(&text), call, free })
        }
    }

    /// Finds a function and compares its types with the Rust types.
    pub fn function<Args: Arguments, Value: Data>(
        &self,
        name: &str,
    ) -> Result<Function<Args, Value>, String> {
        let wanted = format!("{name}{} -> {}", Args::describe(), Value::describe());
        let functions = &self.interface.functions;
        let index = functions.iter().position(|text| text.split('(').next() == Some(name));
        let index = index.ok_or_else(|| {
            format!("the module `{}` has no `pub fn {name}`", self.interface.module)
        })?;
        if functions[index] != wanted {
            return Err(format!("the program has `{}`, but Rust has `{wanted}`", functions[index]));
        }
        let mut types = Vec::new();
        Args::declare(&mut types);
        Value::declare(&mut types);
        for ty in &types {
            if !self.interface.types.contains(ty) {
                return Err(self.other_type(ty));
            }
        }
        Ok(Function { index, call: self.call, free: self.free, types: PhantomData })
    }

    fn other_type(&self, ty: &str) -> String {
        let start = ty.split('{').next().unwrap_or_default();
        match self.interface.types.iter().find(|other| other.starts_with(start)) {
            Some(other) => format!("the program has `{other}`, but Rust has `{ty}`"),
            None => format!("the program does not have `{ty}`"),
        }
    }
}

/// A function of a library. Any thread can call it.
pub struct Function<Args, Value> {
    index: usize,
    call: Call,
    free: Free,
    types: PhantomData<fn(Args) -> Value>,
}

impl<Args: Arguments, Value: Data> Function<Args, Value> {
    /// The error is the text of an `Err` of the function, or its panic with the calls that led to it.
    pub fn call(&self, args: Args) -> Result<Value, String> {
        // Most arguments fit, so the buffer does not grow.
        let mut input = Vec::with_capacity(256);
        args.write(&mut input);
        // SAFETY: `Library::function` compared the types, so the bytes are its arguments.
        let buffer = unsafe { (self.call)(self.index, input.as_ptr(), input.len()) };
        Answer { buffer, free: self.free }.read()
    }
}

/// The arguments of a function: a tuple, also for one argument.
pub trait Arguments {
    fn describe() -> String;
    fn declare(out: &mut Vec<String>);
    fn write(self, out: &mut Vec<u8>);
}

macro_rules! arguments {
    ($($ty:ident $name:ident),*) => {
        impl<$($ty: Data),*> Arguments for ($($ty,)*) {
            fn describe() -> String {
                let types: &[String] = &[$($ty::describe()),*];
                format!("({})", types.join(", "))
            }
            fn declare(_out: &mut Vec<String>) {
                $($ty::declare(_out);)*
            }
            fn write(self, _out: &mut Vec<u8>) {
                let ($($name,)*) = self;
                $($name.write(_out);)*
            }
        }
    };
}

arguments!();
arguments!(A a);
arguments!(A a, B b);
arguments!(A a, B b, C c);
arguments!(A a, B b, C c, D d);
arguments!(A a, B b, C c, D d, E e);
arguments!(A a, B b, C c, D d, E e, F f);

/// A buffer that goes back to its library.
struct Answer {
    buffer: Buffer,
    free: Free,
}

impl Answer {
    fn read<T: Data>(self) -> Result<T, String> {
        // SAFETY: the buffer is freed only in `drop`.
        let bytes = unsafe { self.buffer.as_slice() };
        let (kind, bytes) = bytes.split_first().expect("the first byte is the kind");
        let mut input = Input(bytes);
        if *kind == OK { Ok(T::read(&mut input)) } else { Err(String::read(&mut input)) }
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        let empty = Buffer::new(Vec::new());
        // SAFETY: the buffer comes from this library and goes back once.
        unsafe { (self.free)(std::mem::replace(&mut self.buffer, empty)) };
    }
}

/// Puts the library in a file in memory and gives its path. `dlopen` gives an object that it already
/// has for a known path, so each library needs its own, and the file stays open.
fn memory_file(bytes: &[u8]) -> io::Result<CString> {
    // SAFETY: the name is a C string, and the new descriptor belongs to the file alone.
    let mut file = unsafe {
        let descriptor = libc::memfd_create(c"osso-library".as_ptr(), libc::MFD_CLOEXEC);
        if descriptor < 0 {
            return Err(io::Error::last_os_error());
        }
        File::from_raw_fd(descriptor)
    };
    file.write_all(bytes)?;
    let path = format!("/proc/self/fd/{}", file.into_raw_fd());
    Ok(CString::new(path).expect("the path has no zero"))
}

/// # Safety
/// The start code of the object must be safe to run.
unsafe fn open_object(path: &CStr) -> Result<*mut c_void, String> {
    // SAFETY: the path is a C string, and `dlerror` gives one after an error.
    unsafe {
        let object = libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        if object.is_null() {
            return Err(CStr::from_ptr(libc::dlerror()).to_string_lossy().into_owned());
        }
        Ok(object)
    }
}

/// # Safety
/// `object` comes from `open_object`.
unsafe fn find(object: *mut c_void, name: &str) -> Result<*mut c_void, String> {
    let symbol = CString::new(name).expect("the name has no zero");
    // SAFETY: the object is never closed.
    let address = unsafe { libc::dlsym(object, symbol.as_ptr()) };
    if address.is_null() {
        return Err(format!("it has no `{name}`; make it with `osso build --library`"));
    }
    Ok(address)
}
