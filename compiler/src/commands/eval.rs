use super::{execute, fail};
use crate::FAILURE;
use osso::program::Source;
use osso::project::{Project, load_around};
use osso::standard;
use std::path::Path;
use std::process::ExitCode;

const MODULE: &str = "eval";
pub const USAGE: &str = "eval '<expression>'";

pub fn run(args: &[&str]) -> ExitCode {
    let [expression] = args else {
        super::report_error(format_args!("usage: osso {USAGE}"));
        return ExitCode::from(FAILURE);
    };
    let (root, mut sources) = match load_around(Path::new(".")) {
        Ok(Some(project)) => (project.root, project.sources),
        Ok(None) => (None, Vec::new()),
        Err(message) => return fail(message),
    };
    if sources.iter().any(|source| source.name == MODULE) {
        return fail(format!("a project with the name `{MODULE}` cannot use `osso eval`"));
    }
    // The expression is on its own line, so an error shows only what the user wrote.
    let imports = imports(&sources, expression);
    let text = format!("{imports}fn main() {{ print(\n{expression}\n); }}\n");
    sources.push(Source { name: MODULE.into(), file: format!("<{MODULE}>"), text });
    execute(
        Project { name: MODULE.into(), root, sources, tests: Vec::new(), inputs: Vec::new() },
        Vec::new(),
    )
}

/// Imports each module that the expression can mean, under its last name. A name that two modules
/// have is left out.
fn imports(sources: &[Source], expression: &str) -> String {
    let names: Vec<&str> =
        sources.iter().map(|source| &*source.name).chain(standard::names()).collect();
    fn last(name: &str) -> &str {
        name.rsplit("::").next().unwrap()
    }
    let imported = names.iter().filter(|name| {
        let short = last(name);
        osso::lexer::path_tails(expression, short).next().is_some()
            && names.iter().filter(|other| last(other) == short).nth(1).is_none()
    });
    imported.map(|name| format!("use {name}; ")).collect()
}
