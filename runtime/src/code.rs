//! The border between Rust and compiled code.
//!
//! A compiled function finds its arguments above its return address, in the caller's outgoing area.
//! Every frame keeps `rbp`, and `r15` points to the `Thread` of the running task. A panic is a Rust
//! panic that unwinds through compiled frames; the values in those frames are not freed.

use crate::value::{Data, Value};
use std::arch::naked_asm;
use std::cell::Cell;

/// Compiled code reads these fields at fixed offsets.
#[repr(C)]
pub struct Thread {
    /// A function whose frame would go below this address panics instead.
    pub stack_limit: usize,
    /// One word for each constant of the program; 0 until its first use on this thread.
    pub constants: *mut u64,
}

/// The stack that Rust functions of the runtime can use below the limit.
const RESERVE: usize = 256 * 1024;

thread_local! {
    static THREAD: Cell<*const Thread> = const { Cell::new(std::ptr::null()) };
}

/// What a panic carries. The report is already complete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panic {
    pub message: String,
}

/// Ends the running task.
pub fn panic(message: impl Into<String>) -> ! {
    std::panic::resume_unwind(Box::new(Panic { message: message.into() }))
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

/// Runs `work` with this thread prepared for compiled code. `constants` is the number of constants
/// of the program, and `stack` the usable size of this thread's stack below this call.
pub fn run<T>(constants: usize, stack: usize, work: impl FnOnce() -> T) -> T {
    let mut words = vec![0u64; constants];
    let here = std::ptr::from_ref(&words).addr();
    let thread = Thread { stack_limit: here - stack + RESERVE, constants: words.as_mut_ptr() };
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
