# Rust libraries in a project

The other direction is in [Osso in a Rust program](libraries.md).

[examples/bindings](../../examples/bindings) is a complete project: copy its files and change them.

1. Put a Rust crate in `bindings/`, beside `src/`. Its `Cargo.toml` needs `crate-type = ["cdylib"]` below `[lib]`, and the dependency `osso-binding = { path = "../.osso/osso-binding" }`. `osso` writes that directory itself.
2. Write each Rust function so that it returns a `Result`. The error can be any type that implements `Display`.
3. Name the functions in `library! { module "app::native"; "double" => double, }`, and add `export!(library);`.
4. Declare the same functions without a body in the module, here `src/native.osl`: `pub fn double(value: int) -> int ! ForeignError;`.
5. Run `osso check`. It builds the crate if there is no [matching cached object](../specs/compiler.md), then compares both sides.

If you edit the crate while Cargo builds it, `osso` rejects the result when it detects the change. Build again with stable inputs. Cargo can create or update `bindings/Cargo.lock`; its contents count for cache reuse, not for this check.

Use real directories, not symbolic links, for `.osso`, `.osso/bindings`, its `target`, `.osso/osso-binding` and its `src`. The compiler replaces generated support files by rename so that it does not write through links to your source files.

If `bindings/Cargo.toml` exists, the scan follows links under `bindings/` and includes an existing `Cargo.lock`. It skips directories named `target`. `osso build` refuses to replace a scanned file with the final executable or library. On a rebuild, cache cleanup removes regular `.so` files in `.osso/bindings/`, even ones that you put there. It keeps a previous object if a scanned file links to it, even through another symbolic link.

| Osso | Rust |
|---|---|
| `int` | `i64`; an int that does not fit is a `ForeignError` |
| `float`, `bool`, `str` | `f64`, `bool`, `String` |
| `bytes` | `osso_binding::Bytes` |
| `List<T>`, `Option<T>`, `Map<K, V>` | `Vec<T>`, `Option<T>`, `BTreeMap<K, V>` |
| `()` and tuples | the same |
| a struct or enum with the same fields and variants | the type inside `data! { ... }`, and `data Name;` in `library!` |
| a struct without fields, only with functions | `Handle<T>`, where `T` implements `Named`; the value stays in Rust |

- A `num` has no form in Rust: send an `int`, a `float` or a `str`.
- A method is a function with the name `"Counter::lap"` whose first argument is the handle.
- Several tasks can call a function at the same time. A value in a handle that changes needs a lock.
- A panic in Rust becomes a `ForeignError`.
