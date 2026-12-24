//! The Rust libraries of a program: those of `std`, and the crate in `bindings/` of a project.
//!
//! The crate is built once for each version of its files. Only the shared object is kept, because
//! the build directory of a Rust library is many times larger.

use crate::project::{ARTIFACTS, Project};
use osso_binding::{Interface, Library};
use osso_runtime::foreign::{interface, load};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Bindings {
    pub libraries: Vec<&'static Library>,
    /// The shared object of the project.
    pub object: Option<PathBuf>,
}

impl Bindings {
    pub fn standard() -> Self {
        Self { libraries: osso_std::libraries(), object: None }
    }

    /// Builds the crate if its files changed.
    pub fn of_project(project: &Project) -> Result<Self, String> {
        let mut bindings = Self::standard();
        if let Some(root) = &project.root
            && root.join(CRATE).join(MANIFEST).is_file()
        {
            let object = build(root)?;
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

fn build(root: &Path) -> Result<PathBuf, String> {
    let artifacts = root.join(ARTIFACTS);
    let directory = artifacts.join(CRATE);
    let source = root.join(CRATE);
    let fail = |error: io::Error| format!("{}: {error}", source.display());
    let object = |hash: u64| directory.join(format!("{hash:016x}.so"));
    let current = object(hash_files(&source).map_err(fail)?);
    if current.is_file() {
        return Ok(current);
    }
    write_support(&artifacts.join("osso-binding")).map_err(fail)?;
    eprintln!("building the Rust libraries in {}", source.display());
    let target = directory.join("target");
    let status = Command::new("cargo")
        .args(["build", "--quiet", "--release", "--manifest-path"])
        .arg(source.join(MANIFEST))
        .arg("--target-dir")
        .arg(&target)
        .status()
        .map_err(|error| format!("cannot run `cargo`: {error}"))?;
    if !status.success() {
        return Err(format!("{}: the Rust libraries have errors", source.display()));
    }
    let built = target.join("release").join(object_name(&source)?);
    if !built.is_file() {
        let help = "write `crate-type = [\"cdylib\"]` below `[lib]`";
        return Err(format!("{}: {help}", source.join(MANIFEST).display()));
    }
    // The first build can add `Cargo.lock`, which is one of the files.
    let object = object(hash_files(&source).map_err(fail)?);
    remove_old_objects(&directory).map_err(fail)?;
    std::fs::rename(built, &object).map_err(fail)?;
    std::fs::remove_dir_all(target).map_err(fail)?;
    Ok(object)
}

fn write_support(directory: &Path) -> io::Result<()> {
    std::fs::create_dir_all(directory.join("src"))?;
    SUPPORT.iter().try_for_each(|(name, text)| std::fs::write(directory.join(name), text))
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
fn hash_files(root: &Path) -> io::Result<u64> {
    let mut hasher = DefaultHasher::new();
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
            } else {
                entry.strip_prefix(root).unwrap_or(&entry).hash(&mut hasher);
                std::fs::read(&entry)?.hash(&mut hasher);
            }
        }
    }
    Ok(hasher.finish())
}

fn remove_old_objects(directory: &Path) -> io::Result<()> {
    for entry in directory.read_dir()? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "so") {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}
