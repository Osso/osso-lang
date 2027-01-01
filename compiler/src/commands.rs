pub mod build;
pub mod check;
pub mod eval;
pub mod fmt;
pub mod prove;
pub mod run;
pub mod test;

use foldhash::HashMap;
use osso::analysis::{Analysis, analyze};
use osso::bindings::Bindings;
use osso::diagnostic::Diagnostic;
use osso::image::Image;
use osso::link::{self, LibraryError, Mode};
use osso::load::{self, Outcome};
use osso::program::{ModuleId, Program, Source};
use osso::project::{MANIFEST, Project};
use osso::span::Lines;
use osso::standard;
use osso_runtime::native::report_error;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::FAILURE;

/// A panic in the program, as in Rust.
const PANIC: u8 = 101;

/// Prints the errors for people, and their number. A missing name is one error in each module, also
/// when the module uses it many times.
fn report(program: &Program, errors: &[(ModuleId, Diagnostic)]) {
    let mut first = HashMap::default();
    let mut groups: Vec<(ModuleId, &Diagnostic, usize)> = Vec::new();
    for (module, error) in errors {
        if matches!(error.code, "E0300" | "E0400") {
            let key = (*module, error.code, &error.message);
            let index = *first.entry(key).or_insert(groups.len());
            if let Some((_, _, more)) = groups.get_mut(index) {
                *more += 1;
                continue;
            }
        }
        groups.push((*module, error, 0));
    }
    let mut files = HashMap::default();
    let shown = groups.len();
    for (module, error, more) in groups {
        let source = &program.module(module).source;
        let lines = files.entry(module).or_insert_with(|| Lines::new(&source.text));
        let text = error.render_lines(&source.file.to_string_lossy(), lines);
        match more {
            0 => report_error(text),
            1 => report_error(format_args!(
                "{text}note: 1 more place in this file has the same error\n"
            )),
            more => report_error(format_args!(
                "{text}note: {more} more places in this file have the same error\n"
            )),
        }
    }
    report_error(format_args!("{shown} error{}", if shown == 1 { "" } else { "s" }));
}

pub const DOC_USAGE: &str = "doc <name>";

pub fn doc(args: &[&str]) -> ExitCode {
    let [name] = args else {
        return wrong_use("expected one standard module or declaration name", DOC_USAGE);
    };
    let Some(text) = osso::format::standard_declarations(name) else {
        return wrong_use(
            &format!("no declaration for `{name}`; try `bytes` or `std::fs`"),
            DOC_USAGE,
        );
    };
    crate::write_report(format_args!("{text}"));
    ExitCode::SUCCESS
}

/// Reports wrong arguments with the form of the command.
fn wrong_use(problem: &str, usage: &str) -> ExitCode {
    report_error(format_args!("error: {problem}\nusage: osso {usage}"));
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
fn take_mode(args: &mut Vec<&str>) -> Mode {
    let has = |option| args.contains(&option);
    let mode = match has("--release") {
        true => Mode::Release { contracts: has("--contracts") },
        false => Mode::Dev,
    };
    if mode != Mode::Dev {
        args.retain(|arg| !matches!(*arg, "--release" | "--contracts"));
    }
    mode
}

/// Parses the files of a project with the modules of `std` that they need.
fn parse(mut sources: Vec<Source>) -> Program {
    standard::add_needed(&mut sources);
    Program::parse(sources)
}

fn project_inputs(project: &Project) -> Vec<PathBuf> {
    let mut inputs: Vec<_> =
        project.sources.iter().chain(&project.tests).map(|source| source.file.clone()).collect();
    inputs.extend(project.root.as_ref().map(|root| root.join(MANIFEST)));
    inputs
}

/// Resolve after creating the parent: even `new/../main.osl` can name an input.
fn check_output(output: &Path, inputs: &[PathBuf], help: &str) -> std::io::Result<()> {
    let destination = match output.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for input in inputs {
        if input.canonicalize()? == destination {
            return Err(std::io::Error::other(format!(
                "{} is an input of this build; {help}",
                input.display()
            )));
        }
    }
    Ok(())
}

/// A program that is ready to run.
struct Compiled {
    included: std::collections::BTreeSet<std::path::PathBuf>,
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
    let (program, mut analysis) = (ManuallyDrop::new(program), ManuallyDrop::new(analysis));
    let image = link::build(&program, &analysis, &name, mode).map_err(fail)?;
    Ok(Compiled { image, bindings, included: std::mem::take(&mut analysis.included) })
}

/// As `compile`, for the public functions of the main module.
fn compile_library(project: Project, mode: Mode) -> Result<Compiled, ExitCode> {
    let name = project.name.clone();
    let (program, analysis, bindings) = analyze_project(project)?;
    match link::build_library(&program, &analysis, &name, mode) {
        Ok(image) => Ok(Compiled { image, bindings, included: analysis.included }),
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
    report_error(format_args!("error: {message}"));
    ExitCode::from(FAILURE)
}

/// Compiles and runs a program, and gives its exit code.
fn execute(project: Project, args: Vec<std::ffi::OsString>) -> ExitCode {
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
            report_error(format_args!("error: {error}"));
            ExitCode::from(1)
        }
        Ok(Outcome::Panicked(panic)) => {
            panic.print();
            ExitCode::from(PANIC)
        }
        Err(message) => fail(message),
    }
}
