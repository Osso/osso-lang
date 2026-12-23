use super::{compile, fail};
use crate::FAILURE;
use osso::image::write_executable;
use osso::program::Program;
use osso::project::{ARTIFACTS, Project, load};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

pub fn run(args: &[&str]) -> ExitCode {
    let (path, output) = match args {
        [] => (".", None),
        ["-o", output] => (".", Some(output)),
        [path] => (*path, None),
        [path, "-o", output] => (*path, Some(output)),
        _ => {
            eprintln!("usage: osso build [file or project] [-o <file>]");
            return ExitCode::from(FAILURE);
        }
    };
    let project = match load(Path::new(path)) {
        Ok(project) => project,
        Err(message) => return fail(message),
    };
    let output = output.map_or_else(|| default_output(&project), PathBuf::from);
    let image = match compile(&Program::parse(project.sources), &project.name) {
        Ok(image) => image,
        Err(code) => return code,
    };
    let directory = output.parent().filter(|directory| !directory.as_os_str().is_empty());
    let written = directory
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| write_executable(&image, &output));
    match written {
        Ok(()) => {
            println!("{}", output.display());
            ExitCode::SUCCESS
        }
        Err(error) => fail(format!("{}: {error}", output.display())),
    }
}

/// The artifact directory of the project, or the current directory for a single file.
fn default_output(project: &Project) -> PathBuf {
    match &project.root {
        Some(root) => root.join(ARTIFACTS).join("dev").join(&project.name),
        None => PathBuf::from(&project.name),
    }
}
