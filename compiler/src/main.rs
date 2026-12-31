macro_rules! report_line {
    ($($arg:tt)*) => {
        crate::write_report(format_args!("{}\n", format_args!($($arg)*)))
    };
}

mod commands;

use osso::image::THIS_PROGRAM;
use osso_runtime::native::report_error;
use osso_runtime::task::STACK;
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "\
usage: osso <command>

  run [path] [-- <args>]    compile a file or project in memory and run it
  build [path] [-o <file>]  write an executable; a project puts it in .osso/dev/
                            `--library` writes a shared library for a Rust program
  test [path] [--only <text>] [--limit <seconds>]
                            run the tests that changed since they passed
                            `--release` makes `build` and `test` use LLVM
  prove <function> [path]   prove the contract of a function; `--all` takes every contract
  eval '<expression>'       print the value of an expression
  doc <name>                show standard declarations, e.g. `doc bytes::get` or `doc std::fs`
  check [--json] [path]     report the errors of a file or project; --json prints one per line
  fmt [--check] [path...]   format files; the default path is the current directory
  --version                 print the version

Use `osso <command> --help` for options and examples.";

/// The compiler makes many small objects in many threads, where the allocator of the system waits for
/// the kernel.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

// Rust allocates before main. A 1 GiB first arena can leave no room for the 256 MiB stack.
// SAFETY: this ELF entry points to a no-argument initializer that does not unwind.
#[used]
#[unsafe(link_section = ".init_array")]
static ARENA_SIZE: extern "C" fn() = {
    extern "C" fn set_arena_size() {
        // SAFETY: the option takes a size in KiB. An explicit environment setting wins.
        unsafe {
            mimalloc::sys::mi_option_set_default(mimalloc::sys::mi_option_arena_reserve, 64 * 1024)
        }
    }
    set_arena_size
};

/// Wrong usage, unreadable files and compile errors.
const FAILURE: u8 = 2;

fn main() -> ExitCode {
    // A program that `osso build` wrote is this command with an image at its end.
    let args = std::env::args_os().skip(1).collect();
    match osso::image::attached(Path::new(THIS_PROGRAM)) {
        Ok(None) => command(args),
        Ok(Some(image)) => with_stack(|| commands::exit_code(osso::load::run_stored(image, args))),
        Err(error) => {
            report_error(format_args!("error: the program cannot read itself: {error}"));
            ExitCode::from(FAILURE)
        }
    }
}

fn with_stack(run: impl FnOnce() -> ExitCode + Send) -> ExitCode {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().name("main".into()).stack_size(STACK);
        match thread.spawn_scoped(scope, run) {
            Ok(main) => main.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            Err(error) => {
                report_error(format_args!(
                    "error: the system cannot start the main thread: {error}\nhelp: check the address \
                     space limit `ulimit -v`; the main stack reserves {} MiB",
                    STACK >> 20
                ));
                ExitCode::from(101)
            }
        }
    })
}

fn write_report(message: std::fmt::Arguments<'_>) {
    write_output(|out| out.write_fmt(message));
}

/// A reader can stop early without changing a test, proof or check result.
fn write_output(write: impl FnOnce(&mut dyn std::io::Write) -> std::io::Result<()>) {
    use std::io::{ErrorKind, Write};
    let mut out = std::io::stdout().lock();
    if let Err(error) = write(&mut out).and_then(|()| out.flush())
        && error.kind() != ErrorKind::BrokenPipe
    {
        report_error(format_args!("error: cannot write to standard output: {error}"));
        std::process::exit(FAILURE.into());
    }
}

fn command(mut args: Vec<OsString>) -> ExitCode {
    let mut program_args = Vec::new();
    if args.first().is_some_and(|name| name == "run")
        && let Some(end) = args.iter().position(|arg| arg == "--")
    {
        program_args = args.split_off(end + 1);
    }
    let mut words = Vec::with_capacity(args.len());
    for arg in &args {
        let Some(word) = arg.to_str() else {
            report_error(format_args!("error: the argument {} is not UTF-8", arg.display()));
            return ExitCode::from(FAILURE);
        };
        words.push(word);
    }
    dispatch(&words, program_args)
}

