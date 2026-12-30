# Tooling

The contract for the commands `build`, `run`, `eval`, `doc`, `test` and `fmt`, and for build artifacts. `prove` is in [proofs.md](proofs.md). Marks (USER, PROPOSED, CHOSEN) have the meaning in [language.md](language.md). USER: the command is `osso`.

## What it must do

### doc

- [x] CHOSEN: `osso doc <name>` shows the public declarations and documentation comments of one prelude name (`bytes`, `List`, `assert`) or one standard module (`std::fs`, `std::prelude`). A qualified name such as `std::io::Input` or `std::fs::read_text` selects only that public declaration in the module. A method path such as `str::next_char_boundary` or `std::io::Input::read_record` selects the public method and its own comments. A trait declaration and its implementation have separate paths, for example `OrderedList::sorted` and `List::sorted`. Keep the enclosing type or implementation header so that generic bounds remain visible. Omit sibling methods, fields, variants and the type comment. Use the library in the compiler, not a project or a separate installation. Include conditional implementations for the named type. Omit private members and function bodies. A missing, extra or unknown argument gives exit code 2.

### build, run, eval

- [x] PROPOSED: no separate interpreter. One in-memory loader connects module objects and the shared Rust libraries, and serves `run`, `eval` and `test`.
- [x] CHOSEN: `osso build [path] [-o <file>]` writes a dev executable and prints its path. The default is `.osso/dev/<name>` for a project and `./<name>` for a single file. `osso run [path] [-- <argument>...]` loads in memory and writes no executable.
- [x] The compiler checks and lowers all bodies before it selects which ones to emit or optimize. Program builds, `run` and `eval` start at `main`. Library builds start at every export. Test keys start at the written tests and enabled generated contract checks selected by `--only`. Only pending tests and runtime entries are roots for release optimization. If none need to run, `test` skips linking, so even `--release` needs no `clang` for a fully cached test selection. All modes also keep runtime entries such as trait implementations and field defaults. Tests: `build_omits_dead_function_literals`, `a_library_works_in_both_modes`, `release_filter_needs_clang_only_for_selected_uncached_tests`, `release_test_image_omits_literals_of_cached_tests`. See [runtime calls and panics](../wiki/runtime.md#calls-and-panics).
- [x] CHOSEN: a dev executable is a copy of the `osso` command with the program at its end. It needs no linker and no `osso` installation, and it always has the runtime that its code was made for.
- [x] CHOSEN: panic reports must work without the source files. See [runtime calls and panics](../wiki/runtime.md#calls-and-panics) for how the dev trace stores source positions. Lines and columns start at one. Columns count Unicode scalar values, not bytes or screen cells. Release columns above 65,535 are reported as 65,535, the LLVM limit. Binaries can still contain literal strings, paths, names, contract text, and standard-library content. The `osso` command copied into a dev executable still includes standard-library source text.
- [x] CHOSEN: `osso build --library` writes a shared library with a C interface, `.osso/dev/lib<name>.so` for a project. It offers each `pub fn` of the main module, and needs no `main`. A function with a type that has no form outside of the program is E0454. It also works with `--release` in a C host that loads the library locally and does not provide unwind symbols. `libosso_library.so` must be beside the command. Guide: [Osso in a Rust program](../wiki/libraries.md).
- [x] CHOSEN: `osso build --release [--contracts]` uses LLVM and writes `.osso/release/<name>` for a project.
- [x] CHOSEN: with `OSSO_PERF=1` in its environment, a program writes the names of its functions to `/tmp/perf-<pid>.map`, where `perf report` looks for them. `OSSO_PERF=lines` gives the source lines of a release build in place of the functions, because one large function, such as an interpreter, hides where its time goes. Without it, a program writes no file.
- [x] CHOSEN: `osso eval '<expression>'` prints the value. It imports standard and project modules that the expression names by their last segment, as in `store::load()`. A name that two modules have is not imported. As in `use` paths, spaces and line comments can appear on either side of `::`.
- [x] PROPOSED: dev panics print local values; production hides them. CHOSEN: a report shows the newest 10 calls with their positions, and the variables of the newest one. A variable that gave its value away at its last use is not in the report, and a field that did so shows `()`. Conditions of contracts and `assert` do not take values, so the report shows the values that they read.
- [x] CHOSEN: compiler arguments must be UTF-8. The arguments after `osso run … --` and those passed to a built executable are program arguments. If the program links `std::env::args_bytes`, they can contain non-UTF-8 bytes. Otherwise the launcher rejects such input with exit code 2 before `main`.
- [x] In dev program `run` and `build`, a reference to `std::env::args_bytes` in an omitted body still permits non-UTF-8 program arguments. Test: `only_a_program_using_byte_arguments_accepts_non_utf8_input`.
- [x] CHOSEN: each command names a wrong option or argument, and gives 2. `osso run --release` names `osso build --release`.
- [x] CHOSEN: a program exits with 0 on success, 1 when `main` returns an error, and 101 on a panic. A compile error gives 2. `main` takes no parameters and returns nothing or `() ! Error`; `check` also reports a wrong `main`, but not a missing one, because a library has none.

### test

- [x] USER: tests do not recompile huge amounts of code, and do not fill the disk with one large binary per test.
- [x] PROPOSED: the loader forks per test; there are no test binaries. CHOSEN: a test fails after 60 seconds (`--limit <seconds>` changes this), when it ends the program, or when a signal ends it. The processes that it started end with it.
- [x] CHOSEN: the temporary files of all tests (`fs::create_temp_dir`, and `TMPDIR` for other programs) are in one directory that `osso test` removes at the end. A test that fails leaves no files there.
- [x] PROPOSED: tests live in separate modules with access to private items. CHOSEN: `store.test.osl` tests `store.osl` and sees its private items; no other module can import it.
- [x] CHOSEN: a test is `test "name" { ... }`. `assert` shows the values of both sides on failure.
- [x] PROPOSED: a pass is reused when its dependencies did not change. Tests that use files, network or clock declare it and always run. CHOSEN: `test "name" uses files, network { ... }`; an undeclared use fails the test at run time, and the message has the complete list to write. The uses are `files`, `network`, `clock`, `processes`, `environment`, `input`, `random` and `libraries` (the project's Rust libraries); another name is E0441.
- [x] CHOSEN: the dependencies of a test are the functions, types and trait implementations that it can reach. Line changes and code that it cannot reach do not count. A saved pass applies only to the same `osso` command, Rust libraries and time limit. A project stores passes separately in `.osso/passes` (dev), `.osso/passes-release` and `.osso/passes-release-contracts`. A run replaces the passes for the selected tests in its mode. `--only` keeps the passes of other tests that still exist and have no declared uses. A filter that matches nothing leaves the file unchanged. A single file keeps none.
- [x] CHOSEN: `osso test [path] [--only <text>] [--counts]` prints failures, undecided checks and the summary. `--counts` adds [accepted input counts](proofs.md) for generated checks. It exits with 1 when a test fails, and with 2 when no test matches `--only`. Tests run in the directory where `osso` started. `store.test.osl` can use the private items of `store.osl`, but needs its own imports; `osso fmt` adds them. A file without a project can have such a test module beside it too.
- [x] PROPOSED: the checks before a push also test the optimized build: `osso test --release [--contracts]`. Without `--contracts`, the contracts are not checked, so their tests are not in the count. `.githooks/pre-push` runs it on `compiler/tests/optimized.osl`. The default Cargo dev and test profiles omit Rust debug information to reduce the bytes copied into Osso executables and libraries. Set `CARGO_PROFILE_DEV_DEBUG=2` for Rust source debugging. Osso panic reports and Rust debug assertions stay enabled in tests that use them.

### check

- [x] CHOSEN: When E0406 lists parameters for missing or extra arguments, show the parameter types known before checking the argument values against the parameters. These types can come from the receiver, explicit type arguments, or the expected result type. Do not infer parameter types from the unchecked argument values. Show `_` for an unresolved type. A type parameter of the enclosing function appears only if it is part of a parameter type at the call.
- [x] CHOSEN: In a parameter declaration, `name: mut T` (E0100) and `name: &mut T` (E0111) suggest `mut name: T`. Keep existing comments, avoid a second `mut`, and continue to later parameters. This edit does not apply to a function type such as `fn(mut int)`.
- [x] CHOSEN: When a call omits `mut`, E0407 shows how to change the caller's variable or use a local copy. Name the actual parameter in the copy, including when the call uses named arguments in a different order. Do not apply either choice automatically.
- [x] CHOSEN: An unexpected character (E0001) can suppress a syntax error (E0100 or E0101) at the next token in the same token stream. The file and each string interpolation have separate token streams. An E0001 outside an interpolation does not suppress a syntax error inside it. Help for a broken interpolation belongs to that interpolation.
- [x] CHOSEN: a missing or needless `}` gives one error, not one for each later method. The columns show where a function without its `}` ends.
  - [x] After recovery at a new declaration, a later missing-brace diagnostic must not point to a brace from the earlier incomplete body. If end of file follows method recovery and the enclosing `struct`, `enum`, `trait`, or `impl` still needs a `}`, point to the enclosing declaration’s opening brace.
  - [x] If a following `test "name"` starts a line at the same or lower indentation than the declaration of the open body, report E0100 at `test`: “the block before this test has no end”. Give help for the missing `}` and continue parsing at the test declaration.
- [x] CHOSEN: a missing name is one error in each module, with the number of other places. `--json` has each place.
- [x] CHOSEN: for the exact spelling `List::new()`, `Map::new()` or `Set::new()` with a known matching result type, E0404 offers `[]`, `[:]` or `Set::from([])` respectively. The same applies to `List::empty()`, `Map::empty()` and `Set::empty()`. Keep the example but give no edit for an unknown or incompatible type, arguments, explicit type arguments, a function reference, or a call with added whitespace, comments or a qualified type name.
- [x] CHOSEN: when `value.field(...)` fails as a method call with E0404, suggest `(value.field)(...)` only if the field is accessible at the call site and its type is a function after substituting the receiver’s type arguments.
- [x] CHOSEN: when a non-callable local hides a function, E0434 names the hidden function and suggests renaming the local. Parentheses around the local do not change this help.
- [x] CHOSEN: an error for an unknown field, parameter, variant or public name can suggest a similar name.
  - For an unqualified call or the final name in a call through a resolved module or type, omit the spelling edit if the closest name is not callable. Do not try a more distant spelling. For declared functions, the argument count, names, defaults and `mut` markers must fit. Function values and tuple variants need the exact number of plain positional arguments. Unit and record variants cannot replace a name called with parentheses. Use the same best-effort argument type check as for method edits. For a declared function, use explicit type arguments such as `::<int>` and reject excess ones. Do not infer new generic arguments for an edit. For an unqualified name, check the case of `Some`, `None`, `Ok` and `Err` first. For the `Some`, `Ok` and `Err` constructors, offer a spelling edit only for one positional argument with no name or `mut` marker. A local variable hides an outer function with the same name.
  - Do not suggest a `float` method edit from spelling alone: `tanh` and `tan` are different operations. Known equivalents such as `to_fixed` and `fixed` can still give an edit. Offer a method rename or a rewrite from a function call to a method call only when the receiver has that method and the argument count, names and `mut` markers fit.
  - This best-effort check rejects known conflicts in named types and their type arguments, tuple lengths and items, and function parameter counts, parameter types and results. Use type arguments already known from the receiver. Do not reject an edit just because a type is still unknown. The edit is not guaranteed to type-check.
  - An `int` fits `num` at a conversion site, including a list literal item or a map literal key or value. A stored `List<int>` does not fit `List<num>`, even inside another list literal or `Some`, or as the result of a closure. Only the built-in `Some` constructor without explicit type arguments can widen a payload from context, not a function that returns an `Option`. Function parameters and the success types of fallible results do not widen. Compare the success types without deciding whether the error sets match.
  - In a rewrite, the first value becomes the receiver. Keep the names and `mut` markers on the remaining arguments. If the arguments do not fit, show an example call.
  - Offer to remove a redundant method call such as `.clone()` only when it has no arguments. For a method written as a field, offer a `()` fix only if no arguments are required. Otherwise show a call with parameter names as help. For a function without `self`, show a call on the type. For a method named through its type, show the call on a value and a closure that makes that call. For `mut self`, show a call on a mutable variable instead. Do not suggest an edit to call a mutating method on a temporary, an immutable variable or a captured value.
  - For `List.sort_by`, show how to get a new list with one key or a tuple of keys.
  - A known mistake such as `random::int` or `time::Instant` gives the call to use instead. An unknown unqualified name with no specific help or spelling edit gets declaration or import advice. For a missing member, the error can list the available names. Module corrections and import suggestions exclude test files. A declaration in the current module needs no import. A name that is a function or a method of a type in the module gives this type: `regex::parse` gives `Regex::new(..)`.
- [x] CHOSEN: `osso --version` prints `osso` and the version of the compiler, and `osso --help` lists the commands. `osso <command> --help` and `osso <command> -h` show that command's usage, options and an example without starting the compiler stack or loading a project. After `osso run [path] --`, help flags belong to the program.
- [x] CHOSEN: `osso check [file or project]` reports all errors without a build. `--json` prints one object per line with byte offsets and the fix, for agents. It is not in the brief; `build` reports the same errors. Each command and each panic shows a file below the current folder with its path from there: `src/main.osl:3:11`. So a program that was built in its folder does not contain the place of that folder.

### fmt

- [x] CHOSEN: one style, no options. Formatting twice gives the same text, and formatting never changes the meaning or drops a comment. A comment before the closing bracket of a list stays in the list. A comment between two operands, conditions, steps of a pipe or method calls stays there, and each part then has its own line. A comment at another place inside an expression goes above the statement or element.
- [x] CHOSEN: indent by four spaces. Aim for 100 columns, counting Unicode scalar values, not bytes or screen cells. Include indentation and text that must follow on the line, such as `);`. A long token can exceed the target. An `if` expression with a single value in each branch can stay on one line when the expression itself takes at most 60 columns and the line fits.
- [x] CHOSEN: `fmt` puts an assignment that is a `match` arm or the body of a closure in a block: `Key::Left => { x -= 1; }`. It also writes `use a::b::{self, c};` as the two lines `use a::b;` and `use a::b::c;`. The messages of these two errors, and of a missing import that has only one meaning, name `osso fmt`: a new program had 27 such assignments in one check. Other syntax errors have no certain correction, so `fmt` reports them and does not change the file.
- [x] PROPOSED: `fmt` adds unambiguous imports and removes unused ones. CHOSEN: an import is added when exactly one public item or module of the project and `std` has the unknown name, and the import makes no cycle. In a test file, a name first means the item of the module that it tests, and then the item that this module imports. A test file also gets imports of private items of the module that it tests. The full name of a module in code, such as `std::time::now()`, is only for `use` (E0205): `fmt` writes `time::now()` and imports `std::time`, unless `time` already means something else. `fmt` removes unused names only from imports with no internal comments. It sorts names within those groups. It sorts and merges the whole import block unless a comment occurs from the first `use` through the end of the last import line. Comments inside a path or between `}` and `;` go after `use`, outside the list of names.
- [x] CHOSEN: a list of numbers that does not fit on one line has as many numbers on each line as fit. A list with other items, or with a comment, has one item on each line.
- [x] CHOSEN: when the condition of an `if` or a `while` breaks at `&&` or `||`, the `{` is on its own line, so that the block does not look like a part of the condition.
- [x] CHOSEN: `fmt` changes `let mut` to `let` when nothing changes the variable and the program has no errors. The compiler has no warnings: what a tool can correct needs no message.
- [x] CHOSEN: `fmt` writes a string expression with `{{` or `}}` and without an interpolation or an escape as a raw string: `"a {{ b"` becomes `r"a { b"`. It keeps the original spelling in patterns and test names.
- [x] CHOSEN: `fmt` formats all `.osl` files below the directory, also files that are not in the `src` of a project, such as examples. `check` reads only the program.
- [x] CHOSEN: `fmt --check` changes no file and exits with 1 when a file needs a change.

### Projects

- [x] CHOSEN: a project is a directory with `osso.toml`, which has `name = "app"`. `src/main.osl` is the module `app`, and `src/db/store.osl` is `app::db::store`. A single file is also a program. For a file in the `src` of a project, a command uses the whole project; `run` and `build` accept only `main.osl` there.

### Artifacts

- [x] CHOSEN: all artifacts of a project are in `.osso/`: one executable for each of dev and release, one object with its Rust libraries, and the passes of its tests. Each new one replaces the old one. This replaces the PROPOSED size-limited cleanup, because the directory does not grow with the number of builds.
- [x] CHOSEN: the object of the Rust libraries stays in its project. This replaces the cache per user: each project has its own crate, so there is nothing to share, and a cache would grow.
- [x] CHOSEN: `cargo run --release --example budgets` fails when the work of a build after an edit or the artifact size exceeds its budget in `bench/budgets.toml`. The work is the number of user instructions, because time depends on the load of the host. `.githooks/pre-push` runs this and all other checks before each push (`git config core.hooksPath .githooks`, one time for each clone). `.github/workflows/ci.yml` checks artifact size on a clean system for pushes to `master` and pull requests. Only the local hook checks instructions because the GitHub runners have no instruction counter.

## Implementation inventory

- `compiler/src/format.rs`, `compiler/src/format/`, `compiler/src/imports.rs`: the formatter and its imports
- `compiler/src/commands/`: the `check` and `fmt` commands
- `compiler/src/lower.rs`, `compiler/src/lower/`, `compiler/src/ir.rs`: the intermediate form
- `compiler/src/machine.rs`, `compiler/src/link.rs`, `compiler/src/image.rs`, `compiler/src/load.rs`: machine code, the program image, executables and the in-memory loader
- `compiler/src/project.rs`: project layout and module names
- `compiler/src/commands/test.rs`, `compiler/src/test_run.rs`, `compiler/src/reuse.rs`, `runtime/src/effect.rs`: the test runner, the keys of passes and the uses of tests
- `compiler/src/analysis.rs`: the order of the checks

## Tests asserting this spec

- `compiler/tests/programs.rs`: `run`, `build`, `eval`, exit codes, whole programs
- `compiler/tests/test_command.rs`: failures, uses, reuse of passes, private items
- `compiler/src/check/tests.rs`: the `direct_call_spelling_` tests and `a_module_call_spelling_edit_requires_a_callable_item` check direct calls, module calls, shadowed functions and argument compatibility. `a_type_member_call_spelling_edit_requires_matching_arguments` checks E0404 edits for associated functions and tuple variants. It also checks that a unit variant does not receive a call edit. `constructors_and_file_literals_need_plain_arguments` checks that calls such as `some(mut 1)`, `ok(x: 1)` and `err(mut 2)` get declaration or import advice instead of a spelling edit. It also checks rejection of argument markers on constructor calls and file inclusion calls.
- `compiler/src/project.rs` (test module): module names
- `compiler/src/format/tests.rs`: style, stability, meaning and comments
- `compiler/src/format/random.rs`: the same promises for random programs with random comments; `PROGRAMS` sets their number

## Known gaps (current cycle)

None known.

## Out of scope

- A package registry: it is not in the request.
