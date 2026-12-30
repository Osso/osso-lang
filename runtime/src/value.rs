//! The representation of values and their reference counts.

use crate::code::check_stack;
use crate::ordered::Ordered;
use num_bigint::BigInt;
use num_traits::ToPrimitive;
use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::cell::{Cell, RefCell};
use std::hash::{Hash, Hasher};
use std::mem::ManuallyDrop;
use std::num::NonZeroU64;
use std::ops::{Deref, DerefMut};
use std::ptr::{NonNull, null_mut};
use std::sync::{Arc, LazyLock};

/// One word that describes itself.
///
/// - `...1`: a small int in the upper 63 bits.
/// - `010`: a value without data. The type is in the upper 32 bits, the variant in bits 3 to 31.
/// - `110`: a float in the upper 61 bits; see `Value::float`.
/// - `..00`: a pointer to an `Object`.
///
/// No word is 0, so an `Option<Value>` is one word too.
#[repr(transparent)]
pub struct Value(NonZeroU64);

/// Identifies a type at run time. The compiler numbers the types of a program from
/// `FIRST_DECLARED`.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct TypeId(pub u32);

impl TypeId {
    pub const TUPLE: TypeId = TypeId(0);
    pub const BOOL: TypeId = TypeId(1);
    pub const OPTION: TypeId = TypeId(2);
    pub const RANGE: TypeId = TypeId(4);
    /// The failure of a fallible value. A success is the plain value.
    pub const ERR: TypeId = TypeId(3);
    /// An int, or a num that is an integer.
    pub const INT: TypeId = TypeId(5);
    pub const RATIO: TypeId = TypeId(6);
    pub const FLOAT: TypeId = TypeId(7);
    pub const STR: TypeId = TypeId(8);
    pub const BYTES: TypeId = TypeId(9);
    pub const LIST: TypeId = TypeId(10);
    pub const MAP: TypeId = TypeId(11);
    pub const SET: TypeId = TypeId(12);
    pub const FUNCTION: TypeId = TypeId(13);
    pub const FIRST_DECLARED: TypeId = TypeId(16);
}

pub const NONE: u32 = 0;
pub const SOME: u32 = 1;

/// Compiled code changes the count directly, so it stays at offset 0.
#[repr(C)]
pub struct Object {
    count: Cell<usize>,
    pub data: Data,
}

/// An `i128` in two words, so that an object needs no larger alignment.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Wide {
    low: u64,
    high: i64,
}

impl Wide {
    pub fn get(self) -> i128 {
        i128::from(self.high) << 64 | i128::from(self.low)
    }
}

/// The numerator and the denominator. Equal fractions have the same form, so `Big` is only for a
/// fraction that does not fit in `Small`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Ratio {
    Small(i64, i64),
    Big(Box<(BigInt, BigInt)>),
}

/// The layout is fixed, because compiled code reads fields directly; see `FIELDS`. Large data is in
/// a `Box`, because the largest variant gives the size of every object.
#[repr(u32)]
pub enum Data {
    /// An int that needs more than 128 bits.
    Big(Box<BigInt>),
    /// A num that is not an integer, in lowest terms with a positive denominator.
    Ratio(Ratio),
    /// Only a float that does not fit in the word.
    Float(f64),
    Str(String),
    /// Compiled code reads and changes the items; see `bytes_layout`.
    Bytes(Vec<u8>) = BYTES,
    /// Compiled code reads the items; see `list_layout`.
    List(Vec<Value>) = LIST,
    Map(Box<Ordered<Value>>),
    Set(Box<Ordered<()>>),
    /// A struct, tuple, variant or error with its fields.
    /// Compiled code reads the first three numbers too; see `TYPE` and `VARIANT`.
    Record {
        ty: TypeId,
        variant: u32,
        fields: Fields,
    } = RECORD,
    /// Something that several values and threads refer to.
    Shared(Arc<dyn Shared>),
    /// The position of a `for` loop in a list or a range.
    Iterator(Iterator),
    /// An int with 128 bits that does not fit in a small int.
    Wide(Wide),
    /// The code address and the captured values.
    Closure {
        code: usize,
        captures: Fields,
    },
}

impl Data {
    /// Whether it holds other values, which can hold others again.
    fn has_parts(&self) -> bool {
        !matches!(
            self,
            Data::Big(_)
                | Data::Wide(_)
                | Data::Ratio(_)
                | Data::Float(_)
                | Data::Str(_)
                | Data::Bytes(_)
                | Data::Shared(_)
        )
    }
}

