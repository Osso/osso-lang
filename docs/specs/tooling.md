# Tooling

The contract for the commands `build`, `run`, `eval`, `test` and `fmt`, and for build artifacts. `prove` is in [proofs.md](proofs.md). Marks (USER, PROPOSED, CHOSEN) have the meaning in [language.md](language.md). The command is `osso` until the user chooses a name.

## What it must do

### build, run, eval

- [ ] PROPOSED: no separate interpreter. One in-memory loader connects module objects and the shared Rust libraries, and serves `run`, `eval` and `test`.
- [ ] CHOSEN: `osso build` writes a dev executable; `osso build --release` uses LLVM. `osso run` loads in memory and writes no executable.
- [ ] CHOSEN: `osso eval '<expression>'` prints the value. In a project, it can use the project's modules.
- [ ] PROPOSED: dev panics print local values; production hides them.
- [ ] CHOSEN: a program exits with 0 on success, 1 when `main` returns an error, and 101 on a panic. A compile error gives 2.

### test

- [ ] USER: tests do not recompile huge amounts of code, and do not fill the disk with one large binary per test.
- [ ] PROPOSED: the loader forks per test; there are no test binaries.
- [ ] PROPOSED: tests live in separate modules with access to private items. CHOSEN: `store.test.osl` tests `store.osl` and sees its private items; no other module can import it.
- [ ] CHOSEN: a test is `test "name" { ... }`. `assert` shows the values of both sides on failure.
- [ ] PROPOSED: a pass is reused when its dependencies did not change. Tests that use files, network or clock declare it and always run. CHOSEN: `test "name" uses files, network { ... }`; an undeclared use fails the test.
- [ ] PROPOSED: CI also tests the optimized build: `osso test --release`.

### fmt

- [x] CHOSEN: one style, no options. Formatting twice gives the same text, and formatting never changes the meaning or drops a comment.
- [ ] PROPOSED: `fmt` adds unambiguous imports and removes unused ones.
- [ ] CHOSEN: `fmt --check` changes no file and exits with 1 when a file needs a change.

### Artifacts

- [ ] PROPOSED: automatic size-limited cleanup of build artifacts. CHOSEN: all artifacts are in `.osso/`, with a default limit of 512 MiB; the least recently used go first.
- [ ] CHOSEN: Rust library objects are in one cache per user, shared by all projects, with a separate reported size.
- [ ] CHOSEN: CI fails when the edit-build time or the artifact size exceeds its budget in `bench/budgets.toml`.

## How it works

- `docs/wiki/tooling.md` (planned)

## Implementation inventory

- `compiler/src/format.rs`, `compiler/src/format/`: the formatter
- `compiler/src/commands/fmt.rs`: the `fmt` command

## Tests asserting this spec

- `compiler/src/format/tests.rs`: style, stability, meaning and comments

## Known gaps (current cycle)

- [ ] Only `fmt` exists. It does not add or remove imports yet, because that needs name resolution.

## Out of scope

- A package registry: it is not in the request.
