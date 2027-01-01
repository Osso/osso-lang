# Osso

A statically typed language with Rust-like syntax, exact numbers, checked errors and no visible ownership. A one-line edit in a project of 50,000 lines builds in about 0.2 seconds. Only Linux on amd64 is supported.

```rust
use std::http;
use std::http::HttpError;

fn main() -> () ! HttpError {
    let response = http::get("https://example.com")?;
    print("{response.status}: {response.text()?.char_count()} characters");
}
```

## Use

1. Build the command: `cargo build --release`. The result is `target/release/osso`. The linker must support `-z pack-relative-relocs`. On GNU/Linux, the host that runs `osso` or a standalone executable it builds needs glibc 2.36 or later for [packed relocations](docs/wiki/runtime.md#calls-and-panics). This is a minimum for that feature, not a compatibility guarantee for binaries built against newer glibc versions.
2. Run a file: `osso run examples/words.osl`.
3. Start a project: make a directory with `osso.toml`, which has the line `name = "app"`, and with `src/main.osl`, which has `fn main()`. In that directory, `osso run` runs it. Use `osso run -- one two` to pass two arguments.
4. Make an executable: `osso build --release`. Release builds need `clang` and a linker that can find `libgcc_s` (`-lgcc_s`).

Run `osso --help` to list commands. Run `osso <command> --help` for usage, options and examples, such as `osso build --help`.

| Command | What it does |
|---|---|
| `run`, `build`, `eval` | run a program, make an executable, print the value of an expression |
| `doc <name>` | show public declarations and comments for a prelude name (`osso doc List`), a standard module (`osso doc std::fs`), a qualified declaration (`osso doc std::io::Input`), or a method (`osso doc str::next_char_boundary`) |
| `check [--json]` | report all errors without a build |
| `test` | run tests, and check contracts on generated inputs |
| `fmt` | format, and correct the imports |
| `prove` | prove contracts; this needs Z3 |

`run`, `build`, `eval` and `prove` skip the contents of `*.test.osl` modules. Use `check` to check them too. `build -o` cannot replace a project input, including a test file.

## Documentation

- [A short guide](docs/wiki/guide.md): read this first
- [Examples](examples/), each with its output
- Contracts: [language](docs/specs/language.md), [grammar](docs/specs/grammar.md), [standard library](docs/specs/standard-library.md), [compiler](docs/specs/compiler.md), [tools](docs/specs/tooling.md), [proofs](docs/specs/proofs.md)
- Guides: [Rust libraries in a project](docs/wiki/bindings.md), [Osso in a Rust program](docs/wiki/libraries.md)
- Background: [runtime values](docs/wiki/runtime.md), [proofs](docs/wiki/proofs.md), [comparison with Rust](docs/wiki/comparison.md)

## License

You can use Osso under the [MIT license](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), as you prefer. A contribution that you send is under both licenses, without other terms.