/// The offset in an `Object` of the word with the kind of data, and for a record its type above that.
pub const TYPE: usize = std::mem::offset_of!(Object, data);
/// The offset in an `Object` of the variant of a record, in 32 bits.
pub const VARIANT: usize = TYPE + 8;
/// The offset in an `Object` of the number of a float.
pub const FLOAT: usize = TYPE + 8;
/// The 32 bits at `TYPE` in `bytes`.
pub const BYTES: u32 = 4;
/// The 32 bits at `TYPE` in a list.
pub const LIST: u32 = 5;
/// The word at `TYPE` in a failure.
pub const ERR: u64 = RECORD as u64 | (TypeId::ERR.0 as u64) << 32;
const RECORD: u32 = 8;

/// The offset from an `Object` to the first field of a record, or to the first captured value of a
/// closure. They are in the same memory block, after the object.
pub const FIELDS: usize = size_of::<Object>();

/// The offsets in an `Object` of the parts of its `Vec`.
#[derive(Clone, Copy)]
pub struct VecLayout {
    /// The address of the items.
    pub items: usize,
    pub length: usize,
    pub capacity: usize,
}

/// The offsets for a list.
///
/// Rust does not promise the layout of a `Vec`, so this looks for the parts in a known one. The compiler
/// and the runtime of a program come from the same Rust compiler.
pub fn list_layout() -> VecLayout {
    static LAYOUT: LazyLock<VecLayout> = LazyLock::new(|| vec_layout(Value::UNIT));
    *LAYOUT
}

/// The same for `bytes`.
pub fn bytes_layout() -> VecLayout {
    static LAYOUT: LazyLock<VecLayout> = LazyLock::new(|| vec_layout(0_u8));
    *LAYOUT
}

fn vec_layout<T>(item: T) -> VecLayout {
    // The capacity differs from the number of items.
    let mut items = Vec::with_capacity(16);
    items.push(item);
    // SAFETY: a `Vec` has three words: an address, a number of items and a capacity.
    let words: [usize; 3] = unsafe { std::mem::transmute_copy(&items) };
    let offset = |part| {
        let index = words.iter().position(|word| *word == part);
        TYPE + 8 + 8 * index.expect("a `Vec` has this part")
    };
    VecLayout {
        items: offset(items.as_ptr() as usize),
        length: offset(items.len()),
        capacity: offset(items.capacity()),
    }
}

/// The values after an object, which owns them. Only `Value::with_fields` makes this, so it never
/// moves to another object.
pub struct Fields {
    first: NonNull<Value>,
    count: usize,
}

impl Deref for Fields {
    type Target = [Value];

    fn deref(&self) -> &[Value] {
        // SAFETY: `with_fields` wrote `count` values at `first`, and they live as long as this.
        unsafe { std::slice::from_raw_parts(self.first.as_ptr(), self.count) }
    }
}

impl DerefMut for Fields {
    fn deref_mut(&mut self) -> &mut [Value] {
        // SAFETY: as in `deref`, and this is the only reference to the values.
        unsafe { std::slice::from_raw_parts_mut(self.first.as_ptr(), self.count) }
    }
}

impl Drop for Fields {
    fn drop(&mut self) {
        // SAFETY: this owns the values, and nothing uses them after it.
        unsafe { std::ptr::drop_in_place(&raw mut **self) }
    }
}

/// The memory of an object with this number of fields.
fn layout(fields: usize) -> Layout {
    let fields = Layout::array::<Value>(fields).expect("the fields were in memory before");
    let (layout, first) = Layout::new::<Object>().extend(fields).expect("as above");
    debug_assert_eq!(first, FIELDS);
    layout
}

/// A channel, a task or a foreign object. Copies of the value are the same object.
pub trait Shared: Send + Sync {
    fn as_any(&self) -> &dyn std::any::Any;
    /// The word that `show` prints between `<` and `>`.
    fn name(&self) -> &'static str;
    /// The type that declares the value, which decides the methods of a trait.
    fn type_id(&self) -> TypeId;
}

#[derive(Clone)]
pub enum Iterator {
    /// The remaining items, the last one first.
    Items(Vec<Value>),
    /// The original text and the byte offset of the next Unicode scalar.
    Chars(Value, usize),
    /// The next int and the end, which is not included.
    Range(Value, Value),
}

/// The low 3 bits of a float in a word, except for the two zeros.
pub const FLOAT_TAG: u64 = 0b110;
/// Moves the exponent of a float so that its 3 highest bits become `FLOAT_TAG`.
pub const FLOAT_BASE: u64 = (0b110 << 60) - ((1023 - 127) << 52);
/// The rotation that puts these 3 bits at the low end of the word.
pub const FLOAT_TURN: u32 = 4;

const SMALL_MIN: i64 = i64::MIN >> 1;
const SMALL_MAX: i64 = i64::MAX >> 1;

impl Value {
    pub const UNIT: Value = Value::tag(TypeId::TUPLE, 0);
    pub const FALSE: Value = Value::tag(TypeId::BOOL, 0);
    pub const TRUE: Value = Value::tag(TypeId::BOOL, 1);

