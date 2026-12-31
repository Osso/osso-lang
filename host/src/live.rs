use crate::Library;
use std::ffi::OsStr;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The functions of a project, which is built again after each change of its files.
///
/// `T` has the functions that the host uses. After a change that does not compile, or that no longer
/// has these functions, `get` gives the error and never the functions of the old source.
pub struct Live<T> {
    /// The command `osso`.
    command: PathBuf,
    project: PathBuf,
    bind: fn(&Library) -> Result<T, String>,
    /// Changes with the files of the source.
    state: Result<u64, String>,
    functions: Result<T, String>,
}

impl<T> Live<T> {
    /// Builds and loads the project. `project` names the directory with `osso.toml`.
    /// The compiler argument must be UTF-8, but a link can lead to a non-UTF-8 path.
    pub fn new(
        command: impl Into<PathBuf>,
        project: impl Into<PathBuf>,
        bind: fn(&Library) -> Result<T, String>,
    ) -> Self {
        let mut live = Self {
            command: command.into(),
            project: project.into(),
            bind,
            state: Ok(0),
            functions: Err("the project is not built yet".into()),
        };
        live.refresh();
        live
    }

    pub fn get(&self) -> Result<&T, &str> {
        self.functions.as_ref().map_err(String::as_str)
    }

    /// Returns true when the inputs or scan error changed. Waits for any build.
    /// Use `get` to check whether loading succeeded.
    pub fn refresh(&mut self) -> bool {
        // The state is from before the build, so a change during the build gives another build.
        let state = self.read_state();
        if state == self.state {
            return false;
        }
        self.functions = match &state {
            Ok(_) => self.build().and_then(|library| (self.bind)(&library)),
            Err(error) => Err(error.clone()),
        };
        self.state = state;
        true
    }

    fn build(&self) -> Result<Library, String> {
        let output =
            Command::new(&self.command).args(["build", "--library"]).arg(&self.project).output();
        let output = output.map_err(|error| format!("{}: {error}", self.command.display()))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned());
        }
        let path =
            output.stdout.strip_suffix(b"\n").ok_or("missing library path from osso build")?;
        Library::open(Path::new(OsStr::from_bytes(path)))
    }

    fn read_state(&self) -> Result<u64, String> {
        let mut hasher = DefaultHasher::new();
        let mut read = |path: &Path, bindings: bool| {
            hash_entry(path, bindings, &mut hasher)
                .map_err(|error| format!("{}: {error}", path.display()))
        };
        read(&self.project.join("osso.toml"), false)?;
        read(&self.project.join("src"), false)?;
        let bindings = self.project.join("bindings");
        if bindings.join("Cargo.toml").is_file() {
            read(&bindings, true)?;
        }
        Ok(hasher.finish())
    }
}

/// A same-size replacement can preserve the modification time.
fn hash_entry(path: &Path, bindings: bool, hasher: &mut DefaultHasher) -> io::Result<()> {
    let metadata = path.metadata()?;
    if metadata.is_file() {
        path.hash(hasher);
        std::fs::read(path)?.hash(hasher);
        return Ok(());
    }
    let mut entries = Vec::new();
    for entry in path.read_dir()? {
        let entry = entry?.path();
        if tracked(&entry, bindings) {
            entries.push(entry);
        }
    }
    entries.sort();
    entries.iter().try_for_each(|entry| hash_entry(entry, bindings, hasher))
}

/// Match project::collect_files and bindings::hash_files in the compiler.
fn tracked(path: &Path, bindings: bool) -> bool {
    let name = path.file_name().expect("directory entry");
    if bindings {
        return name != "target" || !path.is_dir();
    }
    if name.as_encoded_bytes().starts_with(b".") {
        return false;
    }
    if path.is_dir() {
        return !path.is_symlink();
    }
    path.extension().is_some_and(|ext| ext == "osl") && path.is_file()
}
