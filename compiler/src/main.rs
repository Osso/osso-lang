mod commands;

use std::process::ExitCode;

const USAGE: &str = "\
usage: osso <command>

  check [--json] [path]     report the errors of a file or project; --json prints one per line
  fmt [--check] [path...]   format files; the default path is the current directory";

/// Wrong usage, unreadable files and compile errors.
const FAILURE: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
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