    pub const fn tag(ty: TypeId, variant: u32) -> Self {
        Value(NonZeroU64::new(Value::tag_word(ty, variant)).expect("a bit is set"))
    }

    pub const fn tag_word(ty: TypeId, variant: u32) -> u64 {
        ((ty.0 as u64) << 32) | ((variant as u64) << 3) | 0b010
    }

    pub fn bool(value: bool) -> Self {
        if value { Value::TRUE } else { Value::FALSE }
    }

    /// The small form, or `None` when the number needs a big int.
    #[inline]
    pub fn small(value: i64) -> Option<Self> {
        (SMALL_MIN..=SMALL_MAX)
            .contains(&value)
            .then_some(Value(NonZeroU64::MIN | (value << 1) as u64))
    }

    #[inline]
    pub fn int(value: i64) -> Self {
        Value::small(value).unwrap_or_else(|| Value::wide(value.into()))
    }

    pub fn wide(value: i128) -> Self {
        if let Some(small) = i64::try_from(value).ok().and_then(Value::small) {
            return small;
        }
        let wide = Wide { low: value as u64, high: (value >> 64) as i64 };
        let object = allocate(0);
        // Not with `object`: calculations make many of these, and a move of the whole `Data` is slow.
        // SAFETY: the new block has space for an object.
        unsafe {
            object.write(Object { count: Cell::new(1), data: Data::Wide(wide) });
            Value::from_word(object as u64)
        }
    }

    /// Always the smallest of the three forms, so equal ints look equal.
    pub fn big(value: BigInt) -> Self {
        // Most results are clearly too large, and the conversion is slow.
        let wide = if value.bits() > 128 { None } else { value.to_i128() };
        match wide {
            Some(wide) => Value::wide(wide),
            None => Value::object(Data::Big(Box::new(value))),
        }
    }

    /// A float from 2 to the power of -127 to 2 to the power of 129 fits in the word: with
    /// `FLOAT_BASE`, the 3 highest bits of its exponent are always the same, and they are the tag.
    /// The two zeros get the tag of a value without data and a type number that no type has. Others,
    /// such as an infinity or a NaN, need an object.
    #[inline]
    pub fn float(value: f64) -> Self {
        Value::float_word(value).unwrap_or_else(|| Value::object(Data::Float(value)))
    }

    /// The word of a float that needs no object.
    #[inline]
    fn float_word(value: f64) -> Option<Self> {
        let word = value.to_bits().wrapping_add(FLOAT_BASE).rotate_left(FLOAT_TURN);
        let fits = word & 0b111 == FLOAT_TAG || value == 0.0;
        fits.then(|| Value(NonZeroU64::new(word).expect("the tag is not 0")))
    }

    #[inline]
    fn float_in_word(&self) -> Option<f64> {
        let word = self.word();
        let is_float = word & 0b111 == FLOAT_TAG || self.is_zero_float();
        is_float.then(|| f64::from_bits(word.rotate_right(FLOAT_TURN).wrapping_sub(FLOAT_BASE)))
    }

    /// Whether this is `0f` or `-0f`: only bit 3 of their words differs.
    fn is_zero_float(&self) -> bool {
        self.word() & !(1 << 3) == FLOAT_BASE.rotate_left(FLOAT_TURN)
    }

    #[inline]
    pub fn as_float(&self) -> Option<f64> {
        match self.data() {
            Some(Data::Float(float)) => Some(*float),
            Some(_) => None,
            None => self.float_in_word(),
        }
    }

    #[inline(always)]
    pub fn object(data: Data) -> Self {
        // `==` compares words, so a float has only one form.
        debug_assert!(!matches!(data, Data::Float(float) if Value::float_word(float).is_some()));
        let object = allocate(0);
        // SAFETY: the new block has space for an object.
        unsafe {
            object.write(Object { count: Cell::new(1), data });
            Value::from_word(object as u64)
        }
    }

    pub fn str(text: impl Into<String>) -> Self {
        Value::object(Data::Str(text.into()))
    }

    /// Without a call, the words of `items` stay in registers. To write them for a call and read
    /// them at once in larger parts makes the processor wait.
    #[inline(always)]
    pub fn list(items: Vec<Value>) -> Self {
        Value::object(Data::List(items))
    }

    pub fn map(entries: Ordered<Value>) -> Self {
        Value::object(Data::Map(Box::new(entries)))
    }

    pub fn set(items: Ordered<()>) -> Self {
        Value::object(Data::Set(Box::new(items)))
    }

    pub fn record(ty: TypeId, variant: u32, fields: Vec<Value>) -> Self {
        if fields.is_empty() {
            return Value::tag(ty, variant);
        }
        Value::with_values(fields, |fields| Data::Record { ty, variant, fields })
    }

