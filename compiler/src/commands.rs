pub mod build;
pub mod check;
pub mod eval;
pub mod fmt;
pub mod prove;
pub mod run;
pub mod test;

use osso::analysis::{Analysis, analyze};
use osso::bindings::Bindings;
use osso::diagnostic::Diagnostic;
use osso::image::Image;
use osso::link::{self, LibraryError, Mode};
use osso::load::{self, Outcome};
use osso::program::{ModuleId, Program, Source};
use osso::project::Project;
use osso::standard;
use std::mem::ManuallyDrop;
use std::process::ExitCode;

use crate::FAILURE;

/// A panic in the program, as in Rust.
const PANIC: u8 = 101;

/// Prints the errors for people, and their number. A missing name is one error in each module, also
/// when the module uses it many times.
fn report(program: &Program, errors: &[(ModuleId, Diagnostic)]) {
    let is_same = |(module, error): &(ModuleId, Diagnostic), other: &(ModuleId, Diagnostic)| {
        matches!(error.code, "E0300" | "E0400")
            && (*module, error.code, &error.message) == (other.0, other.1.code, &other.1.message)
    };
    let mut shown = 0;
    for (index, found) in errors.iter().enumerate() {
        if errors[..index].iter().any(|before| is_same(before, found)) {
            continue;
        }
        shown += 1;
        let (module, error) = found;
        let source = &program.module(*module).source;
        let text = error.render(&source.file, &source.text);
        match errors[index + 1..].iter().filter(|other| is_same(found, other)).count() {
            0 => eprintln!("{text}"),
            1 => eprintln!("{text}note: 1 more place in this file has the same error\n"),
            more => eprintln!("{text}note: {more} more places in this file have the same error\n"),
        }
    }
    eprintln!("{shown} error{}", if shown == 1 { "" } else { "s" });
}

pub fn doc(args: &[&str]) -> ExitCode {
    let [name] = args else {
        return wrong_use("expected one prelude name or standard module", "doc <name>");
    };
    let Some(text) = osso::format::standard_declarations(name) else {
        return wrong_use(
            &format!("no declaration for `{name}`; try `bytes` or `std::fs`"),
            "doc <name>",
        );
    };
    print!("{text}");
    ExitCode::SUCCESS
}

/// Reports wrong arguments with the form of the command.
fn wrong_use(problem: &str, usage: &str) -> ExitCode {
    eprintln!("error: {problem}\nusage: osso {usage}");
    ExitCode::from(FAILURE)
}

/// The file or project in the arguments that are left, or the current directory.
fn one_path<'a>(args: &[&'a str], usage: &str) -> Result<&'a str, ExitCode> {
    if let Some(option) = args.iter().find(|arg| arg.starts_with('-')) {
        return Err(wrong_use(&format!("there is no option `{option}`"), usage));
    }
    match args[..] {
        [] => Ok("."),
        [path] => Ok(path),
        [_, second, ..] => {
            let problem = format!("only one file or project is possible, found also `{second}`");
            Err(wrong_use(&problem, usage))
        }
    }
}

/// Takes `--release` and `--contracts` out of the arguments.
fn take_mode<'a>(args: &[&'a str]) -> (Mode, Vec<&'a str>) {
    let has = |option| args.contains(&option);
    let mode = match has("--release") {
        true => Mode::Release { contracts: has("--contracts") },
        false => Mode::Dev,
    };
    let is_mode = |arg: &str| arg == "--release" || arg == "--contracts" && mode != Mode::Dev;
    (mode, args.iter().copied().filter(|arg| !is_mode(arg)).collect())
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
fn compile(project: Project, mode: Mode) -> Result<Compiled, ExitCode> {
    let name = project.name.clone();
    let (program, analysis, bindings) = analyze_project(project)?;
    if let Some(error) = link::wrong_main(&program, &analysis, &name) {
        report(&program, &[error]);
        return Err(ExitCode::from(FAILURE));
    }
    // Not freed: that is a tenth of the work for a large project, and the process ends with the run.
    let (program, analysis) = (ManuallyDrop::new(program), ManuallyDrop::new(analysis));
    let image = link::build(&program, &analysis, &name, mode).map_err(fail)?;
    Ok(Compiled { image, bindings })
}

/// As `compile`, for the public functions of the main module.
fn compile_library(project: Project, mode: Mode) -> Result<Compiled, ExitCode> {
    let name = project.name.clone();
    let (program, analysis, bindings) = analyze_project(project)?;
    match link::build_library(&program, &analysis, &name, mode) {
        Ok(image) => Ok(Compiled { image, bindings }),
        Err(LibraryError::Program(module, errors)) => {
            let errors: Vec<_> = errors.into_iter().map(|error| (module, error)).collect();
            report(&program, &errors);
            Err(ExitCode::from(FAILURE))
        }
        Err(LibraryError::Other(message)) => Err(fail(message)),
    }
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
    match compile(project, Mode::Dev) {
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
            panic.print();
            ExitCode::from(PANIC)
        }
        Err(message) => fail(message),
    }
}
