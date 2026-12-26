//! Connects Rust functions to programs in the osso language.
//!
//! ```
//! use osso_binding::{Handle, data, library};
//! use std::sync::Mutex;
//!
//! struct Counter(Mutex<i64>);
//!
//! data! {
//!     pub struct Total { count: i64, label: String }
//! }
//!
//! fn new() -> Result<Handle<Counter>, String> {
//!     Ok(Handle::new(Counter(Mutex::new(0))))
//! }
//!
//! fn add(counter: Handle<Counter>, amount: i64) -> Result<Total, String> {
//!     let mut count = counter.0.lock().map_err(|error| error.to_string())?;
//!     *count += amount;
//!     Ok(Total { count: *count, label: "total".into() })
//! }
//!
//! impl osso_binding::Named for Counter {
//!     const NAME: &'static str = "Counter";
//! }
//!
//! library! {
//!     module "app::counter";
//!     data Total;
//!     "Counter::new" => new,
//!     "Counter::add" => add,
//! }
//! # fn main() {}
//! ```

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt::Display;
use std::ops::Deref;
use std::sync::Arc;

/// Changes with every change of the types or the byte format below.
pub const VERSION: u32 = 1;

/// The function that a shared object exports, without the `extern "C"` name of the platform.
pub const ENTRY: &str = "osso_library";

/// The functions that a library from `osso build --library` exports.
///
/// `extern "C" fn() -> u32`: the `VERSION` of its format.
pub const LIBRARY_VERSION: &str = "osso_version";
/// `extern "C" fn() -> Buffer`: makes the library ready. The result has `OK` and the text of its
/// interface, or `FAILED` and a message.
pub const LIBRARY_INTERFACE: &str = "osso_interface";
/// `extern "C" fn(usize, *const u8, usize) -> Buffer`: calls the function with this position in the
/// interface. The rest is as for `Call`.
pub const LIBRARY_CALL: &str = "osso_call";
/// `extern "C" fn(Buffer)`
pub const LIBRARY_FREE: &str = "osso_free";

/// Bytes that belong to the library. The receiver gives them back with `Library::free`.
#[repr(C)]
pub struct Buffer {
    pub start: *mut u8,
    pub length: usize,
    pub capacity: usize,
}

impl Buffer {
    pub fn new(bytes: Vec<u8>) -> Self {
        let mut bytes = std::mem::ManuallyDrop::new(bytes);
        Self { start: bytes.as_mut_ptr(), length: bytes.len(), capacity: bytes.capacity() }
    }

    /// # Safety
    /// The buffer comes from `new` in the same library, and nothing uses it later.
    pub unsafe fn into_vec(self) -> Vec<u8> {
        unsafe { Vec::from_raw_parts(self.start, self.length, self.capacity) }
    }

    /// # Safety
    /// The buffer comes from `new` and is not freed yet.
    pub unsafe fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.start, self.length) }
    }
}

/// Takes the address and size of the encoded arguments. The result starts with `OK` or `FAILED` and has the value or the
/// message.
pub type Call = unsafe extern "C" fn(*const u8, usize) -> Buffer;

pub const OK: u8 = 0;
pub const FAILED: u8 = 1;

#[repr(C)]
pub struct Library {
    /// The first field in every version.
    pub version: u32,
    /// The text for `Interface::parse`.
    pub interface: Buffer,
    /// In the order of the functions in the interface.
    pub calls: *const Call,
    pub free: extern "C" fn(Buffer),
    pub drop_handle: extern "C" fn(u64),
}

// SAFETY: a library is never changed after `library!` made it.
unsafe impl Sync for Library {}
unsafe impl Send for Library {}

/// What a module of a library offers, as declarations in the osso language.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Interface {
    pub module: String,
    /// Such as `struct Total { count: int, label: str }`.
    pub types: Vec<String>,
    /// Such as `Counter::add(Counter, int) -> Total`.
    pub functions: Vec<String>,
}

impl Interface {
    /// The text for `parse`.
    pub fn show(&self) -> String {
        [&[self.module.clone()][..], &self.types, &[String::new()], &self.functions]
            .concat()
            .join("\n")
    }

