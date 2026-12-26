//! The start of each file from `osso build --library`: the runtime, and the C functions that a host
//! calls. The image of the program is at the end of the file.

use osso::image::attached;
use osso::load::Guest;
use osso_binding::{Buffer, FAILED, OK, VERSION, write_sized};
use std::ffi::{CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::LazyLock;

static GUEST: LazyLock<Result<Guest, String>> = LazyLock::new(|| {
    let image = attached(this_file()?).map_err(|error| format!("cannot read itself: {error}"))?;
    Guest::open(image.ok_or("the file has no program; make it with `osso build --library`")?)
});

/// The path that the host gave to `dlopen`.
fn this_file() -> Result<&'static Path, String> {
    // SAFETY: the address is in this object, and the name lives as long as the object.
    unsafe {
        let mut place: libc::Dl_info = std::mem::zeroed();
        if libc::dladdr((&raw const GUEST).cast(), &raw mut place) == 0 {
            return Err("the system does not know the file of this library".into());
        }
        let name = CStr::from_ptr(place.dli_fname);
        Ok(Path::new(OsStr::from_bytes(name.to_bytes())))
    }
}

fn message(kind: u8, text: &str) -> Buffer {
    let mut out = vec![kind];
    write_sized(&mut out, text.as_bytes());
    Buffer::new(out)
}

#[unsafe(no_mangle)]
pub extern "C" fn osso_version() -> u32 {
    VERSION
}

#[unsafe(no_mangle)]
pub extern "C" fn osso_interface() -> Buffer {
    match &*GUEST {
        Ok(guest) => message(OK, &guest.interface),
        Err(error) => message(FAILED, error),
    }
}

/// # Safety
/// `start` has `length` bytes, which are the arguments of the function at `index` of the interface.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn osso_call(index: usize, start: *const u8, length: usize) -> Buffer {
    match &*GUEST {
        // SAFETY: as the caller promises.
        Ok(guest) => {
            Buffer::new(guest.call(index, unsafe { std::slice::from_raw_parts(start, length) }))
        }
        Err(error) => message(FAILED, error),
    }
}

/// # Safety
/// The buffer comes from this library, and nothing uses it later.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn osso_free(buffer: Buffer) {
    // SAFETY: as the caller promises.
    drop(unsafe { buffer.into_vec() });
}
