use super::{execute, fail, one_path, wrong_use};
use osso::project::load_program;
use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;

pub const USAGE: &str = "run [file or project] [-- <argument>...]";

pub fn run(own: &[&str], args: Vec<OsString>) -> ExitCode {
    let own = own.strip_suffix(&["--"]).unwrap_or(own);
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