    /// As `record`, for a fixed number of fields, which need no list of their own.
    pub fn small_record<const N: usize>(ty: TypeId, variant: u32, fields: [Value; N]) -> Self {
        const { assert!(N > 0, "a value without fields is a tag") };
        let fields = ManuallyDrop::new(fields);
        // SAFETY: the array has `N` words, and does not drop them.
        unsafe { Value::record_of(ty, variant, fields.as_ptr().cast(), N) }
    }

    fn with_values(mut values: Vec<Value>, data: impl FnOnce(Fields) -> Data) -> Self {
        let count = values.len();
        // SAFETY: the list gives up its values, which are words.
        unsafe {
            values.set_len(0);
            Value::with_fields(values.as_ptr().cast(), count, data)
        }
    }

    /// Makes a record from the fields at `first`.
    ///
    /// # Safety
    /// `first` has `count` words, and gives up their ownership.
    pub unsafe fn record_of(ty: TypeId, variant: u32, first: *const u64, count: usize) -> Self {
        // SAFETY: as the caller promises.
        unsafe { Value::with_fields(first, count, |fields| Data::Record { ty, variant, fields }) }
    }

    /// Makes a function value from the captured values at `first`.
    ///
    /// # Safety
    /// As for `record_of`, and `code` is the address of a compiled closure.
    pub unsafe fn closure_of(code: usize, first: *const u64, count: usize) -> Self {
        // SAFETY: as the caller promises.
        unsafe { Value::with_fields(first, count, |captures| Data::Closure { code, captures }) }
    }

    /// Makes an object and the values after it in one block.
    ///
    /// # Safety
    /// As for `record_of`.
    unsafe fn with_fields(
        first: *const u64,
        count: usize,
        data: impl FnOnce(Fields) -> Data,
    ) -> Self {
        let object = allocate(count);
        // SAFETY: the block has space for the object and `count` words after it, and nothing else
        // refers to it.
        unsafe {
            let fields = object.add(1).cast::<Value>();
            copy_words(first, fields.cast(), count);
            let data = data(Fields { first: NonNull::new_unchecked(fields), count });
            object.write(Object { count: Cell::new(1), data });
            Value::from_word(object as u64)
        }
    }

    pub fn some(value: Value) -> Self {
        Value::small_record(TypeId::OPTION, SOME, [value])
    }

    pub fn option(value: Option<Value>) -> Self {
        value.map_or(Value::tag(TypeId::OPTION, NONE), Value::some)
    }

    pub fn err(error: Value) -> Self {
        Value::small_record(TypeId::ERR, 0, [error])
    }

    /// Gives up ownership; compiled code or `from_word` continues with it.
    pub fn into_word(self) -> u64 {
        ManuallyDrop::new(self).word()
    }

    /// # Safety
    /// The word comes from `into_word`, or from compiled code that gives up its ownership.
    pub unsafe fn from_word(word: u64) -> Self {
        // SAFETY: neither a value nor compiled code gives the word 0.
        Value(unsafe { NonZeroU64::new_unchecked(word) })
    }

    pub fn word(&self) -> u64 {
        self.0.get()
    }

    pub fn is_small(&self) -> bool {
        self.word() & 1 == 1
    }

    pub fn as_small(&self) -> Option<i64> {
        self.is_small().then_some(self.word() as i64 >> 1)
    }

    /// An int that fits in 128 bits.
    pub fn as_wide(&self) -> Option<i128> {
        match (self.as_small(), self.data()) {
            (Some(small), _) => Some(small.into()),
            (_, Some(Data::Wide(wide))) => Some(wide.get()),
            _ => None,
        }
    }

    /// The type and variant of a value without data.
    pub fn as_tag(&self) -> Option<(TypeId, u32)> {
        let word = self.word();
        let is_tag = word & 0b111 == 0b010 && !self.is_zero_float();
        is_tag.then_some((TypeId((word >> 32) as u32), (word as u32) >> 3))
    }

    fn as_object(&self) -> Option<&Object> {
        // SAFETY: a word with clear low bits is a pointer from `object`, and this value keeps its
        // reference count above zero.
        (self.word() & 0b11 == 0).then(|| unsafe { &*(self.word() as *const Object) })
    }

    pub fn data(&self) -> Option<&Data> {
        self.as_object().map(|object| &object.data)
    }

    /// Access for a change. A shared object is copied first, so no other value changes.
    pub fn data_mut(&mut self) -> Option<&mut Data> {
        let object = self.as_object()?;
        if object.count.get() > 1 {
            *self = copy(&object.data);
        }
        // SAFETY: the count is 1, so this value is the only reference to the object, and the
        // exclusive borrow of the value covers the object.
        Some(unsafe { &mut (*(self.word() as *mut Object)).data })
    }

    pub fn is_shared(&self) -> bool {
        self.as_object().is_some_and(|object| object.count.get() > 1)
    }

    /// A copy that shares no counted object with this value, so another thread can own it.
    pub fn deep_copy(&self) -> Portable {
        Portable(self.separate())
    }

