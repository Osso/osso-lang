use super::{execute, fail, one_path, wrong_use};
use osso::project::load_program;
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "run [file or project] [-- <argument>...]";

pub fn run(args: &[&str]) -> ExitCode {
    let end = args.iter().position(|arg| *arg == "--").unwrap_or(args.len());
    let (own, args) = (&args[..end], args.get(end + 1..).unwrap_or_default());
    if own.contains(&"--release") {
        let problem =
            "`osso run` makes only dev builds; `osso build --release` writes a fast program";
        return wrong_use(problem, USAGE);
    }
    let path = match one_path(own, USAGE) {
        Ok(path) => path,
        Err(code) => return code,
    };
    match load_program(Path::new(path)) {
        Ok(project) => execute(project, args),
        Err(message) => fail(message),
    }
}
