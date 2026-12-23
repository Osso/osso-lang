use super::execute;
use crate::FAILURE;
use osso::program::{Program, Source};
use osso::standard;
use std::process::ExitCode;

const MODULE: &str = "eval";

pub fn run(args: &[&str]) -> ExitCode {
    let [expression] = args else {
        eprintln!("usage: osso eval '<expression>'");
        return ExitCode::from(FAILURE);
    };
    // The expression is on its own line, so an error shows only what the user wrote.
    let text = format!("fn main() {{ print(\n{expression}\n); }}\n");
    let source = Source { name: MODULE.into(), file: format!("<{MODULE}>"), text };
    let sources = standard::sources().chain([source]).collect();
    execute(&Program::parse(sources), MODULE)
}
