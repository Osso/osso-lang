# Osso in a Rust program

A Rust program can call functions in Osso, and get their new version while it runs.

1. Make a project with `osso.toml` and `src/main.osl`. Each `pub fn` of `main.osl` is in the library.
2. Add the crate `host/` of this repository to the Rust program as `osso-host`.
3. Declare the same structs and enums in Rust with `data!`.
4. Use `Live` during development and `Library` in production.

```rust
use osso_host::{Function, Library, Live, data};

data! {
    pub struct Pull { health: f64, damage: Option<f64> }
    pub enum Decision { Allow { forecast: f64 }, Wait(String) }
}

struct Rules { decide: Function<(Pull,), Decision> }

fn bind(library: &Library) -> Result<Rules, String> {
    Ok(Rules { decide: library.function("decide")? })
}

// Development: `refresh` checks the build inputs. `get` reports any error.
let mut rules = Live::new("osso", "rules", bind);
rules.refresh();
let decision = rules.get()?.decide.call((pull,))?;

// Production: the file from `osso build --library --release rules`.
let rules = bind(&Library::open(Path::new("librules.so"))?)?;
```

The types are those of [Rust libraries in a project](bindings.md), without `Handle`. A function with a `num`, a `Set`, a function value, type parameters or a `mut` parameter cannot be in a library (E0454). Counts such as `u32` and `usize` go as `i64`.

## Errors

- `Library::function` compares the types of both sides. The error shows both forms.
- `call` gives `Err` with the text of an `Err` of the function, or with the message and place of a panic. The Rust program continues.
- After a change that does not compile, or that has other types, `Live::get` gives the error. It never gives the old functions.

## Limits

- A call copies its arguments and its result. A struct with 13 numbers takes about 0.35 microseconds with `--release` and 0.55 without. Send one list instead of many calls.
- `refresh` checks paths and contents of `osso.toml` and `.osl` files under `src`, skipping hidden entries and directory symlinks. When `bindings/Cargo.toml` is a file, it also checks files under `bindings`, skipping directories named `target`. It returns `true` if these inputs or the scan error changed. Check `get()` for success or failure. `refresh` waits for the build. Call it where a pause is allowed, or on another thread. It scans before the build, so if Cargo creates `bindings/Cargo.lock`, the next check sees that change and reloads once.
- If `dlopen` rejects a file, the host closes the temporary descriptor. Each object that `dlopen` accepts keeps a separate in-memory file and an open descriptor until the process ends, even after you drop `Live`. This keeps previously bound functions valid. An unchanged `refresh()` does not load another copy. See [reload cost](#reload-cost).
- Osso keeps 1 MiB of the stack of the thread free. A thread with 2 MiB has less than 1 MiB for Osso code.
- The end of the process in Osso also ends the Rust program.
- `osso` and `libosso_library.so` must come from the same build, in one directory.

## Reload cost

With release-built Rust tools at `25271178`, a Linux host used `Live` and
`osso build --library` (dev mode) to build `pub fn size(xs: List<int>) -> int { xs.len() + 0 }`, then changed the
constant seven times. The host called the new function after each change and
checked that a second `refresh()` returned `false`.

The eight `/proc/self/fd` entries for `memfd:osso-library` totaled 88,432,504
bytes. All eight remained after the host dropped `Live`. The host's `VmRSS` in
`/proc/self/status` went from 2,344 KiB before loading to 37,908 KiB after the
eighth load. File sizes and resident memory measure different things. Do not
add them. These figures are for this program and build, not a fixed cost.