    fn separate(&self) -> Value {
        let Some(data) = self.data() else { return Value(self.0) };
        if data.has_parts() {
            check_stack();
        }
        let portable = |(key, value): (&Value, &Value)| (key.separate(), value.separate());
        let all = |values: &[Value]| values.iter().map(Value::separate).collect::<Vec<_>>();
        Value::object(match data {
            Data::Record { ty, variant, fields } => {
                return Value::record(*ty, *variant, all(fields));
            }
            Data::Closure { code, captures } => {
                let data = |captures| Data::Closure { code: *code, captures };
                return Value::with_values(all(captures), data);
            }
            Data::List(items) => Data::List(all(items)),
            Data::Map(entries) => Data::Map(Box::new(entries.iter().map(portable).collect())),
            Data::Set(items) => {
                Data::Set(Box::new(items.keys().map(|item| (item.separate(), ())).collect()))
            }
            Data::Iterator(Iterator::Items(items)) => Data::Iterator(Iterator::Items(all(items))),
            Data::Iterator(Iterator::Chars(text, offset)) => {
                Data::Iterator(Iterator::Chars(text.separate(), *offset))
            }
            Data::Iterator(Iterator::Range(next, end)) => {
                Data::Iterator(Iterator::Range(next.separate(), end.separate()))
            }
            Data::Big(_)
            | Data::Wide(_)
            | Data::Ratio(_)
            | Data::Float(_)
            | Data::Str(_)
            | Data::Bytes(_)
            | Data::Shared(_) => return copy(data),
        })
    }

    pub fn is_true(&self) -> bool {
        self.0 == Value::TRUE.0
    }

    /// The type of a record or a value without data.
    pub fn record_type(&self) -> Option<TypeId> {
        match self.data() {
            Some(Data::Record { ty, .. }) => Some(*ty),
            _ => self.as_tag().map(|(ty, _)| ty),
        }
    }

    /// The type of any value.
    pub fn type_id(&self) -> TypeId {
        match self.data() {
            None if self.is_small() => TypeId::INT,
            None => self.as_tag().map_or(TypeId::FLOAT, |(ty, _)| ty),
            Some(Data::Big(_) | Data::Wide(_)) => TypeId::INT,
            Some(Data::Ratio(_)) => TypeId::RATIO,
            Some(Data::Float(_)) => TypeId::FLOAT,
            Some(Data::Str(_)) => TypeId::STR,
            Some(Data::Bytes(_)) => TypeId::BYTES,
            Some(Data::List(_)) => TypeId::LIST,
            Some(Data::Map(_)) => TypeId::MAP,
            Some(Data::Set(_)) => TypeId::SET,
            Some(Data::Record { ty, .. }) => *ty,
            Some(Data::Shared(shared)) => shared.type_id(),
            Some(Data::Closure { .. } | Data::Iterator(_)) => TypeId::FUNCTION,
        }
    }

    pub fn is_err(&self) -> bool {
        self.record_type() == Some(TypeId::ERR)
    }

    /// The fields of a record, or the captured values of a closure.
    pub fn fields(&self) -> &[Value] {
        match self.data() {
            Some(Data::Record { fields, .. } | Data::Closure { captures: fields, .. }) => fields,
            _ => &[],
        }
    }

