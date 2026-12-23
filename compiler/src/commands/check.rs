use crate::FAILURE;
use osso::analysis::analyze;
use osso::diagnostic::Diagnostic;
use osso::program::{Program, Source};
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
        Err(message) => {
            eprintln!("error: {message}");
            return ExitCode::from(FAILURE);
        }
    };
    let program = Program::parse(project.sources);
    let Err(errors) = analyze(&program) else { return ExitCode::SUCCESS };
    for (module, error) in &errors {
        let source = &program.module(*module).source;
        if as_json {
            println!("{}", to_json(source, error));
        } else {
            eprintln!("{}", error.render(&source.file, &source.text));
        }
    }
    if !as_json {
        eprintln!("{} error{}", errors.len(), if errors.len() == 1 { "" } else { "s" });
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
