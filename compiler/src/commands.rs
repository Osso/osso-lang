pub mod build;
pub mod check;
pub mod eval;
pub mod fmt;
pub mod run;

use osso::analysis::{Analysis, analyze};
use osso::diagnostic::Diagnostic;
use osso::image::Image;
use osso::link;
use osso::load::{self, Outcome};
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

/// Compiles a program that starts with `main` of a module. Prints the problems.
fn compile(program: &Program, name: &str) -> Result<Image, ExitCode> {
    let analysis: Analysis = analyze(program).map_err(|errors| {
        report(program, &errors);
        ExitCode::from(FAILURE)
    })?;
    link::build(program, &analysis, name).map_err(fail)
}

fn fail(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::from(FAILURE)
}

/// Compiles and runs a program, and gives its exit code.
fn execute(program: &Program, name: &str) -> ExitCode {
    match compile(program, name) {
        Ok(image) => exit_code(load::run(image)),
        Err(code) => code,
    }
}

/// Reports how a program ended.
pub fn exit_code(outcome: Result<Outcome, String>) -> ExitCode {
    match outcome {
        Ok(Outcome::Done) => ExitCode::SUCCESS,
        Ok(Outcome::Failed(error)) => {
            eprintln!("error: {error}");
            ExitCode::from(1)
        }
        Ok(Outcome::Panicked(panic)) => {
            eprint!("panic: {}\n{}", panic.message, panic.trace);
            ExitCode::from(PANIC)
        }
        Err(message) => fail(message),
    }
}
