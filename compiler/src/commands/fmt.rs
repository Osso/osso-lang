use crate::FAILURE;
use osso::format::format;
use osso::project::collect_files;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Exits with 1 when `--check` finds a file that needs a change, and with 2 on an error.
pub fn run(args: &[&str]) -> ExitCode {
    let check = args.contains(&"--check");
    let paths: Vec<&str> = args.iter().copied().filter(|arg| *arg != "--check").collect();
    if let Some(option) = paths.iter().find(|path| path.starts_with('-')) {
        eprintln!("error: unknown option `{option}`");
        return ExitCode::from(FAILURE);
    }
    let paths = if paths.is_empty() { vec!["."] } else { paths };
    let mut files = Vec::new();
    let mut failed = false;
    for path in paths {
        if let Err(error) = collect_sources(Path::new(path), &mut files) {
            eprintln!("error: {path}: {error}");
            failed = true;
        }
    }
    let mut changed = false;
    for file in files {
        match format_file(&file, check) {
            Ok(file_changed) => changed |= file_changed,
            Err(message) => {
                eprintln!("{message}");
                failed = true;
            }
        }
    }
    match (failed, check && changed) {
        (true, _) => ExitCode::from(FAILURE),
        (_, true) => ExitCode::from(1),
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
fn format_file(path: &Path, check: bool) -> Result<bool, String> {
    let name = path.display().to_string();
    let source =
        std::fs::read_to_string(path).map_err(|error| format!("error: {name}: {error}"))?;
    let formatted = format(&source).map_err(|errors| {
        errors.iter().map(|error| error.render(&name, &source)).collect::<Vec<_>>().join("\n")
    })?;
    if formatted == source {
        return Ok(false);
    }
    println!("{name}");
    if !check {
        std::fs::write(path, formatted).map_err(|error| format!("error: {name}: {error}"))?;
    }
    Ok(true)
}
