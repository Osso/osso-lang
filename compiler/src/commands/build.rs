use super::{compile, fail, take_mode};
use crate::FAILURE;
use osso::image::write_executable;
use osso::link::Mode;
use osso::project::{ARTIFACTS, Project, load_program};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub fn run(args: &[&str]) -> ExitCode {
    let (mode, mut args) = take_mode(args);
    let output = match args.iter().position(|arg| *arg == "-o") {
        Some(at) if at + 1 < args.len() => args.drain(at..at + 2).nth(1),
        Some(_) => return wrong_use("`-o` needs a file"),
        None => None,
    };
    if let Some(option) = args.iter().find(|arg| arg.starts_with('-')) {
        return wrong_use(&format!("there is no option `{option}`"));
    }
    let path = match args[..] {
        [] => ".",
        [path] => path,
        [_, second, ..] => {
            return wrong_use(&format!(
                "only one file or project is possible, found also `{second}`"
            ));
        }
    };
    let project = match load_program(Path::new(path)) {
        Ok(project) => project,
        Err(message) => return fail(message),
    };
    let output = output.map_or_else(|| default_output(&project, mode), PathBuf::from);
    let compiled = match compile(project, mode) {
        Ok(compiled) => compiled,
        Err(code) => return code,
    };
    let directory = output.parent().filter(|directory| !directory.as_os_str().is_empty());
    let written = directory.map_or(Ok(()), std::fs::create_dir_all).and_then(|()| {
        write_executable(&compiled.image, compiled.bindings.object.as_deref(), &output)
    });
    match written {
        Ok(()) => {
            println!("{}", output.display());
            ExitCode::SUCCESS
        }
        Err(error) => fail(format!("{}: {error}", output.display())),
    }
}

fn wrong_use(problem: &str) -> ExitCode {
    eprintln!(
        "error: {problem}\nusage: osso build [file or project] [-o <file>] [--release [--contracts]]"
    );
    ExitCode::from(FAILURE)
}

/// The artifact directory of the project, or the current directory for a single file.
fn default_output(project: &Project, mode: Mode) -> PathBuf {
    match &project.root {
        Some(root) => root
            .join(ARTIFACTS)
            .join(if mode == Mode::Dev { "dev" } else { "release" })
            .join(&project.name),
        None => PathBuf::from(&project.name),
    }
}
