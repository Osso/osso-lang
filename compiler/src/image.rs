//! A compiled program that does not depend on its address.
//!
//! `osso build` writes a copy of the `osso` command with an image at its end. So the program has
//! the runtime that its code was made for, and the command that starts sees the image and runs it.
//! `osso build --library` does the same with the shared object of the crate `osso-library`.

use crate::trace::Trace;
use osso_runtime::code::Constant;
use osso_runtime::operations::{Hook, TypeInfo};
use osso_runtime::reflect::Shape;
use osso_runtime::value::TypeId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{File, Permissions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// The image stores tables in key order. Loading builds the runtime lookup tables.
pub type Methods = BTreeMap<(TypeId, u32), usize>;
pub type Hooks = BTreeMap<(TypeId, Hook), usize>;

/// Offsets are from the start of the code.
#[derive(Serialize, Deserialize)]
pub struct Header {
    /// The code is a shared object from LLVM, and an offset is an index of its code table.
    pub is_object: bool,
    pub main: usize,
    /// Only a library has them.
    pub exports: Option<Exports>,
    /// Module and path of each runtime function. The code starts with one word for each address.
    pub natives: Vec<(String, String)>,
    pub types: Vec<TypeInfo>,
    pub constants: Vec<Constant>,
    /// The code of each trait method for each type that implements the trait.
    pub methods: Methods,
    /// The code of the types' own `show` and `compare`.
    pub hooks: Hooks,
}

/// The functions that a library offers.
#[derive(Serialize, Deserialize)]
pub struct Exports {
    /// The text for `osso_binding::Interface::parse`.
    pub interface: String,
    /// In the order of the interface.
    pub functions: Vec<Export>,
}

#[derive(Serialize, Deserialize)]
pub struct Export {
    pub code: usize,
    pub params: Vec<Shape>,
}

pub struct Image {
    pub header: Header,
    pub code: Vec<u8>,
    pub trace: Trace,
}

/// An image that was read from a file. The trace is decoded only for a panic.
pub struct Stored {
    pub header: Header,
    pub code: Vec<u8>,
    pub trace: Vec<u8>,
    /// The shared object with the Rust libraries of the project, or nothing.
    pub object: Vec<u8>,
}

/// The last bytes of a file with an image, after the sizes of its four parts.
const MARK: [u8; 8] = *b"ossoimg1";
const END: usize = 5 * 8;

pub const THIS_PROGRAM: &str = "/proc/self/exe";

/// Writes a program or library that works without the `osso` command: a copy of the file `base`
/// with the image at its end. `object` has the Rust libraries of the project.
pub fn write(base: &Path, image: &Image, object: Option<&Path>, path: &Path) -> io::Result<()> {
    let object = object.map_or(Ok(Vec::new()), std::fs::read)?;
    let header = postcard::to_stdvec(&image.header).map_err(io::Error::other)?;
    let trace = postcard::to_stdvec(&image.trace).map_err(io::Error::other)?;
    let parts: [&[u8]; 4] = [&header, &image.code, &trace, &object];
    let (new, file) = create_output(path)?;
    write_parts(file, base, parts).and_then(|()| std::fs::rename(&new, path)).inspect_err(|_| {
        if let Err(error) = std::fs::remove_file(&new) {
            eprintln!("cannot remove {}: {error}", new.display());
        }
    })
}

/// The old program can still run. Create a separate file in the same directory for rename.
fn create_output(path: &Path) -> io::Result<(std::path::PathBuf, File)> {
    let pid = std::process::id();
    let mut number = 0;
    loop {
        let new = path.with_file_name(format!(".osso-{pid}-{number}"));
        number += 1;
        if new == path {
            continue;
        }
        match File::create_new(&new) {
            Ok(file) => return Ok((new, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

fn write_parts(mut file: File, base: &Path, parts: [&[u8]; 4]) -> io::Result<()> {
    io::copy(&mut File::open(base)?, &mut file)?;
    for part in parts {
        file.write_all(part)?;
    }
    for part in parts {
        file.write_all(&(part.len() as u64).to_le_bytes())?;
    }
    file.write_all(&MARK)?;
    file.set_permissions(Permissions::from_mode(0o755))
}

/// The image at the end of a program or library, if there is one.
pub fn attached(path: &Path) -> io::Result<Option<Stored>> {
    let mut file = File::open(path)?;
    file.seek(SeekFrom::End(-(END as i64)))?;
    let mut end = [0; END];
    file.read_exact(&mut end)?;
    if end[END - 8..] != MARK {
        return Ok(None);
    }
    let size = |index: usize| {
        let bytes = end[8 * index..][..8].try_into().expect("the slice has 8 bytes");
        u64::from_le_bytes(bytes) as usize
    };
    let (header, code, trace, object) = (size(0), size(1), size(2), size(3));
    file.seek(SeekFrom::End(-((header + code + trace + object + END) as i64)))?;
    let mut part = |size: usize| {
        let mut bytes = vec![0; size];
        file.read_exact(&mut bytes).map(|()| bytes)
    };
    let header = postcard::from_bytes(&part(header)?).map_err(io::Error::other)?;
    Ok(Some(Stored { header, code: part(code)?, trace: part(trace)?, object: part(object)? }))
}
