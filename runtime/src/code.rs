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
use std::ffi::c_void;
use std::sync::{Arc, OnceLock};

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
    Str(Arc<str>),
    Bytes(Arc<[u8]>),
    Bool(bool),
    /// A list whose items are all constants.
    List(Box<[Constant]>),
    /// A tuple with at least one item, and only constants.
    Tuple(Box<[Constant]>),
    /// The type for a `T: Reflect`.
    Shape(Shape),
    Foreign(Declaration),
    /// The code that computes the value.
    Computed(usize),
}

impl Constant {
    pub fn value(&self) -> Value {
        match self {
            Constant::Number(text) => {
                number::parse_num(text).expect("the lexer checked the number")
            }
            Constant::Float(bits) => Value::float(f64::from_bits(*bits)),
            Constant::Str(text) => Value::str(text.as_ref()),
            Constant::Bytes(bytes) => Value::object(Data::Bytes(bytes.to_vec())),
            Constant::Bool(value) => Value::bool(*value),
            Constant::List(items) => Value::list(items.iter().map(Constant::value).collect()),
            Constant::Tuple(items) => {
                Value::record(TypeId::TUPLE, 0, items.iter().map(Constant::value).collect())
            }
            Constant::Shape(shape) => shape.clone().into_value(),
            Constant::Foreign(declaration) => function_value(declaration),
            Constant::Computed(code) => call(*code, []),
        }
    }
}

/// What compiled code finds by number.
#[derive(Default)]
pub struct Tables {
    pub constants: Vec<Constant>,
    pub methods: Methods,
}

/// The code of each trait method for each type that implements the trait.
#[derive(Default)]
pub struct Methods {
    /// By the type, and then by the number of the method. 0 is a method that the type does not have.
    rows: Vec<Vec<usize>>,
}

impl FromIterator<((TypeId, u32), usize)> for Methods {
    fn from_iter<T: IntoIterator<Item = ((TypeId, u32), usize)>>(all: T) -> Self {
        let mut rows: Vec<Vec<usize>> = Vec::new();
        for ((ty, method), code) in all {
            let (ty, method) = (ty.0 as usize, method as usize);
            rows.resize_with(rows.len().max(ty + 1), Vec::new);
            let row = &mut rows[ty];
            row.resize(row.len().max(method + 1), 0);
            row[method] = code;
        }
        Self { rows }
    }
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
    let code = tables().methods.rows[ty.0 as usize][method as usize];
    assert!(code != 0, "the type checker found the implementation");
    code
}

pub(crate) fn constant(index: usize) -> u64 {
    let word = tables().constants[index].value().into_word();
    // SAFETY: `run` made the table with one word for each constant, for this thread only.
    unsafe { *(*THREAD.get()).constants.add(index) = word };
    word
}

pub(crate) const STACK_IS_FULL: &str = "the stack is full; the recursion is too deep";

/// What a panic carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panic {
    pub message: String,
    /// The calls that led to the panic, as text.
    pub trace: String,
    /// The condition after `requires` is false.
    pub is_requires: bool,
}

