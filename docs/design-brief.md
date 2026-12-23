# Design brief (verbatim)

Request from the user, 2026-12-23. Names of computers and paths were removed later. Do not edit; the living spec is in docs/specs/.

GOAL
Implement the whole language: compiler, runtime, standard library, Rust library bindings, formatter, test runner, and `build`, `run`, `eval`, `test`, `fmt` and `prove` commands. Done when all milestones below pass, and at least one of the user's real CLIs (HTTP + JSON + SQLite or similar) is ported and works, with measured comparison against its Rust version for edit-build time, build directory size and code size.

MISSION
Own the language project. Decide internal structure, naming and reversible details without asking. Ask the user before you change anything marked USER below, or for new cost or safety risk.

WHY (USER)
Faster compile time, less build directory space, simpler programs than Rust. Code is written mostly by agents. Rust libraries are the ecosystem: compile them once, then rebuild only our code.

DESIGN. USER = the user stated or accepted it explicitly. PROPOSED = I proposed it in the discussion and the user did not object; treat it as the default, not as a fixed requirement.

Syntax and semantics
- USER: Rust-like syntax. Exhaustive error handling, also at library boundaries. 
- PROPOSED: first design rule is that you can understand a line by reading it and the definitions it names.
- PROPOSED: errors as unions in the signature: `fn load(id: int) -> User ! HttpError | DecodeError`; `?` propagates; `match` is exhaustive. Unmapped foreign failures become a mandatory `ForeignError`.
- PROPOSED: `let` and `let mut`; immutable by default; no null (use Option); record literals with spread.
- PROPOSED: no lifetimes or visible ownership. Automatic reference counting. No hidden shared mutable state. Cycles need weak references or a collector (open). Concurrency by isolated tasks with messages, no async coloring (details open).
- USER: no zoo of string and integer types, and exact arithmetic by default. PROPOSED form: `int` (unbounded, machine-word fast path), `num` (exact rational; `0.1` and `1 / 3` are exact), `float` only on request (`0.5f`), `str`, `bytes`. int converts to num; mixing num and float is an error. Sized types only as storage formats for FFI, binary formats and large arrays, with range checks on write.
- USER: a type declares the traits it implements, and traits work as types for parameters and variables. PROPOSED form: in the type header, `struct S3Storage: Storage & Named { ... }`. `impl Trait for Type` only in the trait's module, for types you do not own. Use generics only when types in a signature must match. No class inheritance, blanket impls, specialization or type-level computation. Explicit delegation is an option. The user said he is unsure about the no-inheritance/traits design but that it "fits for now", so keep it revisable.
- USER: avoid macros because of their COGNITIVE cost, not compile cost. PROPOSED replacement: typed read-only reflection (`T: Reflect`), attributes that are only data, no registration by annotation, string interpolation, pure functions at compile time without I/O. No runtime modification of types.
- USER asked for this split: `.` for methods, `|>` for non-methods. PROPOSED rules: `_` is mandatory, exactly once per step, and valid only in pipe steps: `title.trim() |> slugify(_) |> find_post(db, _)?`. No general partial calls. Short closures `u => u.active`, functions as values, named arguments.
- PROPOSED: explicit module-level imports, absolute paths, no wildcard, no import side effects, no cycles. The formatter adds unambiguous imports and removes unused ones; an unused import does not stop a dev build.

Compiler
- USER: fast compilation is a main concern. 
- PROPOSED: the module is the compilation unit; explicit function signatures so bodies check in parallel; stop rebuilds when a module interface is unchanged; one shared copy of generic code with method tables in dev, specialization in release.
- PROPOSED: TPDE or a similar one-pass backend for dev, LLVM for release. Rust libraries prebuilt in one shared object. Bindings expose owned, concrete types.
- PROPOSED target, not a measurement: a one-line edit in a 50,000-line project builds in under 200 ms, excluding Rust libraries. Track it on every compiler change.
- PROPOSED: compiler errors state the exact fix, including for Rust habits such as `&`, lifetimes and misplaced `impl`.

Tests, run and eval
- USER: tests must not need recompiling huge amounts of code, and must not fill the disk with one large binary per test. 
- PROPOSED: an in-memory loader connects module objects and the shared Rust libraries, then forks per test; no test binaries. Tests live in separate modules with access to private items. Reuse passes when dependencies did not change; tests with files, network or clock declare it and always run. CI also tests the optimized build. Automatic size-limited cleanup of build artifacts.
- PROPOSED: no separate interpreter. The same loader serves `run` and `eval`. Dev panics print local values; production hides them.

Proofs
- USER: optional proof system, used when needed; normal iteration skips it. 
- PROPOSED: `requires`/`ensures` contracts, checked on generated inputs in tests; `prove <function>` translates to an SMT solver and/or Lean. Unproved builds stay memory-safe. List the trusted assumptions of Rust wrappers in each result. Purity visible in signatures; exact definitions for panics and floats.

SUGGESTED MILESTONES
1. Spec, grammar, example programs. 2. Parser, formatter, type checker with diagnostics. 3. Dev backend, runtime, loader, `run`/`eval`. 4. Standard library and HTTP/JSON/SQLite bindings. 5. Test runner and incremental builds, with speed and disk budgets in CI. 6. Port one real CLI and compare with Rust. 7. LLVM release builds. 8. Contracts, then `prove`.

PRIOR EVIDENCE
- RESULTS.md of the rust-fastbuild project, as reported in session history (I did not re-read it today): in small CLIs codegen was 21-30% of a rebuild, front end 32-45%, linking 23-24%. In wow-ui-sim, Cranelift cut incremental rebuild time by 33% but tests ran 61% slower. So front end and linking matter as much as the backend.
- Rattle (github.com/anthropics/rattle) has useful ideas: one-pass baseline backend, shared generic code, interface-based rebuild cutoff. An attempt today to open a local copy failed with "No such file or directory".