fn dispatch(args: &[&str], program_args: Vec<OsString>) -> ExitCode {
    if let [command, "--help" | "-h"] = args
        && let Some((usage, details)) = command_help(command)
    {
        report_line!("usage: osso {usage}\n\n{details}");
        return ExitCode::SUCCESS;
    }
    let run: fn(&[&str]) -> ExitCode = match args {
        ["run", rest @ ..] => return with_stack(|| commands::run::run(rest, program_args)),
        ["build", ..] => commands::build::run,
        ["test", ..] => commands::test::run,
        ["prove", ..] => commands::prove::run,
        ["eval", ..] => commands::eval::run,
        ["doc", ..] => commands::doc,
        ["check", ..] => commands::check::run,
        ["fmt", ..] => commands::fmt::run,
        ["help" | "--help" | "-h"] => return help(),
        ["version" | "--version" | "-V"] => {
            report_line!("osso {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        [] => {
            report_error(USAGE);
            return ExitCode::from(FAILURE);
        }
        [word, ..] => {
            let is_program = word.ends_with(".osl");
            let form =
                if is_program { format!("; write `osso run {word}`") } else { String::new() };
            report_error(format_args!("error: there is no command `{word}`{form}\n\n{USAGE}"));
            return ExitCode::from(FAILURE);
        }
    };
    with_stack(|| run(&args[1..]))
}

fn command_help(command: &str) -> Option<(&'static str, &'static str)> {
    Some(match command {
        "run" => (
            commands::run::USAGE,
            "Compile in memory and run a dev build. Use `osso build --release` for optimized code.
  --    Pass all following arguments to the program, including options.

Example: osso run main.osl -- --help",
        ),
        "build" => (
            commands::build::USAGE,
            "Write a program and print its path. Project builds go in .osso/dev or .osso/release.
  -o <file>    Write to this path instead.
  --library    Write a shared library with a C interface instead of an executable.
  --release    Optimize with LLVM. Skip contracts unless you also give --contracts.

Example: osso build --release -o app",
        ),
        "test" => (
            commands::test::USAGE,
            "Run tests and generated contract checks. Reuse unchanged passes when possible.
  --only <text>      Select tests whose module or name contains this text.
  --limit <seconds>  Set a positive time limit for each test. The default is 60 seconds.
  --counts           Show accepted input counts for generated checks that ran and passed.
  --release          Optimize with LLVM. Add --contracts to include contract checks.

Example: osso test --only 'empty list' --limit 5",
        ),
        "prove" => (
            commands::prove::USAGE,
            "Check one function's contracts by name or module::name.
  --all    Check every contract instead of naming one function.

Exit 1 means disproved. Exit 3 means unknown, not proved.
Example: osso prove --all main.osl",
        ),
        "eval" => (
            commands::eval::USAGE,
            "Evaluate one expression and print its value. Quote it as one shell argument.

Example: osso eval '1 / 3 + 2 / 3'",
        ),
        "doc" => (
            commands::DOC_USAGE,
            "Show a standard module, a public declaration or one method with its comments.
For a method, use Type::method or std::module::Type::method.
No project is needed.

Examples: osso doc bytes
          osso doc std::fs
          osso doc std::io::Input
          osso doc str::next_char_boundary
          osso doc std::io::Input::read_record",
        ),
        "check" => (
            commands::check::USAGE,
            "Check the program and its tests without writing an executable.
  --json    Print one JSON object per diagnostic with byte offsets and available fixes.

Example: osso check --json main.osl",
        ),
        "fmt" => (
            "fmt [--check] [path...]",
            "Format files and update imports. Without a path, use the current directory.
Refuse edits to files with multiple hard links.
  --check    List files that need formatting without writing them. Exit 1 if any need changes.

Example: osso fmt --check src",
        ),
        _ => return None,
    })
}

fn help() -> ExitCode {
    report_line!("{USAGE}");
    ExitCode::SUCCESS
}
