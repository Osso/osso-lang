//! Calls to Rust libraries, through the byte format of `osso_binding`.

use crate::code::{Panic, call_with, run_as_guest};
use crate::effect::Effect;
use crate::native::{Code, native};
use crate::operations::{show, type_info, type_named};
use crate::ordered::Ordered;
use crate::reflect::Shape;
use crate::value::{Data, Shared, TypeId, Value};
use osso_binding::{Buffer, Call, FAILED, Input, Interface, Library, OK, write_sized, write_word};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, OnceLock};

/// A foreign function, as the program declares it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Declaration {
    pub module: String,
    /// The path in the module, such as `Connection::query`.
    pub name: String,
    /// The type of a successful result.
    pub result: Shape,
}

struct Function {
    declaration: Declaration,
    library: &'static Library,
    call: Call,
}

impl Shared for Function {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn name(&self) -> &'static str {
        "function"
    }

    fn type_id(&self) -> TypeId {
        TypeId::FUNCTION
    }
}

type Functions = HashMap<(String, String), (&'static Library, Call)>;
static FUNCTIONS: OnceLock<Functions> = OnceLock::new();

/// Makes the functions of these libraries available. Call it once, before the program starts.
pub fn set_libraries(libraries: &[&'static Library]) {
    let mut functions = Functions::new();
    for library in libraries {
        let interface = interface(library);
        for (index, signature) in interface.functions.iter().enumerate() {
            let name = signature.split('(').next().unwrap_or_default();
            // SAFETY: the library has one call for each function of its interface.
            let call = unsafe { *library.calls.add(index) };
            functions.insert((interface.module.clone(), name.to_string()), (*library, call));
        }
    }
    assert!(FUNCTIONS.set(functions).is_ok(), "the libraries are already set");
}

pub fn interface(library: &'static Library) -> Interface {
    // SAFETY: a library is never freed, and Rust made the text.
    let text = unsafe { library.interface.as_slice() };
    Interface::parse(std::str::from_utf8(text).expect("the interface is text"))
}

/// Loads a shared object that `osso_binding::export!` made. It stays loaded.
pub fn load(path: &Path) -> Result<Vec<&'static Library>, String> {
    let fail = |message: String| format!("{}: {message}", path.display());
    let name = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|error| fail(error.to_string()))?;
    let entry = CString::new(osso_binding::ENTRY).expect("the name has no zero");
    // SAFETY: both names are C strings. The object is a library for this command, so its entry has
    // the type below, and the version is the first field in every version.
    unsafe {
        let object = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        if object.is_null() {
            let error = CStr::from_ptr(libc::dlerror()).to_string_lossy().into_owned();
            return Err(fail(error));
        }
        let symbol = libc::dlsym(object, entry.as_ptr());
        if symbol.is_null() {
            return Err(fail("it exports no libraries; add `osso_binding::export!(library);` after `library! { ... }`".into()));
        }
        let entry: extern "C" fn(usize) -> *const Library =
            std::mem::transmute::<*mut c_void, _>(symbol);
        let mut libraries = Vec::new();
        while let Some(library) = entry(libraries.len()).as_ref() {
            if library.version != osso_binding::VERSION {
                return Err(fail("it was built for another version of osso".into()));
            }
            libraries.push(library);
        }
        Ok(libraries)
    }
}

/// A Rust value that the program holds.
struct Handle {
    ty: TypeId,
    address: u64,
    library: &'static Library,
}

impl Shared for Handle {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn name(&self) -> &'static str {
        "handle"
    }

    fn type_id(&self) -> TypeId {
        self.ty
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        (self.library.drop_handle)(self.address);
    }
}

pub fn function_value(declaration: &Declaration) -> Value {
    let key = (declaration.module.clone(), declaration.name.clone());
    let functions = FUNCTIONS.get().expect("the loader sets the libraries");
    let (library, call) = functions[&key];
    let declaration = declaration.clone();
    Value::object(Data::Shared(Arc::new(Function { declaration, library, call })))
}

/// The first argument is the function.
pub fn call() -> Code {
    native!(|a| {
        let mut args = a.all().into_iter();
        let function = args.next().expect("the function is the first argument");
        let args: Vec<Value> = args.collect();
        let function: &Function = match function.data() {
            Some(Data::Shared(shared)) => shared.as_any().downcast_ref(),
            _ => None,
        }
        .expect("the compiler passes a foreign function here");
        function.call(&args).unwrap_or_else(|message| function.error(message))
    })
    .code
}

impl Function {
    fn call(&self, args: &[Value]) -> Result<Value, String> {
        self.effect().require();
        let mut input = Vec::new();
        args.iter().try_for_each(|arg| write(arg, &mut input))?;
        // SAFETY: the compiler compared the declaration with the signature of this function.
        let buffer = Owned {
            buffer: unsafe { (self.call)(input.as_ptr(), input.len()) },
            library: self.library,
        };
        let (kind, bytes) = buffer.bytes().split_first().expect("the first byte is the kind");
        let mut output = Input(bytes);
        if *kind == OK {
            return Ok(read(&self.declaration.result, &mut output, Some(self.library)));
        }
        Err(text(&mut output))
    }

    fn effect(&self) -> Effect {
        match &*self.declaration.module {
            "std::http" => Effect::Network,
            "std::sqlite" => Effect::Files,
            _ => Effect::Libraries,
        }
    }

    fn error(&self, message: String) -> Value {
        let fields = [self.declaration.module.clone(), self.declaration.name.clone(), message];
        let ty = type_named("std::prelude", "ForeignError");
        Value::err(Value::record(ty, 0, fields.map(Value::str).into()))
    }
}

