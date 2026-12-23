//! The Rust libraries behind `std::http` and `std::sqlite`.

mod http;
mod sqlite;

pub fn libraries() -> Vec<&'static osso_binding::Library> {
    vec![http::library(), sqlite::library()]
}