    pub fn parse(text: &str) -> Self {
        let mut lines = text.split('\n').map(str::to_string);
        let module = lines.next().unwrap_or_default();
        let types = lines.by_ref().take_while(|line| !line.is_empty()).collect();
        Self { module, types, functions: lines.collect() }
    }
}

/// A type that can go between the languages. Values are copied.
pub trait Data: Sized {
    /// The type in the osso language.
    fn describe() -> String;
    /// Adds the declarations of the structs and enums in this type.
    fn declare(_: &mut Vec<String>) {}
    fn write(self, out: &mut Vec<u8>);
    fn read(input: &mut Input) -> Self;
}

/// The encoded arguments of a call. The compiler checked their types, so reading cannot fail
/// except for a bug.
pub struct Input<'a>(pub &'a [u8]);

impl Input<'_> {
    pub fn take(&mut self, count: usize) -> &[u8] {
        let (taken, rest) = self.0.split_at(count);
        self.0 = rest;
        taken
    }

    pub fn word(&mut self) -> u64 {
        u64::from_le_bytes(self.take(8).try_into().expect("8 bytes were taken"))
    }

    pub fn sized(&mut self) -> &[u8] {
        let length = self.word() as usize;
        self.take(length)
    }
}

pub fn write_word(out: &mut Vec<u8>, word: u64) {
    out.extend(word.to_le_bytes());
}

pub fn write_sized(out: &mut Vec<u8>, bytes: &[u8]) {
    write_word(out, bytes.len() as u64);
    out.extend(bytes);
}

impl Data for i64 {
    fn describe() -> String {
        "int".into()
    }
    fn write(self, out: &mut Vec<u8>) {
        write_word(out, self.cast_unsigned());
    }
    fn read(input: &mut Input) -> Self {
        input.word().cast_signed()
    }
}

impl Data for f64 {
    fn describe() -> String {
        "float".into()
    }
    fn write(self, out: &mut Vec<u8>) {
        write_word(out, self.to_bits());
    }
    fn read(input: &mut Input) -> Self {
        f64::from_bits(input.word())
    }
}

impl Data for bool {
    fn describe() -> String {
        "bool".into()
    }
    fn write(self, out: &mut Vec<u8>) {
        out.push(self.into());
    }
    fn read(input: &mut Input) -> Self {
        input.take(1)[0] == 1
    }
}

impl Data for String {
    fn describe() -> String {
        "str".into()
    }
    fn write(self, out: &mut Vec<u8>) {
        write_sized(out, self.as_bytes());
    }
    fn read(input: &mut Input) -> Self {
        String::from_utf8(input.sized().to_vec()).expect("a str is UTF-8")
    }
}

/// The type `bytes`. A `Vec<T>` is a list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

impl Data for Bytes {
    fn describe() -> String {
        "bytes".into()
    }
    fn write(self, out: &mut Vec<u8>) {
        write_sized(out, &self.0);
    }
    fn read(input: &mut Input) -> Self {
        Bytes(input.sized().to_vec())
    }
}

impl<T: Data> Data for Option<T> {
    fn describe() -> String {
        format!("Option<{}>", T::describe())
    }
    fn declare(out: &mut Vec<String>) {
        T::declare(out);
    }
    fn write(self, out: &mut Vec<u8>) {
        out.push(self.is_some().into());
        if let Some(value) = self {
            value.write(out);
        }
    }
    fn read(input: &mut Input) -> Self {
        bool::read(input).then(|| T::read(input))
    }
}

impl<T: Data> Data for Vec<T> {
    fn describe() -> String {
        format!("List<{}>", T::describe())
    }
    fn declare(out: &mut Vec<String>) {
        T::declare(out);
    }
    fn write(self, out: &mut Vec<u8>) {
        write_word(out, self.len() as u64);
        self.into_iter().for_each(|item| item.write(out));
    }
    fn read(input: &mut Input) -> Self {
        (0..input.word()).map(|_| T::read(input)).collect()
    }
}

