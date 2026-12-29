mod commands;

use osso::image::THIS_PROGRAM;
use osso_runtime::task::STACK;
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
    let args: Vec<String> = match std::env::args_os().skip(1).map(|arg| arg.into_string()).collect()
    {
        Ok(args) => args,
        Err(arg) => {
            eprintln!("error: the argument {} is not UTF-8", arg.display());
            return ExitCode::from(FAILURE);
        }
    };
    match osso::image::attached(Path::new(THIS_PROGRAM)) {
        Ok(None) => command(&args),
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

fn command(args: &[String]) -> ExitCode {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["help" | "--help" | "-h"]
        | ["run" | "build" | "test" | "prove" | "eval" | "check" | "fmt", "--help" | "-h"] => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        ["run", ref rest @ ..] => with_stack(|| commands::run::run(rest)),
        ["build", ref rest @ ..] => with_stack(|| commands::build::run(rest)),
        ["test", ref rest @ ..] => with_stack(|| commands::test::run(rest)),
        ["prove", ref rest @ ..] => with_stack(|| commands::prove::run(rest)),
        ["eval", ref rest @ ..] => with_stack(|| commands::eval::run(rest)),
        ["check", ref rest @ ..] => with_stack(|| commands::check::run(rest)),
        ["fmt", ref rest @ ..] => with_stack(|| commands::fmt::run(rest)),
        ["version" | "--version" | "-V"] => {
            println!("osso {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        [] => {
            eprintln!("{USAGE}");
            ExitCode::from(FAILURE)
        }
        [word, ..] => {
            let is_program = word.ends_with(".osl");
            let form =
                if is_program { format!("; write `osso run {word}`") } else { String::new() };
            eprintln!("error: there is no command `{word}`{form}\n\n{USAGE}");
            ExitCode::from(FAILURE)
        }
    }
}
