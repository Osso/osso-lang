//! The Rust libraries of a program: those of `std`, and the crate in `bindings/` of a project.
//!
//! The crate is built once for each version of its files. Only the shared object is kept, because
//! the build directory of a Rust library is many times larger.

use crate::project::{ARTIFACTS, Project};
use osso_binding::{Interface, Library};
use osso_runtime::foreign::{interface, load};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Bindings {
    pub libraries: Vec<&'static Library>,
    /// The shared object of the project.
    pub object: Option<PathBuf>,
    /// Files in the snapshot that selected the shared object.
    pub inputs: Vec<PathBuf>,
}

impl Bindings {
    pub fn standard() -> Self {
        Self { libraries: osso_std::libraries(), object: None, inputs: Vec::new() }
    }

    /// Builds the crate if its files changed.
    pub fn of_project(project: &Project) -> Result<Self, String> {
        let mut bindings = Self::standard();
        if let Some(root) = &project.root
            && root.join(CRATE).join(MANIFEST).is_file()
        {
            let (object, inputs) = build(root, project)?;
            bindings.inputs = inputs;
            bindings.libraries.extend(load(&object)?);
            bindings.object = Some(object);
        }
        Ok(bindings)
    }

    pub fn interfaces(&self) -> Vec<Interface> {
        self.libraries.iter().map(|library| interface(library)).collect()
    }
}

/// The directory of the crate in a project.
const CRATE: &str = "bindings";
const MANIFEST: &str = "Cargo.toml";

/// The source of `osso-binding`, which the crate uses from `.osso/osso-binding`.
const SUPPORT: [(&str, &str); 2] = [
    (MANIFEST, include_str!("../../binding/Cargo.toml")),
    ("src/lib.rs", include_str!("../../binding/src/lib.rs")),
];

fn build(root: &Path, project: &Project) -> Result<(PathBuf, Vec<PathBuf>), String> {
    let source = root.join(CRATE);
    let fail = |error: io::Error| format!("{}: {error}", source.display());
    let artifacts = artifact_directory(root, ARTIFACTS).map_err(fail)?;
    let directory = artifact_directory(&artifacts, CRATE).map_err(fail)?;
    let object = |hash: u64| directory.join(format!("{hash:016x}.so"));
    let before = hash_files(&source).map_err(fail)?;
    let current = object(before.all);
    if current.is_file() {
        return Ok((current, before.files));
    }
    let sources = project.inputs();
    let protected = input_paths(&sources, &before.files).map_err(fail)?;
    write_support(&artifacts, &protected).map_err(fail)?;
    crate::with_build_directory(&directory, |target| {
        build_crate(&source, target)?;
        let after = hash_files(&source).map_err(fail)?;
        let built = built_library(&source, target, before.inputs, after.inputs)?;
        let protected = input_paths(&sources, &after.files).map_err(fail)?;
        let object = object(after.all);
        publish_object(&built, &object, &protected).map_err(fail)?;
        Ok((object, after.files))
    })
}

fn built_library(source: &Path, target: &Path, before: u64, after: u64) -> Result<PathBuf, String> {
    if before != after {
        return Err(format!(
            "{}: Rust library files changed during the build; build again",
            source.display()
        ));
    }
    let built = target.join("release").join(object_name(source)?);
    if !built.is_file() {
        let help = "write `crate-type = [\"cdylib\"]` below `[lib]`";
        return Err(format!("{}: {help}", source.join(MANIFEST).display()));
    }
    Ok(built)
}

fn build_crate(source: &Path, target: &Path) -> Result<(), String> {
    osso_runtime::native::report_error(format_args!(
        "building the Rust libraries in {}",
        source.display()
    ));
    let status = Command::new("cargo")
        .args(["build", "--quiet", "--release", "--manifest-path"])
        .arg(source.join(MANIFEST))
        .arg("--target-dir")
        .arg(target)
        .status()
        .map_err(|error| format!("cannot run `cargo`: {error}"))?;
    if !status.success() {
        return Err(format!("{}: the Rust libraries have errors", source.display()));
    }
    Ok(())
}

/// Do not redirect generated support files or cache cleanup into the source tree.
fn artifact_directory(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let path = parent.join(name);
    match std::fs::create_dir(&path) {
        Ok(()) => Ok(path),
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        Err(_) if path.symlink_metadata()?.is_dir() => Ok(path),
        Err(_) => Err(io::Error::other(format!(
            "{} must be a directory, not a file or link",
            path.display()
        ))),
    }
}

