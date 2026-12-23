//! The border between Rust and compiled code.
//!
//! A compiled function finds its arguments above its return address, in the caller's outgoing area.
//! Every frame keeps `rbp`, and `r15` points to the `Thread` of the running task. A panic is a Rust
//! panic that unwinds through compiled frames; the values in those frames are not freed.

use crate::entry::Entry;
use crate::foreign::{Declaration, function_value};
use crate::number;
use crate::reflect::Shape;
use crate::value::{Data, TypeId, Value};
use serde::{Deserialize, Serialize};
use std::arch::naked_asm;
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::OnceLock;

/// Compiled code reads these fields at fixed offsets.
#[repr(C)]
pub struct Thread {
    /// A function whose frame would go below this address panics instead.
    pub stack_limit: usize,
    /// One word for each constant of the program; 0 until its first use on this thread.
    pub constants: *mut u64,
    /// The function of each `Entry`.
    pub entries: [usize; Entry::COUNT],
}

/// The stack that Rust functions of the runtime can use below the limit.
const RESERVE: usize = 1024 * 1024;

thread_local! {
    static THREAD: Cell<*const Thread> = const { Cell::new(std::ptr::null()) };
}

/// A constant of the program. Each thread builds its own value, because counts are not atomic.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Constant {
    /// A number as the source writes it, without `_`.
    Number(Box<str>),
    Float(u64),
    Str(Box<str>),
    Bytes(Box<[u8]>),
    Bool(bool),
    /// The type for a `T: Reflect`.
    Shape(Shape),
    Foreign(Declaration),
}

impl Constant {
    pub fn value(&self) -> Value {
        match self {
            Constant::Number(text) => {
                number::parse_num(text).expect("the lexer checked the number")
            }
            Constant::Float(bits) => Value::object(Data::Float(f64::from_bits(*bits))),
            Constant::Str(text) => Value::str(text.clone()),
            Constant::Bytes(bytes) => Value::object(Data::Bytes(bytes.clone())),
            Constant::Bool(value) => Value::bool(*value),
            Constant::Shape(shape) => shape.clone().into_value(),
            Constant::Foreign(declaration) => function_value(declaration),
        }
    }
}

/// What compiled code finds by number.
#[derive(Default)]
pub struct Tables {
    pub constants: Vec<Constant>,
    /// The code of each trait method for each type that implements the trait.
    pub methods: HashMap<(TypeId, u32), usize>,
}

static TABLES: OnceLock<Tables> = OnceLock::new();

/// Sets the tables of the program. Call it once, before the program starts.
pub fn set_tables(tables: Tables) {
    assert!(TABLES.set(tables).is_ok(), "the tables of the program are already set");
}

fn tables() -> &'static Tables {
    TABLES.get().expect("the loader sets the tables")
}

pub(crate) fn method(ty: TypeId, method: u32) -> usize {
    *tables().methods.get(&(ty, method)).expect("the type checker found the implementation")
}

pub(crate) fn constant(index: usize) -> u64 {
    let word = tables().constants[index].value().into_word();
    // SAFETY: `run` made the table with one word for each constant, for this thread only.
    unsafe { *(*THREAD.get()).constants.add(index) = word };
    word
}

/// What a panic carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panic {
    pub message: String,
    /// The calls that led to the panic, as text.
    pub trace: String,
    /// The condition after `requires` is false.
    pub is_requires: bool,
}

/// A frame on the stack: the address after its running call, and its `rbp`.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub address: usize,
    pub base: usize,
}

type Tracer = Box<dyn Fn(&[Frame]) -> String + Send + Sync>;
static TRACER: OnceLock<Tracer> = OnceLock::new();

/// Sets the function that describes the frames of a panic. It ignores frames that are not compiled
/// code. Call it once, before the program starts.
pub fn set_tracer(tracer: Tracer) {
    assert!(TRACER.set(tracer).is_ok(), "the tracer is already set");
}

/// Ends the running task.
pub fn panic(message: impl Into<String>) -> ! {
    end_task(message.into(), false)
}

/// Ends the running task because of a contract. `condition` is its text, with the first word.
pub fn break_contract(condition: &str) -> ! {
    let message = format!("the contract does not hold: {condition}");
    end_task(message, condition.starts_with("requires "))
}

fn end_task(message: String, is_requires: bool) -> ! {
    let trace = TRACER.get().map_or(String::new(), |tracer| tracer(&frames()));
    std::panic::resume_unwind(Box::new(Panic { message, trace, is_requires }))
}

