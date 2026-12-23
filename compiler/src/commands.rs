pub mod build;
pub mod check;
pub mod eval;
pub mod fmt;
pub mod run;
pub mod test;

use osso::analysis::{Analysis, analyze};
use osso::bindings::Bindings;
use osso::diagnostic::Diagnostic;
use osso::image::Image;
use osso::link;
use osso::load::{self, Outcome};
use osso::program::{ModuleId, Program, Source};
use osso::project::Project;
use osso::standard;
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

/// Parses the files of a project with the modules of `std` that they need.
fn parse(mut sources: Vec<Source>) -> Program {
    standard::add_needed(&mut sources);
    Program::parse(sources)
}

/// A program that is ready to run.
struct Compiled {
    image: Image,
    bindings: Bindings,
}

/// Compiles a program that starts with `main` of a module. Prints the problems.
fn compile(project: Project) -> Result<Compiled, ExitCode> {
    let name = project.name.clone();
    let (program, analysis, bindings) = analyze_project(project)?;
    let image = link::build(&program, &analysis, &name).map_err(fail)?;
    Ok(Compiled { image, bindings })
}

/// Checks the sources of a project. Prints the problems.
fn analyze_project(project: Project) -> Result<(Program, Analysis, Bindings), ExitCode> {
    let bindings = Bindings::of_project(&project).map_err(fail)?;
    let program = parse(project.sources);
    match analyze(&program, &bindings.interfaces()) {
        Ok(analysis) => Ok((program, analysis, bindings)),
        Err(errors) => {
            report(&program, &errors);
            Err(ExitCode::from(FAILURE))
        }
    }
}

fn fail(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::from(FAILURE)
}

/// Compiles and runs a program, and gives its exit code.
fn execute(project: Project, args: &[&str]) -> ExitCode {
    let args = args.iter().map(|arg| arg.to_string()).collect();
    match compile(project) {
        Ok(compiled) => exit_code(load::run(compiled.image, &compiled.bindings.libraries, args)),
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
