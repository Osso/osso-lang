use super::{fail, one_path, parse, report};
use crate::FAILURE;
use foldhash::HashMap;
use osso::analysis::analyze;
use osso::bindings::Bindings;
use osso::diagnostic::Diagnostic;
use osso::link::wrong_main;
use osso::project::load;
use osso::span::Lines;
use serde_json::json;
use std::path::Path;
use std::process::ExitCode;

pub const USAGE: &str = "check [--json] [file or project]";

pub fn run(args: &[&str]) -> ExitCode {
    let as_json = args.contains(&"--json");
    let paths: Vec<&str> = args.iter().copied().filter(|arg| *arg != "--json").collect();
    let path = match one_path(&paths, USAGE) {
        Ok(path) => path,
        Err(code) => return code,
    };
    let project = match load(Path::new(path)).and_then(|project| project.with_tests()) {
        Ok(project) => project,
        Err(message) => return fail(message),
    };
    let bindings = match Bindings::of_project(&project) {
        Ok(bindings) => bindings,
        Err(message) => return fail(message),
    };
    let program = parse(project.sources);
    let errors = match analyze(&program, &bindings.interfaces()) {
        Ok(analysis) => match wrong_main(&program, &analysis, &project.name) {
            Some(error) => vec![error],
            None => return ExitCode::SUCCESS,
        },
        Err(errors) => errors,
    };
    if as_json {
        let mut files = HashMap::default();
        for (module, error) in &errors {
            let source = &program.module(*module).source;
            let lines = files.entry(*module).or_insert_with(|| Lines::new(&source.text));
            report_line!("{}", to_json(&source.file.to_string_lossy(), lines, error));
        }
    } else {
        report(&program, &errors);
    }
    ExitCode::from(FAILURE)
}

/// One object per line, with byte offsets for edits.
fn to_json(file: &str, lines: &Lines<'_>, error: &Diagnostic) -> serde_json::Value {
    let (line, column) = lines.line_column(error.span.start);
    let fix = error.fix.as_ref().map(|fix| {
        json!({ "start": fix.span.start, "end": fix.span.end, "replacement": fix.replacement })
    });
    json!({
        "code": error.code,
        "file": file,
        "line": line,
        "column": column,
        "start": error.span.start,
        "end": error.span.end,
        "message": error.message,
        "help": error.help,
        "fix": fix,
    })
}