impl<K: Data + Ord, V: Data> Data for BTreeMap<K, V> {
    fn describe() -> String {
        format!("Map<{}, {}>", K::describe(), V::describe())
    }
    fn declare(out: &mut Vec<String>) {
        K::declare(out);
        V::declare(out);
    }
    fn write(self, out: &mut Vec<u8>) {
        write_word(out, self.len() as u64);
        for (key, value) in self {
            key.write(out);
            value.write(out);
        }
    }
    fn read(input: &mut Input) -> Self {
        (0..input.word()).map(|_| (K::read(input), V::read(input))).collect()
    }
}

/// A Rust type whose values a program can hold but not read. In the osso language it is a struct
/// without fields.
pub trait Named: Send + Sync + 'static {
    const NAME: &'static str;
}

/// A shared reference to a Rust value. The value is dropped with the last reference in either
/// language. Several tasks can use it at the same time, so a value that changes needs a `Mutex`.
pub struct Handle<T> {
    shared: Arc<T>,
}

type AnyHandle = Arc<dyn Any + Send + Sync>;

impl<T: Named> Handle<T> {
    pub fn new(value: T) -> Self {
        Self { shared: Arc::new(value) }
    }
}

impl<T> Deref for Handle<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.shared
    }
}

impl<T: Named> Data for Handle<T> {
    fn describe() -> String {
        T::NAME.into()
    }
    fn write(self, out: &mut Vec<u8>) {
        let shared: AnyHandle = self.shared;
        write_word(out, Box::into_raw(Box::new(shared)).addr() as u64);
    }
    fn read(input: &mut Input) -> Self {
        let address = input.word() as *const AnyHandle;
        // SAFETY: the word comes from `write` in this library, and the program holds the handle
        // during the call.
        let shared = unsafe { &*address }.clone();
        Self { shared: shared.downcast().expect("the compiler checked the type of the handle") }
    }
}

impl Data for () {
    fn describe() -> String {
        "()".into()
    }
    fn write(self, _: &mut Vec<u8>) {}
    fn read(_: &mut Input) -> Self {}
}

macro_rules! tuples {
    ($($ty:ident $name:ident),+) => {
        impl<$($ty: Data),+> Data for ($($ty,)+) {
            fn describe() -> String {
                format!("({})", [$($ty::describe()),+].join(", "))
            }
            fn declare(out: &mut Vec<String>) {
                $($ty::declare(out);)+
            }
            fn write(self, out: &mut Vec<u8>) {
                let ($($name,)+) = self;
                $($name.write(out);)+
            }
            fn read(input: &mut Input) -> Self {
                ($($ty::read(input),)+)
            }
        }

        impl<Function, Value, Error, $($ty),+> Callable<($($ty,)+)> for Function
        where
            Function: Fn($($ty),+) -> Result<Value, Error>,
            Value: Data,
            Error: Display,
            $($ty: Data),+
        {
            fn signature(&self) -> String {
                format!("({}) -> {}", [$($ty::describe()),+].join(", "), Value::describe())
            }
            fn call(&self, input: &mut Input, out: &mut Vec<u8>) -> Result<(), String> {
                $(let $name = $ty::read(input);)+
                finish(self($($name),+), out)
            }
        }
    };
}

fn finish<T: Data>(result: Result<T, impl Display>, out: &mut Vec<u8>) -> Result<(), String> {
    // The long form of `anyhow` errors has all causes.
    result.map_err(|error| format!("{error:#}"))?.write(out);
    Ok(())
}

/// A Rust function that returns a `Result` and whose types are all `Data`.
#[diagnostic::on_unimplemented(
    message = "`library!` cannot offer this function",
    label = "it must return `Result<value, error>`, and all its types must be `Data`",
    note = "for example `fn double(value: i64) -> Result<i64, String>`; integers are `i64`"
)]
pub trait Callable<Args> {
    fn signature(&self) -> String;
    fn call(&self, input: &mut Input, out: &mut Vec<u8>) -> Result<(), String>;
}

impl<Function, Value, Error> Callable<()> for Function
where
    Function: Fn() -> Result<Value, Error>,
    Value: Data,
    Error: Display,
{
    fn signature(&self) -> String {
        format!("() -> {}", Value::describe())
    }
    fn call(&self, _: &mut Input, out: &mut Vec<u8>) -> Result<(), String> {
        finish(self(), out)
    }
}