fn check_destination(path: &Path, protected: &HashSet<PathBuf>) -> io::Result<()> {
    if protected.contains(path) {
        return Err(io::Error::other(format!(
            "{} is an input of the project; cannot replace it with Rust build files",
            path.display()
        )));
    }
    match path.metadata() {
        Ok(meta) if meta.is_dir() => Err(io::Error::other(format!(
            "{} is a directory; expected a Rust build file",
            path.display()
        ))),
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            Err(io::Error::new(error.kind(), format!("{}: {error}", path.display())))
        }
        _ => Ok(()),
    }
}

/// Replacing an intermediate link also changes the file an input reads.
fn input_paths(sources: &[PathBuf], bindings: &[PathBuf]) -> io::Result<HashSet<PathBuf>> {
    let mut paths = HashSet::new();
    for input in sources.iter().chain(bindings) {
        let mut path = std::path::absolute(input)?;
        loop {
            let parent = path.parent().expect("a file has a parent").canonicalize()?;
            let entry = parent.join(path.file_name().expect("an input has a file name"));
            if !paths.insert(entry.clone()) || !entry.symlink_metadata()?.is_symlink() {
                break;
            }
            path = parent.join(entry.read_link()?);
        }
    }
    Ok(paths)
}

fn write_support(artifacts: &Path, protected: &HashSet<PathBuf>) -> io::Result<()> {
    let directory = artifact_directory(artifacts, "osso-binding")?;
    artifact_directory(&directory, "src")?;
    for (name, _) in SUPPORT {
        check_destination(&directory.join(name), protected)?;
    }
    SUPPORT.iter().try_for_each(|(name, text)| {
        osso_runtime::system::write_atomic(&directory.join(name), false, |file| {
            file.write_all(text.as_bytes())
        })
    })
}

/// The file that cargo makes for the `cdylib`.
fn object_name(source: &Path) -> Result<String, String> {
    let manifest = source.join(MANIFEST);
    let fail = |error: String| format!("{}: {error}", manifest.display());
    let text = std::fs::read_to_string(&manifest).map_err(|error| fail(error.to_string()))?;
    let table: toml::Table =
        text.parse().map_err(|error: toml::de::Error| fail(error.to_string()))?;
    let name = |section: &str| table.get(section)?.get("name")?.as_str();
    let name = name("lib").or_else(|| name("package"));
    let name = name.ok_or_else(|| fail("the package has no name".into()))?;
    Ok(format!("lib{}.so", name.replace('-', "_")))
}

/// Changes with the files of the crate and with the version of `osso-binding`, but not with the place
/// of the project.
struct CrateHash {
    files: Vec<PathBuf>,
    inputs: u64,
    all: u64,
}

fn hash_files(root: &Path) -> io::Result<CrateHash> {
    let mut hasher = DefaultHasher::new();
    let lock = root.join("Cargo.lock");
    let mut lock_bytes = None;
    let mut files = Vec::new();
    SUPPORT.hash(&mut hasher);
    let mut open = vec![root.to_path_buf()];
    while let Some(directory) = open.pop() {
        let entries = directory.read_dir()?.map(|entry| Ok(entry?.path()));
        let mut entries = entries.collect::<io::Result<Vec<_>>>()?;
        entries.sort();
        for entry in entries {
            if entry.is_dir() {
                // `cargo` alone puts its files here.
                if entry.file_name().is_none_or(|name| name != "target") {
                    open.push(entry);
                }
                continue;
            }
            if entry == lock {
                lock_bytes = Some(std::fs::read(&entry)?);
            } else {
                entry.strip_prefix(root).unwrap_or(&entry).hash(&mut hasher);
                std::fs::read(&entry)?.hash(&mut hasher);
            }
            files.push(entry);
        }
    }
    // Cargo can create or update the lockfile. Include it in the cache key, not the edit check.
    let inputs = hasher.finish();
    lock_bytes.hash(&mut hasher);
    Ok(CrateHash { files, inputs, all: hasher.finish() })
}

fn publish_object(built: &Path, object: &Path, protected: &HashSet<PathBuf>) -> io::Result<()> {
    check_destination(object, protected)?;
    let directory = object.parent().expect("objects are in the binding cache");
    for entry in directory.read_dir()? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|extension| extension == "so")
            && entry.file_type()?.is_file()
            && !protected.contains(&path)
        {
            std::fs::remove_file(path)?;
        }
    }
    std::fs::rename(built, object)
}
