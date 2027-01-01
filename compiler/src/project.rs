//! Finds the source files of a program and gives each one its module name.

use crate::program::{Source, TEST_SUFFIX};
use std::io;
use std::path::{Path, PathBuf};

pub const MANIFEST: &str = "osso.toml";
/// The directory of a project for everything that `osso` writes.
pub const ARTIFACTS: &str = ".osso";
const EXTENSION: &str = "osl";

const NAME_HELP: &str = "use letters, digits and `_`, and start with a letter";

#[derive(Debug)]
pub struct Project {
    /// The name of the main module and the first part of all other module names.
    pub name: String,
    /// The directory with the manifest. A single file has none.
    pub root: Option<PathBuf>,
    /// The files of the project, without the standard library.
    pub sources: Vec<Source>,
    /// Test paths and module names. Even commands that skip their contents protect these paths.
    pub tests: Vec<(PathBuf, String)>,
}

impl Project {
    /// Input paths, excluding the synthetic expression of `eval`.
    pub fn inputs(&self) -> Vec<PathBuf> {
        let mut inputs: Vec<_> = self
            .sources
            .iter()
            .filter(|source| source.file.extension().is_some_and(|ext| ext == EXTENSION))
            .map(|source| source.file.clone())
            .chain(self.tests.iter().map(|(file, _)| shown_path(file)))
            .collect();
        inputs.extend(self.root.as_ref().map(|root| root.join(MANIFEST)));
        inputs
    }

    /// Read the test files for `check`, `test` and `fmt`.
    pub fn with_tests(mut self) -> Result<Self, String> {
        for (file, name) in self.tests.drain(..) {
            self.sources.push(read(&file, name)?);
        }
        Ok(self)
    }
}

/// Loads the project of a directory or of a file in its `src`, or one other file as a program.
pub fn load(path: &Path) -> Result<Project, String> {
    if path.is_file() {
        return match root_of(path)? {
            Some(root) => load_project(&root),
            None => load_file(path),
        };
    }
    load_around(path)?.ok_or_else(|| {
        format!(
            "{}: there is no {MANIFEST} here or in a directory above; a project has {MANIFEST} \
             with the line `name = \"app\"`, and src/main.osl",
            path.display()
        )
    })
}

/// Loads the project of a directory: the nearest one with a manifest, from `path` upwards.
pub fn load_around(path: &Path) -> Result<Option<Project>, String> {
    let start = path.canonicalize().map_err(|error| format!("{}: {error}", path.display()))?;
    let root = start.ancestors().find(|directory| directory.join(MANIFEST).is_file());
    root.map(load_project).transpose()
}

/// Loads a program to run it, so a file in a project must be its main file.
pub fn load_program(path: &Path) -> Result<Project, String> {
    let project = load(path)?;
    let is_main = |root: &Path| {
        let main = root.join("src/main").with_extension(EXTENSION);
        path.canonicalize().is_ok_and(|path| path == main)
    };
    match &project.root {
        Some(root) if path.is_file() && !is_main(root) => Err(format!(
            "{} is a module of the project `{}`; give the project: {}",
            path.display(),
            project.name,
            root.display()
        )),
        _ => Ok(project),
    }
}

/// The directory of the project that has this file in its `src`.
pub fn root_of(file: &Path) -> Result<Option<PathBuf>, String> {
    let file = file.canonicalize().map_err(|error| format!("{}: {error}", file.display()))?;
    let root = file.ancestors().find(|directory| directory.join(MANIFEST).is_file());
    Ok(root.filter(|root| file.starts_with(root.join("src"))).map(Path::to_path_buf))
}

fn load_file(path: &Path) -> Result<Project, String> {
    if path.extension().is_none_or(|ext| ext != EXTENSION) {
        return Err(format!("{}: an Osso source file must end in .{EXTENSION}", path.display()));
    }
    let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    let tested = stem.strip_suffix(TEST_SUFFIX).unwrap_or(stem);
    let beside = |stem: &str| path.with_file_name(format!("{stem}.{EXTENSION}"));
    let (source, test) = (beside(tested), beside(&format!("{tested}{TEST_SUFFIX}")));
    let name = module_part(&source)?;
    let sources = vec![read(&source, name.clone())?];
    let mut tests = Vec::new();
    if test.is_file() {
        tests.push((test, format!("{name}{TEST_SUFFIX}")));
    }
    Ok(Project { name, root: None, sources, tests })
}

fn project_name(root: &Path) -> Result<String, String> {
    let manifest = root.join(MANIFEST);
    let fail = |error: String| format!("{}: {error}", manifest.display());
    let text = std::fs::read_to_string(&manifest).map_err(|error| fail(error.to_string()))?;
    let table: toml::Table =
        text.parse().map_err(|error: toml::de::Error| fail(error.to_string()))?;
    let name = table.get("name").and_then(|name| name.as_str());
    let name = name.ok_or_else(|| fail("it needs a line `name = \"...\"`".into()))?.to_string();
    if name == "std" {
        return Err(fail("`std` is the standard library; use another name".into()));
    }
    if !is_name(&name) {
        return Err(fail(format!("`{name}` cannot be a project name; {NAME_HELP}")));
    }
    Ok(name)
}

fn load_project(root: &Path) -> Result<Project, String> {
    let name = project_name(root)?;
    let directory = root.join("src");
    if !directory.join("main").with_extension(EXTENSION).is_file() {
        return Err(format!(
            "{}: the file src/main.{EXTENSION} is missing; it has `fn main()`, or the functions \
             of a library",
            root.display()
        ));
    }
    let mut files = Vec::new();
    collect_files(&directory, &mut files)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let mut sources = Vec::new();
    let mut tests = Vec::new();
    for file in files {
        let relative = file.strip_prefix(&directory).expect("the file is in the directory");
        let module = module_name(&name, relative)?;
        if module.ends_with(TEST_SUFFIX) {
            tests.push((file, module));
        } else {
            sources.push(read(&file, module)?);
        }
    }
    Ok(Project { name, root: Some(root.to_path_buf()), sources, tests })
}

/// `main.osl` is the project itself, and `db/store.osl` is `project::db::store`. The tests of a
/// module are in `store.test.osl`.
fn module_name(project: &str, relative: &Path) -> Result<String, String> {
    let stem = relative.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    if let Some(tested) = stem.strip_suffix(TEST_SUFFIX) {
        let tested = relative.with_file_name(tested).with_extension(EXTENSION);
        return Ok(module_name(project, &tested)? + TEST_SUFFIX);
    }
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
    Err(format!("{}: the name cannot be a module name; {NAME_HELP}", path.display()))
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The path for messages: a file below the current folder has its path from there. So a program that
/// was built in its folder does not contain the place of that folder.
pub fn shown_path(path: &Path) -> PathBuf {
    let current = std::env::current_dir().unwrap_or_default();
    let below = path.strip_prefix(current).or_else(|_| path.strip_prefix("."));
    below.unwrap_or(path).to_path_buf()
}

fn read(path: &Path, name: String) -> Result<Source, String> {
    let file = shown_path(path);
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", file.display()))?;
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
        let test = module_name("app", Path::new("db/store.test.osl"));
        assert_eq!(test.unwrap(), "app::db::store.test");
        assert_eq!(module_name("app", Path::new("main.test.osl")).unwrap(), "app.test");
        assert!(module_name("app", Path::new("my-file.osl")).is_err());
    }
}