/// Enough for the runtime's own frames and the newest calls of the program.
const MAX_FRAMES: usize = 100;
/// The number of `rbp` in the unwind format.
const RBP: i32 = 6;

unsafe extern "C-unwind" {
    fn _Unwind_Backtrace(
        visit: extern "C-unwind" fn(*mut c_void, *mut c_void) -> i32,
        data: *mut c_void,
    ) -> i32;
    fn _Unwind_GetIP(context: *mut c_void) -> usize;
    fn _Unwind_GetGR(context: *mut c_void, register: i32) -> usize;
}

/// The frames of this thread, the newest first.
fn frames() -> Vec<Frame> {
    extern "C-unwind" fn visit(context: *mut c_void, data: *mut c_void) -> i32 {
        // SAFETY: `data` is the list below, and the unwinder gives a valid context.
        let (frames, frame) = unsafe {
            let base = _Unwind_GetGR(context, RBP);
            (&mut *data.cast::<Vec<Frame>>(), Frame { address: _Unwind_GetIP(context), base })
        };
        frames.push(frame);
        // Zero continues; any other value stops the walk.
        i32::from(frames.len() == MAX_FRAMES)
    }
    let mut frames = Vec::with_capacity(MAX_FRAMES);
    // SAFETY: the callback uses `data` only during the walk.
    unsafe { _Unwind_Backtrace(visit, (&raw mut frames).cast()) };
    frames
}

/// Copies `count` words from `args` to the outgoing area and calls `code` with `thread` in `r15`.
#[unsafe(naked)]
unsafe extern "C-unwind" fn enter(
    code: usize,
    args: *const u64,
    count: usize,
    thread: *const Thread,
) -> u64 {
    naked_asm!(
        ".cfi_startproc",
        "push rbp",
        ".cfi_def_cfa_offset 16",
        ".cfi_offset rbp, -16",
        "mov rbp, rsp",
        ".cfi_def_cfa_register rbp",
        "push r15",
        ".cfi_offset r15, -24",
        "sub rsp, 8",
        "mov r15, rcx",
        "mov rax, rdi",
        // Room for the arguments, with rsp aligned to 16.
        "lea rcx, [rdx*8 + 15]",
        "and rcx, -16",
        "sub rsp, rcx",
        "mov rcx, rdx",
        "mov rdi, rsp",
        "cld",
        "rep movsq",
        "call rax",
        "mov r15, [rbp - 8]",
        "leave",
        ".cfi_def_cfa rsp, 8",
        "ret",
        ".cfi_endproc",
    )
}

/// Calls compiled code, which takes the arguments. The thread must be running a program.
pub fn call(code: usize, args: Vec<Value>) -> Value {
    let thread = THREAD.get();
    assert!(!thread.is_null(), "compiled code runs only inside `run`");
    let words: Vec<u64> = args.into_iter().map(Value::into_word).collect();
    // SAFETY: the compiler gives only addresses of its functions, with the right number of
    // arguments, and the words are owned.
    unsafe { Value::from_word(enter(code, words.as_ptr(), words.len(), thread)) }
}

/// Calls a function value, which gets itself as its last argument.
pub fn call_value(function: &Value, mut args: Vec<Value>) -> Value {
    let Some(Data::Closure { code, .. }) = function.data() else {
        unreachable!("the type checker allows only a function here")
    };
    args.push(function.clone());
    call(*code, args)
}

/// Runs `work` with this thread prepared for compiled code. `stack` is the usable size of this
/// thread's stack below this call.
pub fn run<T>(stack: usize, work: impl FnOnce() -> T) -> T {
    let mut words = vec![0u64; tables().constants.len()];
    let here = std::ptr::from_ref(&words).addr();
    let thread = Thread {
        stack_limit: here - stack + RESERVE,
        constants: words.as_mut_ptr(),
        entries: Entry::addresses(),
    };
    /// Restores the outer thread state, also after a panic.
    struct Restore(*const Thread);
    impl Drop for Restore {
        fn drop(&mut self) {
            THREAD.set(self.0);
        }
    }
    let result = {
        let _restore = Restore(THREAD.replace(&raw const thread));
        work()
    };
    for word in words {
        if word != 0 {
            // SAFETY: the table owns each constant that it holds.
            drop(unsafe { Value::from_word(word) });
        }
    }
    result
}
