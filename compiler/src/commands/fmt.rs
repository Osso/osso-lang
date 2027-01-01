use crate::FAILURE;
use foldhash::{HashMap, HashSet};
use osso::format::format;
use osso::imports::{fix_sources, with_certain_fixes};
use osso::project::{self, Project, collect_files, shown_path};
use osso::span::Lines;
use std::collections::hash_map::Entry;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Exits with 1 when `--check` finds a file that needs a change, and with 2 on an error.
pub fn run(args: &[&str]) -> ExitCode {
    let check = args.contains(&"--check");
    let paths: Vec<&str> = args.iter().copied().filter(|arg| *arg != "--check").collect();
    if let Some(option) = paths.iter().find(|path| path.starts_with('-')) {
        super::report_error(format_args!("error: there is no option `{option}`"));
        return ExitCode::from(FAILURE);
    }
    let paths = if paths.is_empty() { vec!["."] } else { paths };
    let mut files = Vec::new();
    let mut failed = false;
    for path in paths {
        if let Err(error) = collect_sources(Path::new(path), &mut files) {
            super::report_error(format_args!("error: {path}: {error}"));
            failed = true;
        }
    }
    let mut changed = false;
    let mut projects = Projects::default();
    for file in files {
        match format_file(&file, check, &mut projects) {
            Ok(file_changed) => changed |= file_changed,
            Err(message) => {
                super::report_error(message);
                failed = true;
            }
        }
    }
    match (failed, check && changed) {
        (true, _) => ExitCode::from(FAILURE),
        (_, true) => {
            super::report_error("these files need a new format: run `osso fmt`");
            ExitCode::from(1)
        }
        _ => ExitCode::SUCCESS,
    }
}

/// Adds the file itself, or all source files below a directory.
fn collect_sources(path: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    if path.is_dir() {
        return collect_files(path, files);
    }
    path.metadata()?;
    files.push(path.to_path_buf());
    Ok(())
}

/// Returns whether the file needs a change. Without `check`, it also writes the change.
fn format_file(path: &Path, check: bool, projects: &mut Projects) -> Result<bool, String> {
    let shown = shown_path(path);
    // A short relative name can be readable even when the absolute path exceeds PATH_MAX.
    let target = path.canonicalize();
    let key = target.as_ref().unwrap_or(&shown);
    if !projects.seen.insert(key.clone()) {
        return Ok(false);
    }
    let name = shown.display().to_string();
    let report = |error| format!("error: {name}: {error}");
    let source = std::fs::read_to_string(path).map_err(report)?;
    let fixed = target
        .as_deref()
        .ok()
        .and_then(|file| projects.fixed(file))
        .unwrap_or_else(|| with_certain_fixes(&source));
    let formatted = format(&fixed).map_err(|errors| {
        let lines = Lines::new(&fixed);
        errors.iter().map(|error| error.render_lines(&name, &lines)).collect::<Vec<_>>().join("\n")
    })?;
    if formatted == source {
        return Ok(false);
    }
    report_line!("{name}");
    if !check {
        let destination = if path.symlink_metadata().map_err(report)?.is_file() {
            path
        } else {
            &target.map_err(report)?
        };
        write_source(destination, &formatted).map_err(report)?;
    }
    Ok(true)
}

fn write_source(target: &Path, formatted: &str) -> io::Result<()> {
    let source = std::fs::File::options().write(true).open(target)?;
    let metadata = source.metadata()?;
    if metadata.nlink() > 1 {
        return Err(io::Error::other("cannot format a file with multiple hard links"));
    }
    osso_runtime::system::write_atomic(target, false, |file| {
        file.set_permissions(metadata.permissions())?;
        file.write_all(formatted.as_bytes())
    })
}

/// The sources of the projects around the files, with the corrections.
#[derive(Default)]
struct Projects {
    seen: HashSet<PathBuf>,
    known: HashMap<PathBuf, HashMap<PathBuf, String>>,
}

impl Projects {
    /// The text of a file with the corrections. `None` when the file is no part of a program, for
    /// example because its name cannot be a module name.
    fn fixed(&mut self, path: &Path) -> Option<String> {
        let shown = shown_path(path);
        let Some(root) = project::root_of(path).ok()? else {
            return corrected(path)?.remove(&shown);
        };
        let sources = match self.known.entry(root) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let sources = corrected(entry.key())?;
                entry.insert(sources)
            }
        };
        sources.remove(&shown)
    }
}

fn corrected(path: &Path) -> Option<HashMap<PathBuf, String>> {
    let mut project = project::load(path).and_then(Project::with_tests).ok()?;
    fix_sources(&mut project.sources);
    Some(project.sources.into_iter().map(|source| (source.file, source.text)).collect())
}