impl Panic {
    pub fn print(&self) {
        // On the screen of a full-screen program, the report would disappear with the program.
        crate::terminal::close();
        crate::native::write_error(format!("panic: {}\n{}", self.message, self.trace).as_bytes());
    }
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

type Owner = Box<dyn Fn(usize, &mut dyn FnMut(i32)) + Send + Sync>;
static OWNER: OnceLock<Owner> = OnceLock::new();

/// Sets the function that gives the slots that own a value in the frame of a call, as offsets from
/// `rbp`. It gets the address after the call. Call it once, before the program starts.
pub fn set_owner(owner: Owner) {
    assert!(OWNER.set(owner).is_ok(), "the owner of values is already set");
}

/// The unwinder calls this for each frame of compiled code that a panic leaves. It frees the values
/// of the frame. The newer frames are already gone.
///
/// # Safety
///
/// `context` comes from the unwinder, for a frame of compiled code.
pub unsafe extern "C" fn free_frame(
    _version: i32,
    actions: i32,
    _class: u64,
    _exception: *mut c_void,
    context: *mut c_void,
) -> i32 {
    const CLEANUP: i32 = 2;
    const CONTINUE: i32 = 8;
    if actions & CLEANUP != 0
        && let Some(owner) = OWNER.get()
    {
        // SAFETY: the unwinder gives a valid context. The compiler lists only slots that own a
        // value during this call, and the frame ends without another use of them.
        unsafe {
            let base = _Unwind_GetGR(context, RBP);
            owner(_Unwind_GetIP(context), &mut |offset| {
                let slot = base.wrapping_add_signed(offset as isize) as *const u64;
                drop(Value::from_word(slot.read()));
            });
        }
    }
    CONTINUE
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

/// Enough for the newest calls of the program and frames of libraries between them.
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

unsafe extern "C" {
    /// The linker puts these at the start of this executable and at the end of its code.
    static __executable_start: u8;
    static etext: u8;
}

/// Whether the address is in the code of the runtime. The loader puts compiled code elsewhere.
fn is_runtime(address: usize) -> bool {
    ((&raw const __executable_start).addr()..(&raw const etext).addr()).contains(&address)
}

/// The newest frames of this thread outside the runtime, the newest first.
fn frames() -> Vec<Frame> {
    extern "C-unwind" fn visit(context: *mut c_void, data: *mut c_void) -> i32 {
        // SAFETY: `data` is the list below, and the unwinder gives a valid context.
        let (frames, frame) = unsafe {
            let base = _Unwind_GetGR(context, RBP);
            (&mut *data.cast::<Vec<Frame>>(), Frame { address: _Unwind_GetIP(context), base })
        };
        if !is_runtime(frame.address) {
            frames.push(frame);
        }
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
        "2:",
        "sub rdx, 1",
        "jb 3f",
        "mov rcx, [rsi + rdx*8]",
        "mov [rsp + rdx*8], rcx",
        "jmp 2b",
        "3:",
        "call rax",
        "mov r15, [rbp - 8]",
        "leave",
        ".cfi_def_cfa rsp, 8",
        "ret",
        ".cfi_endproc",
    )
}

/// Calls compiled code, which takes the arguments. The thread must be running a program.
pub fn call<const N: usize>(code: usize, args: [Value; N]) -> Value {
    call_words(code, &args.map(Value::into_word))
}

/// As `call`, for a number of arguments that only the running program knows.
pub fn call_with(code: usize, args: Vec<Value>) -> Value {
    let words: Vec<u64> = args.into_iter().map(Value::into_word).collect();
    call_words(code, &words)
}

/// As `call_with`, where the function can change the arguments that are marked. Their last values
/// are dropped. After a panic they are not, because a change can be half done.
pub fn call_changing(code: usize, args: Vec<(Value, bool)>) -> Value {
    let (mut places, changes): (Vec<u64>, Vec<bool>) =
        args.into_iter().map(|(value, changes)| (value.into_word(), changes)).unzip();
    let start = places.as_mut_ptr();
    let word = |(index, changes): (usize, &bool)| {
        // SAFETY: both lists have the same length.
        let place = unsafe { start.add(index) };
        // SAFETY: the word was just written.
        if *changes { place.expose_provenance() as u64 } else { unsafe { *place } }
    };
    let words: Vec<u64> = changes.iter().enumerate().map(word).collect();
    let result = call_words(code, &words);
    for index in changes.iter().enumerate().filter_map(|(index, changes)| changes.then_some(index))
    {
        // SAFETY: a function that returns leaves an owned value in each place.
        drop(unsafe { Value::from_word(*start.add(index)) });
    }
    result
}

/// Calls compiled code, which takes the values in `words`.
fn call_words(code: usize, words: &[u64]) -> Value {
    let thread = THREAD.get();
    assert!(!thread.is_null(), "compiled code runs only inside `run`");
    // SAFETY: the compiler gives only addresses of its functions, with the right number of
    // arguments, and the words are owned.
    unsafe { Value::from_word(enter(code, words.as_ptr(), words.len(), thread)) }
}

/// Calls a function value, which gets itself as its last argument.
pub fn call_value<const N: usize>(function: &Value, args: [Value; N]) -> Value {
    let Some(Data::Closure { code, .. }) = function.data() else {
        unreachable!("the type checker allows only a function here")
    };
    let mut words = [0; 3];
    for (word, value) in words.iter_mut().zip(args.into_iter().chain([function.clone()])) {
        *word = value.into_word();
    }
    call_words(*code, &words[..=N])
}

/// Ends the task when the stack is almost full. Functions that follow a value of any depth call this
/// at each level, as compiled code does.
pub(crate) fn check_stack() {
    let thread = THREAD.get();
    let here = std::ptr::from_ref(&thread).addr();
    // SAFETY: a thread that is set lives until `run` ends.
    if !thread.is_null() && here < unsafe { (*thread).stack_limit } {
        panic(STACK_IS_FULL);
    }
}

/// Runs compiled code with the actual lower bound of the current thread's stack.
pub fn run<T>(work: impl FnOnce() -> T) -> T {
    let _state = ThreadState::enter(stack_end());
    work()
}

/// The state of a thread that is prepared for compiled code. The end restores the outer state and
/// frees the memory of this one, also after a panic.
struct ThreadState {
    outer: *const Thread,
    thread: *mut Thread,
    constants: *mut [u64],
}

impl ThreadState {
    /// `stack_end` is the lowest address of the stack.
    fn enter(stack_end: usize) -> Self {
        let constants = Box::into_raw(vec![0u64; tables().constants.len()].into_boxed_slice());
        let thread = Box::into_raw(Box::new(Thread {
            stack_limit: stack_end + RESERVE,
            constants: constants.cast(),
            entries: Entry::addresses(),
        }));
        Self { outer: THREAD.replace(thread), thread, constants }
    }
}

impl Drop for ThreadState {
    fn drop(&mut self) {
        THREAD.set(self.outer);
        // SAFETY: both come from `enter`, and compiled code no longer runs. The table owns each
        // constant that it holds.
        unsafe {
            let constants = Box::from_raw(self.constants);
            for word in constants.iter().filter(|word| **word != 0) {
                drop(Value::from_word(*word));
            }
            drop(Box::from_raw(self.thread));
        }
        crate::reflect::clear_known();
        crate::value::give_back_spares();
    }
}

/// Runs `work` on a thread that belongs to another program. The first call prepares the thread, and
/// its state stays until the thread ends.
pub fn run_as_guest<T>(work: impl FnOnce() -> T) -> T {
    thread_local! {
        static STATE: ThreadState = {
            // The stores that the end of the state needs must live longer, so they come first.
            crate::reflect::clear_known();
            crate::value::prepare_free();
            ThreadState::enter(stack_end())
        };
    }
    STATE.with(|_| work())
}

/// The lowest address of the stack of this thread.
fn stack_end() -> usize {
    // SAFETY: the calls fill the values that they get, and the attributes are freed once.
    unsafe {
        let mut attributes = std::mem::zeroed();
        let error = libc::pthread_getattr_np(libc::pthread_self(), &raw mut attributes);
        assert_eq!(error, 0, "the system does not tell the stack of this thread");
        let (mut start, mut size) = (std::ptr::null_mut(), 0);
        libc::pthread_attr_getstack(&raw const attributes, &raw mut start, &raw mut size);
        libc::pthread_attr_destroy(&raw mut attributes);
        start.addr()
    }
}