/// `library` owns the handles in the value. Without one, the compiler allows no handle.
fn read(shape: &Shape, input: &mut Input, library: Option<&'static Library>) -> Value {
    match shape {
        Shape::Bool => Value::bool(input.take(1)[0] == 1),
        Shape::Int => Value::int(input.word().cast_signed()),
        Shape::Float => Value::float(f64::from_bits(input.word())),
        Shape::Str => Value::str(text(input)),
        Shape::Bytes => Value::object(Data::Bytes(input.sized().into())),
        Shape::Option(item) => {
            let is_some = input.take(1)[0] == 1;
            Value::option(is_some.then(|| read(item, input, library)))
        }
        Shape::List(item) => {
            Value::list((0..input.word()).map(|_| read(item, input, library)).collect())
        }
        Shape::Map(entry) => {
            let entries = (0..input.word())
                .map(|_| (read(&entry.0, input, library), read(&entry.1, input, library)));
            Value::map(entries.collect::<Ordered<_>>())
        }
        Shape::Tuple(items) => {
            let items = items.iter().map(|item| read(item, input, library)).collect();
            Value::record(TypeId::TUPLE, 0, items)
        }
        Shape::Declared(ty, _) => {
            let info = type_info(*ty);
            let variant = if info.is_enum { input.word() as u32 } else { 0 };
            let shapes = &info.variants[variant as usize].shapes;
            if !info.is_enum && shapes.is_empty() {
                let library = library.expect("only a library gives a handle");
                let handle = Handle { ty: *ty, address: input.word(), library };
                return Value::object(Data::Shared(Arc::new(handle)));
            }
            let fields = shapes.iter().map(|shape| read(shape, input, library)).collect();
            Value::record(*ty, variant, fields)
        }
        Shape::Num | Shape::Set(_) | Shape::Param(_) | Shape::Opaque => {
            unreachable!("no Rust type has this form")
        }
    }
}

/// Calls a function of the program for a host, with the byte format of a call to a library. The
/// result starts with `OK` or `FAILED`.
pub fn answer(code: usize, params: &[Shape], input: &[u8]) -> Vec<u8> {
    let mut input = Input(input);
    let mut out = Vec::with_capacity(64);
    out.push(OK);
    let work = AssertUnwindSafe(|| {
        run_as_guest(|| {
            let args = params.iter().map(|shape| read(shape, &mut input, None)).collect();
            let result = call_with(code, args);
            if result.is_err() {
                return Err(show(&result.fields()[0]));
            }
            write(&result, &mut out)
        })
    });
    let message = match catch_unwind(work) {
        Ok(Ok(())) => return out,
        Ok(Err(message)) => message,
        Err(payload) => match payload.downcast::<Panic>() {
            Ok(panic) => format!("panic: {}\n{}", panic.message, panic.trace),
            Err(_) => "the runtime panicked".into(),
        },
    };
    let mut failed = vec![FAILED];
    write_sized(&mut failed, message.as_bytes());
    failed
}

/// A buffer that goes back to its library.
struct Owned {
    buffer: Buffer,
    library: &'static Library,
}

impl Owned {
    fn bytes(&self) -> &[u8] {
        // SAFETY: the buffer is freed only in `drop`.
        unsafe { self.buffer.as_slice() }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        let empty = Buffer::new(Vec::new());
        (self.library.free)(std::mem::replace(&mut self.buffer, empty));
    }
}

fn text(input: &mut Input) -> String {
    String::from_utf8(input.sized().to_vec()).expect("Rust text is UTF-8")
}

/// Fails for a value that Rust cannot hold.
fn write(value: &Value, out: &mut Vec<u8>) -> Result<(), String> {
    if let Some(number) = value.as_small() {
        write_word(out, number.cast_unsigned());
        return Ok(());
    }
    if let Some(float) = value.as_float() {
        write_word(out, float.to_bits());
        return Ok(());
    }
    let (ty, variant) = match value.data() {
        None => value.as_tag().expect("a word is a number or a tag"),
        Some(Data::Big(_) | Data::Wide(_)) => {
            let number = value.as_wide().and_then(|wide| i64::try_from(wide).ok());
            let number = number.ok_or_else(|| {
                format!("the int {} does not fit in 64 bits", crate::number::show(value))
            })?;
            write_word(out, number.cast_unsigned());
            return Ok(());
        }
        Some(Data::Str(text)) => {
            write_sized(out, text.as_bytes());
            return Ok(());
        }
        Some(Data::Bytes(bytes)) => {
            write_sized(out, bytes);
            return Ok(());
        }
        Some(Data::List(items)) => {
            write_word(out, items.len() as u64);
            return items.iter().try_for_each(|item| write(item, out));
        }
        Some(Data::Map(entries)) => {
            write_word(out, entries.len() as u64);
            return entries.iter().try_for_each(|(key, value)| {
                write(key, out)?;
                write(value, out)
            });
        }
        Some(Data::Shared(shared)) => {
            let handle: &Handle =
                shared.as_any().downcast_ref().expect("the type checker allows only a handle");
            write_word(out, handle.address);
            return Ok(());
        }
        Some(Data::Record { ty, variant, .. }) => (*ty, *variant),
        Some(
            Data::Float(_)
            | Data::Ratio(_)
            | Data::Set(_)
            | Data::Closure { .. }
            | Data::Iterator(_),
        ) => {
            unreachable!("no Rust type has this form")
        }
    };
    match ty {
        TypeId::BOOL | TypeId::OPTION => out.push(variant as u8),
        TypeId::TUPLE => {}
        _ => {
            let info = type_info(ty);
            if info.is_enum {
                write_word(out, variant.into());
            } else if value.fields().is_empty() {
                return Err(format!("this `{}` does not come from the library", info.name));
            }
        }
    }
    value.fields().iter().try_for_each(|field| write(field, out))
}
