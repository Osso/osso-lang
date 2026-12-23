use osso_binding::{Handle, Named, data, export, library};
use std::sync::Mutex;

// Data is copied between the languages.
data! {
    pub struct Lap { number: i64, label: Option<String> }
}

// A handle is a Rust value that stays in Rust. Tasks can share it, so it needs a lock to change.
pub struct Counter(Mutex<i64>);

impl Named for Counter {
    const NAME: &'static str = "Counter";
}

// Each function returns a `Result`. The error can be any type that has a text.
fn double(value: i64) -> Result<i64, String> {
    value.checked_mul(2).ok_or("the number is too large".to_string())
}

fn new() -> Result<Handle<Counter>, String> {
    Ok(Handle::new(Counter(Mutex::new(0))))
}

fn lap(counter: Handle<Counter>, label: Option<String>) -> Result<Lap, String> {
    let mut number = counter.0.lock().map_err(|error| error.to_string())?;
    *number += 1;
    Ok(Lap { number: *number, label })
}

library! {
    module "clock::native";
    data Lap;
    "double" => double,
    "Counter::new" => new,
    "Counter::lap" => lap,
}

// With several libraries: `export!(first::library, second::library)`.
export!(library);
