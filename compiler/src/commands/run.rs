use super::{execute, fail};
use crate::FAILURE;
use osso::project::load_program;
use std::path::Path;
use std::process::ExitCode;

pub fn run(args: &[&str]) -> ExitCode {
    let (path, args) = match args {
        [] => (".", &[][..]),
        ["--", args @ ..] => (".", args),
        [path, "--", args @ ..] => (*path, args),
        [path] => (*path, &[][..]),
        _ => {
            eprintln!("usage: osso run [file or project] [-- <argument>...]");
            return ExitCode::from(FAILURE);
        }
    };
    match load_program(Path::new(path)) {
        Ok(project) => execute(project, args),
        Err(message) => fail(message),
    }
}
