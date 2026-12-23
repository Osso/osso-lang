# Compiler

The contract for the compiler, the runtime and the Rust library bindings. Source is in `compiler/` and `runtime/` (planned). Marks (USER, PROPOSED, CHOSEN) have the meaning in [language.md](language.md).

## What it must do

### Speed and disk

- [ ] USER: fast compilation is a main concern.
- [ ] PROPOSED target, not a measurement: a one-line edit in a 50,000-line project builds in under 200 ms, excluding Rust libraries. Track it on every compiler change.
- [ ] CHOSEN: the benchmark project is generated from a fixed seed, so runs compare. It reports parse, check, codegen, link or load, and total time separately.
- [ ] CHOSEN: front-end and linking work has the same priority as the backend. Evidence: after a one-line edit in three small Rust CLIs built with `line-tables-only` debug information, the front end was 32-45% of rustc time, codegen 21-30%, and linking 23-24%. With `debug=2`, codegen was 39-46%.

### Front end

- [ ] PROPOSED: the module is the compilation unit. Function signatures are explicit, so bodies check in parallel.
- [ ] PROPOSED: a rebuild stops at a module whose interface is unchanged.
- [ ] PROPOSED: errors state the exact fix, including for Rust habits such as `&`, lifetimes and misplaced `impl`.
- [ ] CHOSEN: each diagnostic has a stable code, a location, the cause and the replacement text where one exists. `--json` gives the same data to agents.
- [ ] CHOSEN: the parser recovers at statement and item boundaries, so one run reports all independent errors.

### Backends

- [ ] PROPOSED: one shared copy of generic code with method tables in dev; specialization in release.
- [ ] PROPOSED: TPDE or a similar one-pass backend for dev, LLVM for release. CHOSEN: a one-pass x86-64 emitter in the compiler itself, because TPDE would add a C++ dependency and an adapter for our IR. Compare it with TPDE if codegen exceeds its share of the budget.
- [ ] CHOSEN: dev code has line tables and local-variable locations only, no full DWARF types. Evidence: this level of debug information saved more rebuild time in the Rust CLIs than a change to Cranelift.
- [ ] USER (2026-12-23): amd64 (x86-64) is the only processor target. CHOSEN: Linux is the only operating system. Processor-specific code stays in the emitter and the loader.
- [ ] CHOSEN: dev and release builds give the same results for every program in the test suite, including panics.

### Runtime

- [ ] PROPOSED: automatic reference counting. CHOSEN: counts are non-atomic; each task owns its values.
- [x] CHOSEN: every value is one 64-bit word that describes itself, so generic code needs no hidden type arguments. This replaces the PROPOSED method tables in dev: one copy of generic code is enough without them. Format: [runtime.md](../wiki/runtime.md).
- [x] CHOSEN: `int` is a tagged 64-bit word: a 63-bit value or a pointer to a big integer. Overflow moves to the big form and never wraps.
- [ ] CHOSEN: the runtime is a Rust library. It is built once and is part of the shared library object.

### Rust library bindings

- [ ] USER: compile Rust libraries once, then rebuild only our code.
- [ ] PROPOSED: Rust libraries are prebuilt in one shared object. Bindings expose owned, concrete types.
- [ ] CHOSEN: a binding is a small Rust wrapper with a C ABI and a declaration in our language. The compiler checks that both sides agree on types.
- [ ] CHOSEN: no Rust panic crosses the boundary; the wrapper turns it into `ForeignError`.
- [ ] CHOSEN: a foreign handle, for example a database connection, stays in the task that made it unless its binding declares it sendable.

## How it works

- [Runtime values](../wiki/runtime.md)
- `docs/wiki/compiler.md` (planned)

## Implementation inventory

- `compiler/`: the compiler
- `compiler/src/machine.rs`: the dev backend
- `compiler/src/link.rs`, `compiler/src/image.rs`: the program image, which does not depend on its address
- `compiler/src/load.rs`: the in-memory loader
- `runtime/`: values, numbers, text, tasks, the functions of `std`, the border to compiled code

The compiler is written in Rust 1.100.1 (CHOSEN: installed, tested here, and it can load the Rust bindings directly).

## Tests asserting this spec

- Test modules in `runtime/src/`
- `compiler/examples/build_speed.rs`: a measurement, not a test

## Known gaps (current cycle)

- [ ] There is no LLVM backend, no binding and no cached rebuild yet.
- [ ] A panic does not free the values of the frames that it leaves. This matters only for a long-running program with many panicking tasks.

## Prior evidence

Read on 2026-12-23. These two files are not in this repository.

- `rust-fastbuild.md`, conclusions 2 to 5: phase shares and the effect of debug information, as cited above. They cover github-cli, slack-cli and browser-cli.
- `rust-fastbuild.md`, line 4343: in the simulator, Cranelift cut median rebuild wall time by 33%, but XML tests took 61% longer.
- `rust-fastbuild.md`, conclusion 6: mold was slower than rust-lld in every interleaved sample there. That host was loaded, so measure again before a linker is chosen.
- `rattle.md`: only setup results. It has no data about the Rattle design ideas that the brief names, so those stay unverified.

## Out of scope

- Other processors (USER decision above) and other operating systems.
- Self-hosting: it is not in the request.
