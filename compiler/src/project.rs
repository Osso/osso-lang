//! Finds the source files of a program and gives each one its module name.

use crate::program::Source;
use crate::standard;
use std::io;
use std::path::{Path, PathBuf};

pub const MANIFEST: &str = "osso.toml";
const EXTENSION: &str = "osl";

#[derive(Debug)]
pub struct Project {
    /// The name of the main module and the first part of all other module names.
    pub name: String,
    /// The standard library and the files of the project.
    pub sources: Vec<Source>,
}

/// Loads one file as a program, or the project of a directory.
pub fn load(path: &Path) -> Result<Project, String> {
    let mut project =
        if path.is_file() { load_file(path)? } else { load_project(&find_root(path)?)? };
    project.sources.extend(standard::sources());
    Ok(project)
}

fn load_file(path: &Path) -> Result<Project, String> {
    let name = module_part(path)?;
    let source = read(path, name.clone())?;
    Ok(Project { name, sources: vec![source] })
}

/// The nearest directory with a manifest, from `path` upwards.
fn find_root(path: &Path) -> Result<PathBuf, String> {
    let start = path.canonicalize().map_err(|error| format!("{}: {error}", path.display()))?;
    let root = start.ancestors().find(|directory| directory.join(MANIFEST).is_file());
    root.map(Path::to_path_buf).ok_or_else(|| {
        format!("{}: there is no {MANIFEST} here or in a directory above", path.display())
    })
}

fn load_project(root: &Path) -> Result<Project, String> {
    let manifest = root.join(MANIFEST);
    let fail = |error: String| format!("{}: {error}", manifest.display());
    let text = std::fs::read_to_string(&manifest).map_err(|error| fail(error.to_string()))?;
    let table: toml::Table =
        text.parse().map_err(|error: toml::de::Error| fail(error.to_string()))?;
    let name = table.get("name").and_then(|name| name.as_str());
    let name = name.ok_or_else(|| fail("it needs a line `name = \"...\"`".into()))?.to_string();
    if !is_name(&name) || name == "std" {
        return Err(fail(format!("`{name}` cannot be a project name")));
    }
    let directory = root.join("src");
    let mut files = Vec::new();
    collect_files(&directory, &mut files)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let mut sources = Vec::new();
    for file in files {
        let relative = file.strip_prefix(&directory).expect("the file is in the directory");
        sources.push(read(&file, module_name(&name, relative)?)?);
    }
    if !sources.iter().any(|source| source.name == name) {
        return Err(format!("{}: the file main.{EXTENSION} is missing", directory.display()));
    }
    Ok(Project { name, sources })
}

/// `main.osl` is the project itself, and `db/store.osl` is `project::db::store`.
fn module_name(project: &str, relative: &Path) -> Result<String, String> {
    if relative == Path::new("main").with_extension(EXTENSION) {
        return Ok(project.to_string());
    }
    let mut name = project.to_string();
    for part in relative.iter() {
        name += "::";
        name += &module_part(Path::new(part))?;
    }
    Ok(name)
}

fn module_part(path: &Path) -> Result<String, String> {
    let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    if is_name(stem) {
        return Ok(stem.to_string());
    }
    let help = "use letters, digits and `_`, and start with a letter";
    Err(format!("{}: the name cannot be a module name; {help}", path.display()))
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn read(path: &Path, name: String) -> Result<Source, String> {
    let file = path.display().to_string();
    let text = std::fs::read_to_string(path).map_err(|error| format!("{file}: {error}"))?;
    Ok(Source { name, file, text })
}

/// Adds all source files below a directory, in a stable order. Hidden entries are left out.
pub fn collect_files(directory: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    let entries = directory.read_dir()?.map(|entry| Ok(entry?.path()));
    let mut entries = entries.collect::<io::Result<Vec<_>>>()?;
    entries.sort();
    for entry in entries {
        if entry.file_name().is_some_and(|name| name.as_encoded_bytes()[0] == b'.') {
            continue;
        }
        // A link to a directory could lead back here.
        if entry.is_dir() && !entry.is_symlink() {
            collect_files(&entry, files)?;
        } else if entry.is_file() && entry.extension().is_some_and(|found| found == EXTENSION) {
            files.push(entry);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_give_module_names() {
        assert_eq!(module_name("app", Path::new("main.osl")).unwrap(), "app");
        assert_eq!(module_name("app", Path::new("db/store.osl")).unwrap(), "app::db::store");
        assert_eq!(module_name("app", Path::new("db/main.osl")).unwrap(), "app::db::main");
        assert!(module_name("app", Path::new("my-file.osl")).is_err());
    }
}
