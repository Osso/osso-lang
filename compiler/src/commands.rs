pub mod check;
pub mod eval;
pub mod fmt;
pub mod run;

use osso::analysis::{Analysis, analyze};
use osso::diagnostic::Diagnostic;
use osso::load::{Outcome, run as run_program};
use osso::program::{ModuleId, Program};
use std::process::ExitCode;

use crate::FAILURE;

/// A panic in the program, as in Rust.
const PANIC: u8 = 101;

/// Prints the errors for people, and their number.
fn report(program: &Program, errors: &[(ModuleId, Diagnostic)]) {
    for (module, error) in errors {
        let source = &program.module(*module).source;
        eprintln!("{}", error.render(&source.file, &source.text));
    }
    eprintln!("{} error{}", errors.len(), if errors.len() == 1 { "" } else { "s" });
}

/// Compiles and runs `main` of a module, and gives the exit code of the program.
fn execute(program: &Program, name: &str) -> ExitCode {
    let analysis: Analysis = match analyze(program) {
        Ok(analysis) => analysis,
        Err(errors) => {
            report(program, &errors);
            return ExitCode::from(FAILURE);
        }
    };
    match run_program(program, &analysis, name) {
        Ok(Outcome::Done) => ExitCode::SUCCESS,
        Ok(Outcome::Failed(error)) => {
            eprintln!("error: {error}");
            ExitCode::from(1)
        }
        Ok(Outcome::Panicked(panic)) => {
            eprint!("panic: {}\n{}", panic.message, panic.trace);
            ExitCode::from(PANIC)
        }
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(FAILURE)
        }
    }
}
