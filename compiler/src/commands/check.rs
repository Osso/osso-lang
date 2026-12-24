use super::{fail, parse, report};
use crate::FAILURE;
use osso::analysis::analyze;
use osso::bindings::Bindings;
use osso::diagnostic::Diagnostic;
use osso::link::wrong_main;
use osso::program::Source;
use osso::project::load;
use osso::span::line_column;
use serde_json::json;
use std::path::Path;
use std::process::ExitCode;

pub fn run(args: &[&str]) -> ExitCode {
    let as_json = args.contains(&"--json");
    let paths: Vec<&str> = args.iter().copied().filter(|arg| *arg != "--json").collect();
    let path = match paths[..] {
        [] => ".",
        [path] if !path.starts_with('-') => path,
        _ => {
            eprintln!("usage: osso check [--json] [file or project]");
            return ExitCode::from(FAILURE);
        }
    };
    let project = match load(Path::new(path)) {
        Ok(project) => project,
        Err(message) => return fail(message),
    };
    let bindings = match Bindings::of_project(&project) {
        Ok(bindings) => bindings,
        Err(message) => return fail(message),
    };
    let program = parse([project.sources, project.tests].concat());
    let errors = match analyze(&program, &bindings.interfaces()) {
        Ok(analysis) => match wrong_main(&program, &analysis, &project.name) {
            Some(error) => vec![error],
            None => return ExitCode::SUCCESS,
        },
        Err(errors) => errors,
    };
    if as_json {
        for (module, error) in &errors {
            println!("{}", to_json(&program.module(*module).source, error));
        }
    } else {
        report(&program, &errors);
    }
    ExitCode::from(FAILURE)
}

/// One object per line, with byte offsets for edits.
fn to_json(source: &Source, error: &Diagnostic) -> serde_json::Value {
    let (line, column) = line_column(&source.text, error.span.start);
    let fix = error.fix.as_ref().map(|fix| {
        json!({ "start": fix.span.start, "end": fix.span.end, "replacement": fix.replacement })
    });
    json!({
        "code": error.code,
        "file": source.file,
        "line": line,
        "column": column,
        "start": error.span.start,
        "end": error.span.end,
        "message": error.message,
        "help": error.help,
        "fix": fix,
    })
}
