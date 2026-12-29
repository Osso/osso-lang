use super::{execute, fail};
use crate::FAILURE;
use osso::program::Source;
use osso::project::{Project, load_around};
use osso::standard;
use std::path::Path;
use std::process::ExitCode;

const MODULE: &str = "eval";

pub fn run(args: &[&str]) -> ExitCode {
    let [expression] = args else {
        eprintln!("usage: osso eval '<expression>'");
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
    execute(Project { name: MODULE.into(), root, sources, tests: Vec::new() }, Vec::new())
}

/// Imports each module that the expression can mean, under its last name. A name that two modules
/// have is left out.
fn imports(sources: &[Source], expression: &str) -> String {
    let names: Vec<&str> =
        sources.iter().map(|source| &*source.name).chain(standard::names()).collect();
    let last = |name: &'_ str| name.rsplit("::").next().unwrap_or_default().to_string();
    let is_unique =
        |name: &&&str| names.iter().filter(|other| last(other) == last(name)).count() == 1;
    let is_used = |name: &&&str| expression.contains(&format!("{}::", last(name)));
    let imported = names.iter().filter(is_unique).filter(is_used);
    imported.map(|name| format!("use {name}; ")).collect()
}