    pub fn as_str(&self) -> &str {
        match self.data() {
            Some(Data::Str(text)) => text,
            _ => unreachable!("the type checker allows only str here"),
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        match self.data() {
            Some(Data::Bytes(bytes)) => bytes,
            _ => unreachable!("the type checker allows only bytes here"),
        }
    }

    pub fn as_list(&self) -> &[Value] {
        match self.data() {
            Some(Data::List(items)) => items,
            _ => unreachable!("the type checker allows only a list here"),
        }
    }
}

/// A value that no other value shares an object with.
pub struct Portable(Value);

// SAFETY: only `deep_copy` makes a `Portable`, and all objects in it have a count of 1 that only
// this value can reach. So the threads never change the same count.
unsafe impl Send for Portable {}

impl Portable {
    pub fn into_value(self) -> Value {
        self.0
    }
}

impl Clone for Value {
    fn clone(&self) -> Self {
        if let Some(object) = self.as_object() {
            object.count.set(object.count.get() + 1);
        }
        Value(self.0)
    }
}

impl Drop for Value {
    fn drop(&mut self) {
        let Some(object) = self.as_object() else { return };
        let count = object.count.get() - 1;
        object.count.set(count);
        if count == 0 {
            free(self.word() as *mut Object);
        }
    }
}

/// An object is freed inside the `free` of the object that held it, while it is in the cache of the
/// processor, but only to this depth. A deep tree would otherwise need one stack frame for each link.
const MAX_DEPTH: u32 = 32;

thread_local! {
    /// The number of `free` calls that run.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// Objects below `MAX_DEPTH`, which the outer `free` takes.
    static PENDING: RefCell<Vec<*mut Object>> = const { RefCell::new(Vec::new()) };
}

/// Copies the fields of an object. Most objects have few, and a call of `memcpy` for them takes longer
/// than the copy.
///
/// # Safety
/// `from` and `to` have `count` words, and are not the same place.
#[inline]
unsafe fn copy_words(from: *const u64, to: *mut u64, count: usize) {
    // SAFETY: as the caller promises.
    unsafe {
        match count {
            0 => {}
            1 => to.write(from.read()),
            2 => to.cast::<[u64; 2]>().write(from.cast::<[u64; 2]>().read()),
            3 => to.cast::<[u64; 3]>().write(from.cast::<[u64; 3]>().read()),
            4 => to.cast::<[u64; 4]>().write(from.cast::<[u64; 4]>().read()),
            _ => std::ptr::copy_nonoverlapping(from, to, count),
        }
    }
}

/// A new object with the same parts.
fn copy(data: &Data) -> Value {
    // The words of the copy are the same, and each of them counts as a new reference.
    let words = |values: &Fields| {
        values.iter().for_each(|value| std::mem::forget(value.clone()));
        (values.as_ptr().cast(), values.len())
    };
    Value::object(match data {
        Data::Record { ty, variant, fields } => {
            let (first, count) = words(fields);
            // SAFETY: the new references belong to the copy.
            return unsafe { Value::record_of(*ty, *variant, first, count) };
        }
        Data::Closure { code, captures } => {
            let (first, count) = words(captures);
            // SAFETY: as above, and the address comes from a closure.
            return unsafe { Value::closure_of(*code, first, count) };
        }
        Data::Big(value) => Data::Big(value.clone()),
        Data::Wide(value) => Data::Wide(*value),
        Data::Ratio(value) => Data::Ratio(value.clone()),
        Data::Float(value) => Data::Float(*value),
        Data::Str(text) => Data::Str(text.clone()),
        Data::Bytes(bytes) => Data::Bytes(bytes.clone()),
        Data::List(items) => Data::List(items.clone()),
        Data::Map(entries) => Data::Map(entries.clone()),
        Data::Set(items) => Data::Set(items.clone()),
        Data::Shared(shared) => Data::Shared(shared.clone()),
        Data::Iterator(iterator) => Data::Iterator(iterator.clone()),
    })
}

/// A block that waits for its next object, in a list of blocks of one size.
struct Spare {
    next: *mut Spare,
    /// How many blocks the list has from here.
    length: usize,
}

/// Objects with fewer fields than this have a list of spare blocks.
const SPARE_SIZES: usize = 9;
/// More blocks go back to the allocator, so that a program does not keep much unused memory.
const MOST_SPARES: usize = 256;

thread_local! {
    /// The spare blocks for objects with 0, 1, 2 ... fields. Programs make and free such objects in
    /// turns, and the last free block is still in the cache of the processor.
    static SPARES: [Cell<*mut Spare>; SPARE_SIZES] =
        const { [const { Cell::new(null_mut()) }; SPARE_SIZES] };
}

/// A block for an object and `count` words after it.
#[inline]
fn allocate(count: usize) -> *mut Object {
    if count < SPARE_SIZES
        && let Some(object) = take_spare(count)
    {
        return object;
    }
    let layout = layout(count);
    // SAFETY: the layout has the size of an object at least.
    let object = unsafe { alloc(layout) }.cast::<Object>();
    if object.is_null() {
        handle_alloc_error(layout);
    }
    object
}

fn take_spare(count: usize) -> Option<*mut Object> {
    SPARES.with(|spares| {
        let first = spares[count].get();
        if first.is_null() {
            return None;
        }
        // SAFETY: `give_back` wrote the block, and nothing changed it.
        spares[count].set(unsafe { (*first).next });
        Some(first.cast())
    })
}

/// # Safety
/// The block comes from `allocate` with the same count, and its object is dropped.
unsafe fn give_back(object: *mut Object, count: usize) {
    if count < SPARE_SIZES {
        let is_kept = SPARES.with(|spares| {
            let next = spares[count].get();
            // SAFETY: a block of the list is complete.
            let length = if next.is_null() { 0 } else { unsafe { (*next).length } };
            if length == MOST_SPARES {
                return false;
            }
            let spare = object.cast::<Spare>();
            // SAFETY: nothing refers to the block, which has space for an object and so for `Spare`.
            unsafe { spare.write(Spare { next, length: length + 1 }) };
            spares[count].set(spare);
            true
        });
        if is_kept {
            return;
        }
    }
    // SAFETY: as the caller promises.
    unsafe { dealloc(object.cast(), layout(count)) }
}

/// Makes the store that `free` needs on this thread.
pub(crate) fn prepare_free() {
    PENDING.with(|_| ());
}

/// Gives the spare blocks of this thread to the allocator, because the thread can end.
pub(crate) fn give_back_spares() {
    for count in 0..SPARE_SIZES {
        while let Some(object) = take_spare(count) {
            // SAFETY: `give_back` put it here, with the same count.
            unsafe { dealloc(object.cast(), layout(count)) };
        }
    }
}

/// Drops an object and gives back its memory.
///
/// # Safety
/// Nothing else refers to `object`, which comes from `Value`.
unsafe fn destroy(object: *mut Object) {
    // SAFETY: as the caller promises. The layout is the one that made the object.
    unsafe {
        let count = match &mut (*object).data {
            // The fields are all that a record owns.
            Data::Record { fields, .. } | Data::Closure { captures: fields, .. } => {
                let count = fields.len();
                std::ptr::drop_in_place(fields);
                count
            }
            data => {
                std::ptr::drop_in_place(data);
                0
            }
        };
        give_back(object, count);
    }
}

fn free(object: *mut Object) {
    // SAFETY: the count reached zero, so nothing else refers to `object`.
    if let Data::Wide(_) = unsafe { &(*object).data } {
        // It owns nothing, so only the block is left.
        // SAFETY: as above.
        unsafe { give_back(object, 0) };
        return;
    }
    // SAFETY: the count reached zero, so nothing else refers to `object`.
    if let Data::Str(_) | Data::Bytes(_) | Data::Float(_) = unsafe { &(*object).data } {
        // It holds no other values, so it needs no queue.
        // SAFETY: as above.
        unsafe { destroy(object) };
        return;
    }
    // SAFETY: as above.
    if let Data::Record { fields, .. } = unsafe { &(*object).data }
        && fields.iter().all(|field| field.as_object().is_none())
    {
        // Values without an object need no drop, so only the block is left.
        // SAFETY: as above.
        unsafe { give_back(object, fields.len()) };
        return;
    }
    let depth = DEPTH.get();
    if depth == MAX_DEPTH {
        return PENDING.with_borrow_mut(|pending| pending.push(object));
    }
    DEPTH.set(depth + 1);
    // SAFETY: the count reached zero, so nothing else refers to `object`.
    unsafe { destroy(object) };
    if depth == 0 {
        while let Some(object) = PENDING.with_borrow_mut(Vec::pop) {
            // SAFETY: as above, for each object that the limit put here.
            unsafe { destroy(object) };
        }
    }
    DEPTH.set(depth);
}

/// Structural equality. A float follows IEEE 754, so NaN is not equal to itself.
impl PartialEq for Value {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        // Equal words are equal, except that an object can contain a NaN.
        match (self.data(), other.data()) {
            (Some(left), Some(right)) => left.is_equal(right),
            // The two zeros are equal floats with different words.
            _ => self.0 == other.0 || self.is_zero_float() && other.is_zero_float(),
        }
    }
}

