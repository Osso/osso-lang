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
    let project = match load_around(Path::new(".")) {
        Ok(Some(project)) => project,
        Ok(None) => {
            Project { name: MODULE.into(), root: None, sources: standard::sources().collect() }
        }
        Err(message) => return fail(message),
    };
    let mut sources = project.sources;
    if sources.iter().any(|source| source.name == MODULE) {
        return fail(format!("a project with the name `{MODULE}` cannot use `osso eval`"));
    }
    // The expression is on its own line, so an error shows only what the user wrote.
    let imports = imports(&sources);
    let text = format!("{imports}fn main() {{ print(\n{expression}\n); }}\n");
    sources.push(Source { name: MODULE.into(), file: format!("<{MODULE}>"), text });
    execute(Project { name: MODULE.into(), root: project.root, sources })
}

/// Imports each module under its last name. Names that two modules have are left out.
fn imports(sources: &[Source]) -> String {
    let last = |source: &Source| source.name.rsplit("::").next().unwrap_or_default().to_string();
    let names: Vec<String> = sources.iter().map(last).collect();
    let is_unique = |name: &String| names.iter().filter(|other| *other == name).count() == 1;
    let unique = sources.iter().zip(&names).filter(|(_, name)| is_unique(name));
    unique.map(|(source, _)| format!("use {}; ", source.name)).collect()
}
