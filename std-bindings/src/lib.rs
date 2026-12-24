//! The Rust libraries behind `std::http` and `std::sqlite`.

mod http;
mod server;
mod sqlite;

pub fn libraries() -> Vec<&'static osso_binding::Library> {
    vec![http::library(), sqlite::library()]
}