tuples!(A a);
tuples!(A a, B b);
tuples!(A a, B b, C c);
tuples!(A a, B b, C c, D d);
tuples!(A a, B b, C c, D d, E e);
tuples!(A a, B b, C c, D d, E e, F f);
tuples!(A a, B b, C c, D d, E e, F f, G g);
tuples!(A a, B b, C c, D d, E e, F f, G g, H h);

/// The form of a struct or enum that both languages declare.
pub trait Declared: Data {
    fn declaration() -> String;
}

/// Adds the declaration of `T`, and says whether it is new. A part of `data!`.
#[doc(hidden)]
pub fn declare_once<T: Declared>(out: &mut Vec<String>) -> bool {
    let declaration = T::declaration();
    let is_new = !out.contains(&declaration);
    if is_new {
        out.push(declaration);
    }
    is_new
}

/// Declares structs with named fields, and enums. The osso module declares the same types.
#[macro_export]
macro_rules! data {
    () => {};
    ($(#[$meta:meta])* $public:vis struct $name:ident { $($field:ident: $ty:ty),+ $(,)? } $($rest:tt)*) => {
        $(#[$meta])*
        $public struct $name { $(pub $field: $ty),+ }

        impl $crate::Data for $name {
            fn describe() -> String {
                stringify!($name).into()
            }
            fn declare(out: &mut Vec<String>) {
                if $crate::declare_once::<Self>(out) {
                    $(<$ty as $crate::Data>::declare(out);)+
                }
            }
            fn write(self, out: &mut Vec<u8>) {
                $($crate::Data::write(self.$field, out);)+
            }
            fn read(input: &mut $crate::Input) -> Self {
                Self { $($field: $crate::Data::read(input)),+ }
            }
        }

        impl $crate::Declared for $name {
            fn declaration() -> String {
                let fields = [$(format!(
                    "{}: {}", stringify!($field), <$ty as $crate::Data>::describe()
                )),+];
                format!("struct {} {{ {} }}", stringify!($name), fields.join(", "))
            }
        }

        $crate::data! { $($rest)* }
    };
    ($(#[$meta:meta])* $public:vis enum $name:ident { $($variant:ident $(($($ty:ty),+))? $({ $($field:ident: $part:ty),+ $(,)? })?),+ $(,)? } $($rest:tt)*) => {
        $(#[$meta])*
        $public enum $name { $($variant $(($($ty),+))? $({ $($field: $part),+ })?),+ }

        const _: () = {
            /// The position of each variant.
            enum Position { $($variant),+ }

            impl $crate::Data for $name {
                fn describe() -> String {
                    stringify!($name).into()
                }
                fn declare(out: &mut Vec<String>) {
                    if $crate::declare_once::<Self>(out) {
                        $($($(<$ty as $crate::Data>::declare(out);)+)?)+
                        $($($(<$part as $crate::Data>::declare(out);)+)?)+
                    }
                }
                fn write(self, out: &mut Vec<u8>) {
                    $($crate::write_variant!(self, out, $name, Position, $variant $(($($ty),+))? $({ $($field),+ })?);)+
                }
                fn read(input: &mut $crate::Input) -> Self {
                    let variant = input.word();
                    $(if variant == Position::$variant as u64 {
                        return $name::$variant
                            $(($(<$ty as $crate::Data>::read(input)),+))?
                            $({ $($field: <$part as $crate::Data>::read(input)),+ })?;
                    })+
                    unreachable!("the compiler checked the variants")
                }
            }
        };

        impl $crate::Declared for $name {
            fn declaration() -> String {
                let variants = [$({
                    let types: &[String] = &[$($(<$ty as $crate::Data>::describe()),+)?];
                    let fields: &[String] = &[$($(format!(
                        "{}: {}", stringify!($field), <$part as $crate::Data>::describe()
                    )),+)?];
                    match types {
                        [] if !fields.is_empty() => {
                            format!("{} {{ {} }}", stringify!($variant), fields.join(", "))
                        }
                        [] => stringify!($variant).to_string(),
                        _ => format!("{}({})", stringify!($variant), types.join(", ")),
                    }
                }),+];
                format!("enum {} {{ {} }}", stringify!($name), variants.join(", "))
            }
        }

        $crate::data! { $($rest)* }
    };
}

/// Writes one variant when the value has it. A part of `data!`.
#[doc(hidden)]
#[macro_export]
macro_rules! write_variant {
    ($value:expr, $out:expr, $name:ident, $position:ident, $variant:ident) => {
        if let $name::$variant = $value {
            return $crate::write_word($out, $position::$variant as u64);
        }
    };
    ($value:expr, $out:expr, $name:ident, $position:ident, $variant:ident ($a:ty)) => {
        if let $name::$variant(a) = $value {
            $crate::write_word($out, $position::$variant as u64);
            return $crate::Data::write(a, $out);
        }
    };
    ($value:expr, $out:expr, $name:ident, $position:ident, $variant:ident ($a:ty, $b:ty)) => {
        if let $name::$variant(a, b) = $value {
            $crate::write_word($out, $position::$variant as u64);
            $crate::Data::write(a, $out);
            return $crate::Data::write(b, $out);
        }
    };
    ($value:expr, $out:expr, $name:ident, $position:ident, $variant:ident { $($field:ident),+ }) => {
        if let $name::$variant { $($field),+ } = $value {
            $crate::write_word($out, $position::$variant as u64);
            return { $($crate::Data::write($field, $out);)+ };
        }
    };
}

/// Runs a function and catches its panic. A part of `library!`.
///
/// # Safety
/// `start` has `length` bytes, which are the arguments of this function.
#[doc(hidden)]
pub unsafe fn run<Args>(function: impl Callable<Args>, start: *const u8, length: usize) -> Buffer {
    // SAFETY: the bytes live during the call.
    let mut input = Input(unsafe { std::slice::from_raw_parts(start, length) });
    let mut out = vec![OK];
    // After a panic only the message is used.
    let work = std::panic::AssertUnwindSafe(|| function.call(&mut input, &mut out));
    let message = match std::panic::catch_unwind(work) {
        Ok(Ok(())) => return Buffer::new(out),
        Ok(Err(message)) => message,
        Err(payload) => {
            let text = payload.downcast_ref::<&str>().map(|text| text.to_string());
            let text = text.or_else(|| payload.downcast_ref::<String>().cloned());
            format!("the Rust code panicked: {}", text.unwrap_or_default())
        }
    };
    let mut failed = vec![FAILED];
    message.write(&mut failed);
    Buffer::new(failed)
}

#[doc(hidden)]
pub fn make_library(interface: Interface, calls: &'static [Call]) -> Library {
    extern "C" fn free(buffer: Buffer) {
        // SAFETY: the receiver gives back a buffer of this library once.
        drop(unsafe { buffer.into_vec() });
    }
    extern "C" fn drop_handle(address: u64) {
        // SAFETY: the word comes from `Handle::write`, and the program drops it once.
        drop(unsafe { Box::from_raw(address as *mut AnyHandle) });
    }
    Library {
        version: VERSION,
        interface: Buffer::new(interface.show().into_bytes()),
        calls: calls.as_ptr(),
        free,
        drop_handle,
    }
}

/// Makes `pub fn library() -> &'static Library` for one module of the osso language.
#[macro_export]
macro_rules! library {
    (module $module:literal; $(data $data:ident;)* $($name:literal => $function:path),+ $(,)?) => {
        pub fn library() -> &'static $crate::Library {
            static LIBRARY: std::sync::OnceLock<$crate::Library> = std::sync::OnceLock::new();
            static CALLS: &[$crate::Call] = &[$({
                unsafe extern "C" fn call(start: *const u8, length: usize) -> $crate::Buffer {
                    // SAFETY: the interface gives this position and this signature.
                    unsafe { $crate::run($function, start, length) }
                }
                call
            }),+];
            LIBRARY.get_or_init(|| {
                let interface = $crate::Interface {
                    module: $module.into(),
                    types: vec![$(<$data as $crate::Declared>::declaration()),*],
                    functions: vec![
                        $(format!("{}{}", $name, $crate::Callable::signature(&$function))),+
                    ],
                };
                $crate::make_library(interface, CALLS)
            })
        }
    };
}

/// Exports the libraries of a shared object: `export!(image::library, archive::library);`.
#[macro_export]
macro_rules! export {
    ($($library:path),+ $(,)?) => {
        /// Gives the library at a position, or null after the last one.
        #[unsafe(no_mangle)]
        pub extern "C" fn osso_library(index: usize) -> *const $crate::Library {
            let libraries: &[fn() -> &'static $crate::Library] = &[$($library),+];
            libraries.get(index).map_or(std::ptr::null(), |library| std::ptr::from_ref(library()))
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    data! {
        #[derive(Debug, PartialEq)]
        pub enum Cell { Null, Int(i64), Pair(String, Bytes) }

        #[derive(Debug, PartialEq)]
        struct Row { cells: Vec<Cell>, note: Option<String> }
    }

    struct Counter(Mutex<i64>);

    impl Named for Counter {
        const NAME: &'static str = "Counter";
    }

    fn new(start: i64) -> Result<Handle<Counter>, String> {
        Ok(Handle::new(Counter(Mutex::new(start))))
    }

    fn add(counter: Handle<Counter>, row: Row) -> Result<(i64, Row), String> {
        let mut count = counter.0.lock().unwrap();
        *count += row.cells.len() as i64;
        if row.note.is_none() { Err("no note".into()) } else { Ok((*count, row)) }
    }

    fn broken() -> Result<(), String> {
        panic!("it broke")
    }

    library! {
        module "app::counter";
        data Cell;
        data Row;
        "Counter::new" => new,
        "Counter::add" => add,
        "broken" => broken,
    }

    fn call(index: usize, input: &[u8]) -> Vec<u8> {
        // SAFETY: the index is one of the three functions above, and the input fits it.
        let buffer = unsafe {
            let function = *library().calls.add(index);
            function(input.as_ptr(), input.len())
        };
        // SAFETY: the buffer is new.
        let bytes = unsafe { buffer.as_slice() }.to_vec();
        (library().free)(buffer);
        bytes
    }

    #[test]
    fn the_interface_has_the_declarations_of_both_languages() {
        // SAFETY: the library is never freed.
        let text = std::str::from_utf8(unsafe { library().interface.as_slice() }).unwrap();
        let interface = Interface::parse(text);
        assert_eq!(interface.module, "app::counter");
        assert_eq!(
            interface.types,
            [
                "enum Cell { Null, Int(int), Pair(str, bytes) }",
                "struct Row { cells: List<Cell>, note: Option<str> }"
            ]
        );
        assert_eq!(
            interface.functions,
            [
                "Counter::new(int) -> Counter",
                "Counter::add(Counter, Row) -> (int, Row)",
                "broken() -> ()"
            ]
        );
    }

    #[test]
    fn calls_copy_the_data_and_share_the_handle() {
        let mut input = Vec::new();
        5i64.write(&mut input);
        let made = call(0, &input);
        assert_eq!(made[0], OK);
        let row = |note: Option<&str>| Row {
            cells: vec![Cell::Null, Cell::Int(-3), Cell::Pair("a".into(), Bytes(vec![0, 255]))],
            note: note.map(str::to_string),
        };
        let with = |row: Row| {
            let mut input = made[1..].to_vec();
            row.write(&mut input);
            call(1, &input)
        };
        let result = with(row(Some("n")));
        assert_eq!(result[0], OK);
        assert_eq!(<(i64, Row)>::read(&mut Input(&result[1..])), (8, row(Some("n"))));
        let result = with(row(None));
        assert_eq!((result[0], String::read(&mut Input(&result[1..]))), (FAILED, "no note".into()));
        (library().drop_handle)(u64::from_le_bytes(made[1..].try_into().unwrap()));
    }

    #[test]
    fn a_panic_becomes_a_failure() {
        let result = call(2, &[]);
        let message = String::read(&mut Input(&result[1..]));
        assert_eq!((result[0], &*message), (FAILED, "the Rust code panicked: it broke"));
    }
}
