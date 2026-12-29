mod commands;

use osso::image::THIS_PROGRAM;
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
  doc <name>                show standard declarations, e.g. `doc bytes` or `doc std::fs`
  check [--json] [path]     report the errors of a file or project; --json prints one per line
  fmt [--check] [path...]   format files; the default path is the current directory
  --version                 print the version";

/// The compiler makes many small objects in many threads, where the allocator of the system waits for
/// the kernel.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Wrong usage, unreadable files and compile errors.
const FAILURE: u8 = 2;

fn main() -> ExitCode {
    // A program that `osso build` wrote is this command with an image at its end.
    let args = std::env::args_os().skip(1).collect();
    match osso::image::attached(Path::new(THIS_PROGRAM)) {
        Ok(None) => command(args),
        Ok(Some(image)) => with_stack(|| commands::exit_code(osso::load::run_stored(image, args))),
        Err(error) => {
            eprintln!("error: the program cannot read itself: {error}");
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
                eprintln!(
                    "error: the system cannot start the main thread: {error}\nhelp: check the address \
                     space limit `ulimit -v`; the main stack reserves {} MiB",
                    STACK >> 20
                );
                ExitCode::from(101)
            }
        }
    })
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
            eprintln!("error: the argument {} is not UTF-8", arg.display());
            return ExitCode::from(FAILURE);
        };
        words.push(word);
    }
    dispatch(&words, program_args)
}

fn dispatch(args: &[&str], program_args: Vec<OsString>) -> ExitCode {
    let run: fn(&[&str]) -> ExitCode = match args {
        ["run", "--help" | "-h"] => return help(),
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
            println!("osso {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        [] => {
            eprintln!("{USAGE}");
            return ExitCode::from(FAILURE);
        }
        [word, ..] => {
            let is_program = word.ends_with(".osl");
            let form =
                if is_program { format!("; write `osso run {word}`") } else { String::new() };
            eprintln!("error: there is no command `{word}`{form}\n\n{USAGE}");
            return ExitCode::from(FAILURE);
        }
    };
    match &args[1..] {
        ["--help" | "-h"] => help(),
        rest => with_stack(|| run(rest)),
    }
}

fn help() -> ExitCode {
    println!("{USAGE}");
    ExitCode::SUCCESS
}
