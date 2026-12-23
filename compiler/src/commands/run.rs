use super::execute;
use crate::FAILURE;
use osso::program::Program;
use osso::project::load;
use std::path::Path;
use std::process::ExitCode;

pub fn run(args: &[&str]) -> ExitCode {
    let path = match args {
        [] => ".",
        [path] => path,
        _ => {
            eprintln!("usage: osso run [file or project]");
            return ExitCode::from(FAILURE);
        }
    };
    match load(Path::new(path)) {
        Ok(project) => execute(&Program::parse(project.sources), &project.name),
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::from(FAILURE)
        }
    }
}
