use super::{compile, compile_library, fail, one_path, take_mode, wrong_use};
use osso::image::{THIS_PROGRAM, write};
use osso::link::Mode;
use osso::project::{ARTIFACTS, MANIFEST, Project, load_program};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub const USAGE: &str = "build [file or project] [-o <file>] [--library] [--release [--contracts]]";

pub fn run(args: &[&str]) -> ExitCode {
    let mut args = args.to_vec();
    let output = match args.iter().position(|arg| *arg == "-o") {
        Some(at) if at + 1 < args.len() => args.drain(at..at + 2).nth(1),
        Some(_) => return wrong_use("`-o` needs a file", USAGE),
        None => None,
    };
    let mode = take_mode(&mut args);
    let is_library = args.contains(&"--library");
    args.retain(|arg| *arg != "--library");
    let path = match one_path(&args, USAGE) {
        Ok(path) => path,
        Err(code) => return code,
    };
    build(Path::new(path), output, mode, is_library)
}

fn build(path: &Path, output: Option<&str>, mode: Mode, is_library: bool) -> ExitCode {
    let project = match load_program(path) {
        Ok(project) => project,
        Err(message) => return fail(message),
    };
    let output = output.map_or_else(|| default_output(&project, mode, is_library), PathBuf::from);
    let base = match is_library {
        true => match library_base() {
            Ok(base) => base,
            Err(message) => return fail(message),
        },
        false => PathBuf::from(THIS_PROGRAM),
    };
    let mut inputs: Vec<_> =
        project.sources.iter().chain(&project.tests).map(|source| source.file.clone()).collect();
    inputs.extend(project.root.as_ref().map(|root| root.join(MANIFEST)));
    let compiled = match if is_library { compile_library } else { compile }(project, mode) {
        Ok(compiled) => compiled,
        Err(code) => return code,
    };
    inputs.extend(compiled.included);
    inputs.extend(compiled.bindings.inputs);
    let directory = output.parent().filter(|directory| !directory.as_os_str().is_empty());
    let written = directory
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| check_output(&output, &inputs))
        .and_then(|()| write(&base, &compiled.image, compiled.bindings.object.as_deref(), &output));
    match written {
        Ok(()) => {
            crate::write_output(|out| {
                out.write_all(output.as_os_str().as_encoded_bytes())?;
                out.write_all(b"\n")
            });
            ExitCode::SUCCESS
        }
        Err(error) => fail(format!("{}: {error}", output.display())),
    }
}

/// Resolve after creating the parent: even `new/../main.osl` can name an input.
fn check_output(output: &Path, inputs: &[PathBuf]) -> std::io::Result<()> {
    let destination = match output.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for input in inputs {
        if input.canonicalize()? == destination {
            return Err(std::io::Error::other(format!(
                "{} is an input of this build; choose another output with `-o`",
                input.display()
            )));
        }
    }
    Ok(())
}

/// The shared object of the crate `osso-library`, which is beside the command.
fn library_base() -> Result<PathBuf, String> {
    let command = std::env::current_exe().map_err(|error| format!("the command: {error}"))?;
    let base = command.with_file_name("libosso_library.so");
    match base.is_file() {
        true => Ok(base),
        false => Err(format!(
            "{} is missing; `cargo build --release` in the repository of osso makes it, and it must \
             be beside the command",
            base.display()
        )),
    }
}

/// The artifact directory of the project, or the current directory for a single file.
fn default_output(project: &Project, mode: Mode, is_library: bool) -> PathBuf {
    let name = match is_library {
        true => format!("lib{}.so", project.name),
        false => project.name.clone(),
    };
    match &project.root {
        Some(root) => {
            root.join(ARTIFACTS).join(if mode == Mode::Dev { "dev" } else { "release" }).join(name)
        }
        None => PathBuf::from(name),
    }
}