impl Value {
    /// Equality for the keys of a map, which have no floats: one object is equal to itself.
    #[inline]
    pub fn is_same_key(&self, other: &Self) -> bool {
        if self.0 == other.0 {
            return true;
        }
        match (self.data(), other.data()) {
            (Some(Data::Str(a)), Some(Data::Str(b))) => a == b,
            (Some(left), Some(right)) => left.is_equal(right),
            _ => false,
        }
    }
}

impl Data {
    fn is_equal(&self, other: &Self) -> bool {
        let (left, right) = (self, other);
        if left.has_parts() {
            check_stack();
        }
        match (left, right) {
            (Data::Big(a), Data::Big(b)) => a == b,
            (Data::Wide(a), Data::Wide(b)) => a == b,
            (Data::Ratio(a), Data::Ratio(b)) => a == b,
            (Data::Float(a), Data::Float(b)) => a == b,
            (Data::Str(a), Data::Str(b)) => a == b,
            (Data::Bytes(a), Data::Bytes(b)) => a == b,
            (Data::List(a), Data::List(b)) => a == b,
            // The order of insertion does not matter for equality.
            (Data::Map(a), Data::Map(b)) => a == b,
            (Data::Set(a), Data::Set(b)) => a == b,
            (Data::Shared(a), Data::Shared(b)) => Arc::ptr_eq(a, b),
            (
                Data::Record { ty: a_type, variant: a_variant, fields: a },
                Data::Record { ty: b_type, variant: b_variant, fields: b },
            ) => a_type == b_type && a_variant == b_variant && **a == **b,
            (
                Data::Closure { code: a_code, captures: a },
                Data::Closure { code: b_code, captures: b },
            ) => a_code == b_code && **a == **b,
            _ => false,
        }
    }
}

/// The type checker allows only keys without floats, so equality is total for them.
impl Eq for Value {}

