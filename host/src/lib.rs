//! Calls programs in the osso language from Rust.
//!
//! `Library` opens a file from `osso build --library`. `Live` also builds it, and builds it again
//! after a change of the source.

mod library;
mod live;

pub use library::{Arguments, Function, Library};
pub use live::Live;
pub use osso_binding::{Bytes, Data, data};
