use crate::Library;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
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
    /// Builds and loads the project. `project` is the directory with `osso.toml`.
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

    /// Builds and loads the project if its files changed, and says whether it did. It waits for the
    /// build.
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
        Library::open(Path::new(String::from_utf8_lossy(&output.stdout).trim_end()))
    }

    fn read_state(&self) -> Result<u64, String> {
        let mut hasher = DefaultHasher::new();
        let read = |path: &Path, hasher: &mut DefaultHasher| {
            hash_entry(path, hasher).map_err(|error| format!("{}: {error}", path.display()))
        };
        read(&self.project.join("osso.toml"), &mut hasher)?;
        read(&self.project.join("src"), &mut hasher)?;
        let bindings = self.project.join("bindings");
        if bindings.is_dir() {
            read(&bindings, &mut hasher)?;
        }
        Ok(hasher.finish())
    }
}

/// Adds the name, size and time of each file.
fn hash_entry(path: &Path, hasher: &mut DefaultHasher) -> io::Result<()> {
    let metadata = path.metadata()?;
    path.hash(hasher);
    if metadata.is_dir() {
        let entries = path.read_dir()?.map(|entry| Ok(entry?.path()));
        let mut entries = entries.collect::<io::Result<Vec<_>>>()?;
        entries.sort();
        return entries.iter().try_for_each(|entry| hash_entry(entry, hasher));
    }
    (metadata.len(), metadata.modified()?).hash(hasher);
    Ok(())
}