impl Hash for Value {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let Some(data) = self.data() else { return self.0.hash(state) };
        if data.has_parts() {
            check_stack();
        }
        match data {
            Data::Big(value) => value.hash(state),
            Data::Wide(value) => value.hash(state),
            Data::Ratio(value) => value.hash(state),
            Data::Str(text) => text.hash(state),
            Data::Bytes(bytes) => bytes.hash(state),
            Data::List(items) => items.hash(state),
            // Equal maps can have different orders, so only the size counts.
            Data::Map(entries) => entries.len().hash(state),
            Data::Set(items) => items.len().hash(state),
            Data::Record { ty, variant, fields } => (ty, variant, &**fields).hash(state),
            Data::Shared(shared) => Arc::as_ptr(shared).cast::<()>().hash(state),
            Data::Float(_) | Data::Closure { .. } | Data::Iterator(_) => {
                unreachable!("the type checker allows no float or function in a key")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_has_the_layout_of_bytes() {
        let object = Value::str("four");
        let length = bytes_layout().length;
        // SAFETY: the value is an object, and the offset is inside it.
        assert_eq!(unsafe { *(object.0.get() as *const u8).add(length).cast::<usize>() }, 4);
    }

    #[test]
    fn most_floats_fit_in_the_word() {
        let (least, most) = (2_f64.powi(-127), 2_f64.powi(129));
        for float in [0.0, 1.5, 0.1, std::f64::consts::PI, 1e38, 1e-38, least, most.next_down()] {
            for float in [float, -float] {
                let value = Value::float(float);
                assert!(value.data().is_none(), "{float}");
                assert_eq!(value.as_float().map(f64::to_bits), Some(float.to_bits()));
                assert_eq!((value.type_id(), value.as_tag()), (TypeId::FLOAT, None));
            }
        }
        for float in
            [least.next_down(), most, f64::MAX, f64::INFINITY, f64::NAN, f64::MIN_POSITIVE, 5e-324]
        {
            for float in [float, -float] {
                let value = Value::float(float);
                assert!(value.data().is_some(), "{float}");
                assert_eq!(value.as_float().map(f64::to_bits), Some(float.to_bits()));
            }
        }
        assert!(Value::float(0.0) == Value::float(-0.0) && Value::float(0.0) != Value::float(1.0));
        assert!(Value::float(f64::NAN) != Value::float(f64::NAN));
    }

    #[test]
    fn small_ints_have_63_bits() {
        for value in [0, 1, -1, SMALL_MAX, SMALL_MIN] {
            assert_eq!(Value::int(value).as_small(), Some(value));
        }
        assert!(Value::small(SMALL_MAX + 1).is_none() && Value::small(SMALL_MIN - 1).is_none());
        assert!(matches!(Value::int(i64::MAX).data(), Some(Data::Wide(_))));
        assert!(Value::big(BigInt::from(SMALL_MAX)).is_small());
    }

    #[test]
    fn compiled_code_finds_the_fields() {
        let data = |captures| Data::Closure { code: 1, captures };
        let closure = Value::with_values(vec![Value::int(7)], data);
        for value in [Value::some(Value::int(7)), closure] {
            assert_eq!(value.word() as usize + FIELDS, value.fields().as_ptr().addr());
        }
        let float = Value::float(1e300);
        let Some(Data::Float(number)) = float.data() else { panic!("not a float") };
        assert_eq!(float.word() as usize + FLOAT, std::ptr::from_ref(number).addr());
        assert_eq!(size_of::<Object>(), 40);
    }

    #[test]
    fn a_change_does_not_reach_a_shared_value() {
        let first = Value::list(vec![Value::int(1)]);
        let mut second = first.clone();
        let Some(Data::List(items)) = second.data_mut() else { panic!("not a list") };
        items.push(Value::int(2));
        assert_eq!((first.as_list().len(), second.as_list().len()), (1, 2));
        let address = second.0;
        second.data_mut();
        assert_eq!(second.0, address, "an unshared value is changed in place");
    }

    #[test]
    fn a_long_chain_is_freed_without_recursion() {
        let mut chain = Value::tag(TypeId::OPTION, NONE);
        for _ in 0..1_000_000 {
            chain = Value::some(chain);
        }
        drop(chain);
    }

    #[test]
    fn tags_keep_type_and_variant() {
        let value = Value::tag(TypeId(70_000), 12);
        assert_eq!(value.as_tag(), Some((TypeId(70_000), 12)));
        assert!(Value::TRUE.is_true() && !Value::FALSE.is_true());
        assert!(Value::TRUE != Value::UNIT);
    }

    #[test]
    fn equal_maps_can_have_different_orders() {
        let map = |keys: [i64; 2]| {
            let entries = keys.map(|key| (Value::int(key), Value::str("v")));
            Value::map(entries.into_iter().collect())
        };
        assert!(map([1, 2]) == map([2, 1]));
        assert!(map([1, 2]) != map([1, 3]));
    }
}
