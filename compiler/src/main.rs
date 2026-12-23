mod commands;

use std::process::ExitCode;

const USAGE: &str = "\
usage: osso <command>

  run [path]                compile a file or project in memory and run it
  build [path] [-o <file>]  write an executable; a project puts it in .osso/dev/
  eval '<expression>'       print the value of an expression
  check [--json] [path]     report the errors of a file or project; --json prints one per line
  fmt [--check] [path...]   format files; the default path is the current directory";

/// Wrong usage, unreadable files and compile errors.
const FAILURE: u8 = 2;

fn main() -> ExitCode {
    // A program that `osso build` wrote is this command with an image at its end.
    match osso::image::attached() {
        Ok(None) => command(),
        Ok(Some(image)) => commands::exit_code(osso::load::run_stored(image)),
        Err(error) => {
            eprintln!("error: the program cannot read itself: {error}");
            ExitCode::from(FAILURE)
        }
    }
}

fn command() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["run", ref rest @ ..] => commands::run::run(rest),
        ["build", ref rest @ ..] => commands::build::run(rest),
        ["eval", ref rest @ ..] => commands::eval::run(rest),
        ["check", ref rest @ ..] => commands::check::run(rest),
        ["fmt", ref rest @ ..] => commands::fmt::run(rest),
        ["help" | "--help" | "-h"] => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(FAILURE)
        }
    }
}
