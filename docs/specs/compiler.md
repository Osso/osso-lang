# Compiler

The contract for the compiler, the runtime and the Rust library bindings. Source is in `compiler/` and `runtime/`. Marks (USER, PROPOSED, CHOSEN) have the meaning in [language.md](language.md).

## What it must do

### Speed and disk

- [x] USER: fast compilation is a main concern.
- [x] PROPOSED target, not a measurement: a one-line edit in a 50,000-line project builds in under 200 ms, excluding Rust libraries. Track it on every compiler change. Measured 2026-12-23 with `osso run` from process start (50,218 lines, 135 modules, 32 processors, all modules compiled again), while other work kept the host at a load of 34 to 45: in 25 series of 10 edits the best run was 103 ms, and the median was under 200 ms in 17 series (129 to 299 ms). So the target holds, except in part of the runs when the host is very busy. Six later series at a load of about 46 all had a median over the target (267 to 368 ms). The compiler did almost the same work in them: 1,060 to 1,125 million instructions, against 1,050 to 1,055 million before. So the load is the likely cause, but the time on a quiet host is not measured. After a change that took the compiler from 1,145 to 880 million instructions, the median was under 200 ms in 7 of 12 series at a load of 43 to 55 (146 to 292 ms), and the best run was 110 ms. So the time still depends on the load. The host changed its handling of huge memory pages at 18:13 on 2026-12-23 (defrag `defer` instead of `madvise`), so the times above do not compare with later ones. After that, with 886 million instructions, the median was under 200 ms in 8 of 12 series at a load of 29 to 39 (128 to 242 ms), and the best run was 86 ms. One series on a computer of GitHub (CI run 51433395486, other hardware) had a median of 171 ms and a best run of 166 ms.
- [x] CHOSEN: the benchmark project uses fixed source templates so runs compare. `build_speed` reports selection of standard modules and parsing together, then declarations, body checking, and dev code generation with linking. The byte count is the linked code section, not the executable size. `budgets` measures the full command with loading and execution.
- [x] CHOSEN: front-end and linking work has the same priority as the backend. Evidence: after a one-line edit in three small Rust CLIs built with `line-tables-only` debug information, the front end was 32-45% of rustc time, codegen 21-30%, and linking 23-24%. With `debug=2`, codegen was 39-46%.

### Front end

- [x] PROPOSED: the module is the compilation unit. Function signatures are explicit, so bodies check in parallel.
- [x] CHOSEN: each build compiles all modules, in parallel when the number of work items, available CPUs and stack budget permit. There is no cache of modules. This replaces the PROPOSED rule that a rebuild stops at a module whose interface is unchanged: a full build meets the target, and a cache would add files, disk use and stale states.
- [x] CHOSEN: `osso eval '6 * 7'` and a standalone `print(42)` run with an address space limit of 1152 MiB, without an allocator setting in the environment.
- [x] CHOSEN: the `osso` command uses the mimalloc allocator. With the allocator of the system, the threads waited for the memory map of the kernel: the median of `osso run` above was 217 ms instead of 158 ms, and it used 18% more user instructions.
- [x] CHOSEN: each thread of the compiler has the stack of an Osso program, 256 MiB, because the compiler calls itself for each level of the code. With the default of 2 MiB, a sum of 800 terms ended it with a signal. A sum of 25,600 terms works now. There is no fixed limit for the depth. On Linux, the compiler counts how many 256 MiB stacks fit in half the soft address space limit (`RLIMIT_AS`). It leaves one of those slots unused and sets the parallelism limit to at least one. This limit includes the calling thread, which also does the work when no new workers start. For example, at 1152 MiB, two stacks fit in half the limit. The compiler leaves one slot unused, so only the calling thread does the work. The budget caps new stack reservations. It does not guarantee that a worker can start or that half the address space remains free.
- [x] PROPOSED: errors state the exact fix, including for Rust habits such as `&`, lifetimes and misplaced `impl`.
- [x] CHOSEN: each diagnostic has a stable code, a location, the cause and the replacement text where one exists. `--json` gives the same data to agents.
- [ ] CHOSEN: When the lexer encounters a stray `\"` while scanning an interpolation, E0003 tells the user to write `"` without `\` only if the scanner has already read a `(` or `[` token in that interpolation. The opening token does not need to be adjacent to `\"` or still unmatched. Text inside a nested string or outside the interpolation, including text between doubled literal braces, does not count toward this check. A later block brace does not hide the error. Quote guidance does not offer to turn the interpolation into raw text. An enclosing interpolation retains this nested quote diagnostic or the error for an unfinished nested raw string.
- [x] CHOSEN: For an unresolved single-segment prefix `f64`, `float64` or `double` in a value or call, E0400 gives import help first if a matching import is available. Otherwise, for a recognized `float` member, E0400 gives direct help for that member instead of a prefix edit. For example, `f64::MAX` and `float64::MIN` get finite-limit literals, and `double::inf()` gets `float::infinity()`. This rule does not change the diagnostic for unrecognized members, multi-segment prefixes or 32-bit float prefixes in values or calls.
- [x] CHOSEN: For unresolved prefixes in record constructors and record or variant patterns, E0400 still gives import help when a matching import is available. It does not give direct `float` member help or suggest a prefix edit to a primitive type.
- [x] CHOSEN: For missing methods on `List`, E0404 suggests `partition_point` before equal items for `bisect_left` and `lower_bound`, and after equal items for `bisect`, `bisect_right` and `upper_bound`. Both examples specify the order of `sorted()` and tell callers of `sorted_by` to use the same keys. The `binary_search` and `binary_search_by` hints use a comparator against the target and check the optional item at the insertion index for a match.
- [x] CHOSEN: E0404 help for `str.isdigit`, `str.is_digit` and `str.is_numeric` states that its example checks ASCII digits. The expression rejects empty text.
- [x] CHOSEN: E0426 qualifies nested type names in missing error patterns. When the type is out of scope, E0426 and E0420 explain the missing import instead of giving an invalid arm or edit.
- [x] CHOSEN: E0401 suggests a missing function result type only if its names are in scope and all type arguments are known. It does not suggest `_` as a type.
- [x] CHOSEN: E0401 and E0411 qualify the names in a suggested fallible type, including its type arguments. If a name is unavailable, explain how to handle or declare the error without suggesting an invalid annotation.
- [x] CHOSEN: for integer `/=`, E0401 suggests `a = a.div(b);` only when repeating the target has no side effects. For an index that can change state, suggest saving it first and omit the edit.
- [x] CHOSEN: When the compiler infers the item type of a list and reports a mixed-item E0401, suggest a `List<Trait>` annotation only if all items other than `Never` share a declared trait with identical, fully resolved type arguments. Do not suggest traits from the module that defines built-in `Show`. Neither the trait nor any of its parent traits can have a method parameter whose type is or contains `Self`. Use names that resolve at the list site for `List`, the trait and all its arguments. Qualify a name with an imported module when necessary. If no trait meets these conditions, suggest an enum. For mixed map keys or values whose types the compiler infers, suggest an enum, not a list annotation.
- [x] CHOSEN: the parser recovers at statement and item boundaries, so one run reports all independent errors.

### Backends

- [x] PROPOSED: one shared copy of generic code in dev. CHOSEN: also in release, which replaces the PROPOSED specialization. Values are uniform words, so a specialized copy would do the same work: the time goes to allocation and runtime functions (measurements in [comparison.md](../wiki/comparison.md)).
- [x] CHOSEN: in a release build, a struct, a tuple, an enum value, an `Option` or a failure has no object when no operation needs the object: its fields are in variables, up to 8 words. The variants of an enum share these variables. This is also so for arguments and results: a function gets one more version for each combination that its callers use. A list, a map and a field of another value need the object. A closure has none when only the function that makes it calls it; the call then names its code. A runtime function whose result is an `Option` has a second form for this, which gives the value without the object. Measured in instructions: the `columns` port 0.68, `sort` 0.82, `js` 0.91, `zic` 0.94, `troff` 0.95, `jq` 0.97, `lua` 0.99. The build time and the size stay about equal.
- [x] PROPOSED: TPDE or a similar one-pass backend for dev, LLVM for release. CHOSEN: the release backend writes LLVM text and runs `clang`, which must be on the computer that makes a release build. Each compilation creates a private temporary directory. After `clang` returns, the compiler tries to remove only that directory (`release_leaves_an_existing_directory_alone`). CHOSEN: a one-pass x86-64 emitter in the compiler itself, because TPDE would add a C++ dependency and an adapter for our IR. Compare it with TPDE if codegen exceeds its share of the budget.
- [x] CHOSEN: dev code has line tables and local-variable locations only, no full DWARF types. Evidence: this level of debug information saved more rebuild time in the Rust CLIs than a change to Cranelift.
- [x] USER (2026-12-23): amd64 (x86-64) is the only processor target. CHOSEN: Linux is the only operating system. Processor-specific code stays in the emitter and the loader.
- [x] CHOSEN: in a release build, a `float` variable or intermediate result that arithmetic or a comparison uses is a plain number, normally in a register. It becomes a value only where it goes to a field, a list, a call or a closure. CHOSEN: a float of a usual size is then in the 64-bit word and needs no object. Measured in cycles against one object for each float: a list of 90,000 floats 0.14, the `mp3` port 0.63, `lua` 0.78, `awk` 0.86, dev builds of `floats` 0.60; the release build of `floats`, which only changes fields of five structs, 1.48. Code that is generic over its type still uses the runtime.
- [x] CHOSEN: when only the lowest bits of an `int` result have an effect, as in `(a * b).bit_and(0xFFFF)` and `(a + b) % 65536`, a release build does not test whether the result is a small int. The program gets the same value. Measured with the change that makes an int of up to 128 bits cheaper to store: the `lz4` port runs 23% fewer instructions to compress and 11% fewer to decompress.
- [x] CHOSEN: dev and release builds give the same results for every program in the test suite, including panics, their positions and the exit codes.
- [x] CHOSEN: `text.to_bytes()[index]` reads one byte without copying the text. An invalid index still reports the length in bytes.
- [x] CHOSEN: `text.to_bytes().get(index)` reads one byte without copying the text in either backend. The text is evaluated before the index, even when the index changes the original variable.
- [x] CHOSEN: An immediate `[index]`, `get(index)`, `first()`, `len()`, `all(test)`, `any(test)` or `count(test)` on `text.chars()` does not build a temporary list in either backend. For `text.slice(a..b).chars()[0]` (literal zero) and `text.slice(a..b).char_count()` with a direct range, neither backend copies the sliced text. Both bounds must be valid before the read, even when only the first scalar is used. Invalid indexing still reports the list length in Unicode scalars. `all` stops calling the predicate at the first failure, `any` at the first match. `count` tests every scalar. The direct chains `text.chars().take(n).join("")` and `text.chars().slice(a..b).join("")` with a literal empty separator do not make a list. A direct range can have an inclusive end or omitted bounds. Slice errors still report scalar positions and length.
- [x] CHOSEN: `for c in text.chars()` reads the text without making a list. This also applies to each direct `chars()` input of `for (i, c) in items.enumerate()` and `for (a, b) in left.zip(right)`. A single name for the pair does not qualify. This does not guarantee that the result needs no allocation. See [runtime](../wiki/runtime.md).

### Runtime

- [x] PROPOSED: automatic reference counting. CHOSEN: counts are non-atomic; each task owns its values.
- [x] CHOSEN: a panic frees the newest value of a function first. So the cleanup code of a release build is shared, and its size grows with the length of the function, not with the square of it.
- [x] CHOSEN: a panic frees all values of its task, so a file, a lock or a database of a Rust library does not stay open. Measured: program speed does not change; the compiler does 5% more work for a dev build and 31% more for a release build of `phone`, whose image is 4% larger.
- [x] CHOSEN: every value is one 64-bit word that describes itself, so generic code needs no hidden type arguments. This replaces the PROPOSED method tables in dev: one copy of generic code is enough without them. Format: [runtime.md](../wiki/runtime.md).
- [x] CHOSEN: `int` is a tagged 64-bit word: a 63-bit value or a pointer to a big integer. Overflow moves to the big form and never wraps.
- [x] CHOSEN: the runtime is a Rust library. It is built once and is part of the shared library object.

- [x] CHOSEN: a build has only the modules of `std` that the program names, directly or through other modules.

### Rust library bindings

- [x] USER: compile Rust libraries once, then rebuild only our code. CHOSEN: a project puts its Rust crate in `bindings/`. `osso` reuses the shared object in `.osso/bindings/` when the relative file paths, contents and bundled `osso-binding` sources match, even after a move. It skips directories named `target`. Binding builds reject symbolic links for `.osso` and `.osso/bindings` before cache lookup. On a cache miss they also require real directories for `.osso/osso-binding` and its `src`. Before publication, cleanup removes regular `.so` files in `.osso/bindings` unless a loaded source, test file, project manifest or scanned binding input resolves to them. On a cache miss, the build refuses to replace a support file or publish a shared object at an input path, including an intermediate file link. It does not replace a directory link with a build file. If it cannot inspect a destination for a reason other than a missing path, it stops before publication. Cargo uses a new private directory inside `.osso/bindings` and leaves existing directories there intact (`build_preserves_test_link_into_binding_target`). Support file writes replace the directory entry without modifying another name for the same file. Tests: `binding_support_writes_do_not_follow_links_into_sources`, `binding_support_writes_reject_symlinked_inputs`. After the build it tries to remove its own Cargo directory, including on error. If the tracked Rust binding inputs differ before and after Cargo runs, except for the crate's `Cargo.lock`, reject the build instead of caching the object for different inputs.
- [x] PROPOSED: Rust libraries are prebuilt in one shared object. Bindings expose owned, concrete types. CHOSEN: the libraries of `std` (HTTP, SQLite) are part of the `osso` command instead. A dev executable contains the shared object of its project.
- [x] CHOSEN: a Rust program can load a program in Osso as a library, so a Rust project can move one part at a time. Each library has its own copy of the runtime, so several versions can be in one process. Calls use the byte format of the bindings, and `osso-host` compares the types of both sides before the first call.
- [x] CHOSEN: `Live::refresh()` of `osso-host` rebuilds and loads the project when its manifest, Osso sources or binding crate files change. It ignores hidden source entries, directory symlinks under `src`, non-Osso source files and a `bindings` directory without `Cargo.toml`. It detects changed source bytes even if the file size and modification time stay the same. Rewriting identical bytes alone does not trigger a reload. After a failed build or a changed signature, `Live::get()` returns the error instead of old code.
- [x] CHOSEN: A bound function stays callable after reload and after the host drops `Live`. The host never unloads a library before process exit. When the dynamic loader rejects a file, the host releases its temporary descriptor.
- [x] CHOSEN: `docs/wiki/bindings.md` tells how to write one, and `examples/bindings` is a complete project that the tests run.
- [x] CHOSEN: a binding is a Rust function in `osso_binding::library!` and a declaration without a body in our language. The compiler compares both, with all structs and enums in them (E0135, E0450 to E0453). Data is copied; an `int` over 64 bits is a `ForeignError`.
- [x] CHOSEN: no Rust panic crosses the boundary; the wrapper turns it into `ForeignError`.
- [x] CHOSEN: tasks can share a foreign handle, for example a database connection. Rust checks this: a `Handle<T>` needs `T: Send + Sync`. This replaces the rule that a handle stays in its task, because the Rust compiler already proves the safe case. The value is dropped with its last reference.

## How it works

- [Generic scope lookup](../wiki/generic-scopes.md)
- [Runtime values](../wiki/runtime.md)
- The comment at the start of each file in `compiler/src/` describes its stage.

## Implementation inventory

- `compiler/`: the compiler
- `compiler/src/machine.rs`: the dev backend
- `compiler/src/llvm.rs`: the release backend
- `compiler/src/link.rs`, `compiler/src/image.rs`: the program image, which does not depend on its address
- `compiler/src/load.rs`: the in-memory loader
- `binding/`: the crate that Rust libraries use; `compiler/src/bindings.rs`, `compiler/src/foreign.rs`, `runtime/src/foreign.rs`: build, check and call
- `library/`: the runtime as a shared object; `osso build --library` adds the image of a program to a copy of it
- `host/`: the crate for a Rust program that loads such libraries
- `std-bindings/`: HTTP and SQLite
- `runtime/`: values, numbers, text, tasks, the functions of `std`, the border to compiled code

The compiler is written in Rust 1.100.1 (CHOSEN: installed, tested here, and it can load the Rust bindings directly).

## Tests asserting this spec

- `compiler/src/lexer.rs`: `escaped_quotes_in_parenthesized_interpolation_get_quote_help` checks E0003 quote guidance, brace guidance after doubled literal braces, and acceptance of the corrected spelling by the lexer.
- `compiler/tests/libraries.rs`: `binding_cache_rejects_inputs_changed_during_build` checks exit code 2 on a changed input, a fresh result on the next run and reuse on the third.

- `host/tests/rejected.rs`: `rejected_files_do_not_keep_open_descriptors` checks descriptor counts after repeated loader errors.
- `library/tests/host.rs`: `a_change_gives_the_new_code_or_an_error` checks new code, build and binding errors, recovery and a retained function after reload and drop.

- `compiler/src/check/tests.rs`: `a_mixed_list_names_the_trait_of_its_items`, `mixed_list_help_requires_identical_trait_arguments`, and `mixed_collection_help_requires_one_trait_for_the_whole_list` check E0401 help and the suggested annotations. The focused tests for name resolution at the list site are:
  - `mixed_list_help_names_a_directly_imported_trait`: uses the unqualified name of a directly imported trait.
  - `mixed_list_help_qualifies_a_trait_shadowed_by_a_local_trait`: qualifies the trait name with its module when a local trait has the same name.
  - `mixed_list_help_qualifies_a_trait_argument_visible_through_its_module`: qualifies the type argument with its module.
  - `mixed_list_help_suggests_an_enum_for_an_inaccessible_trait_argument`: suggests an enum when the type argument is not accessible.

  Each of the three annotation tests also checks that the suggested annotation produces no diagnostics.

  E0400 for unresolved prefixes:
  - `a_record_pattern_prefers_an_import_over_a_primitive_prefix` checks that a project import resolves the pattern.
  - `missing_binary64_prefixes_give_final_member_help` checks direct help for `f64::MAX`, `float64::MIN` and `double::inf()`.
  - `binary64_member_help_preserves_imports_and_other_prefix_diagnostics` checks that import help takes precedence, that the import resolves the path, and that unrecognized members, multi-segment prefixes and 32-bit float prefixes retain the prefix edit in the tested cases.
  - `a_record_constructor_does_not_suggest_a_primitive_prefix` checks that `f64::MAX {}` gets no float member help or primitive prefix edit, and that a project import can resolve the constructor.
  - `a_record_or_variant_pattern_does_not_suggest_a_primitive_prefix` checks that record, unit and tuple patterns get no float member help or primitive prefix edit.

  Missing function result advice:
  - `missing_result_help_requires_a_writable_type` checks that E0401 suggests `-> events::Failure<events::Detail>` and reports no diagnostics when that annotation is applied. For an empty list with an unresolved element type, it checks that E0401 asks for the full type after `->` without suggesting `-> List<_>`, and accepts `-> List<int>`. This test does not cover an out-of-scope name in missing function result advice.

  Fallible diagnostics and pattern visibility:
  - `fallible_mismatch_help_qualifies_the_combined_type` checks E0401 help and applies the combined fallible type as a variable annotation.
  - `try_help_qualifies_the_suggested_result_type`, `err_return_help_qualifies_the_suggested_result_type`, and `err_local_help_qualifies_the_suggested_binding_type` check E0411 help for `?`, `return Err(...)`, and a local `Err(...)` binding. All four annotation tests check module qualification of the error type and its nested type argument, and expect no diagnostics after applying the annotation.
  - `error_patterns_qualify_nested_arguments` checks that E0426 qualifies both names in `Err(e: events::Failure<events::Detail>)` and expects no diagnostics after adding the arm.
  - `pattern_suggestions_use_an_imported_module_when_the_type_is_not_in_scope` checks E0426 arm suggestions for a module-qualified enum variant and error type, and the E0420 replacement for a bare variant name.
  - `imported_functions_do_not_bring_their_error_types_into_scope` checks that importing only functions does not make their error enum available by name. E0401 and E0411 give help without an invalid annotation, E0426 asks for the missing types without suggesting an invalid arm, and E0420 asks to bring the enum into scope without giving an edit. It does not test whether an inaccessible covered case leaves a different, writable missing arm available as a suggestion.
- Test modules in `runtime/src/`
- `compiler/tests/programs.rs`: every program in dev and release, panics in both. `compiler_stacks_leave_room_for_lowering_under_one_gib` checks that `osso test` compiles a source file with 32,768 generated functions and passes its one test under a 1 GiB address space limit. It does not assert a worker count.
- `compiler/src/lower/tests.rs`: `a_single_character_lookup_emits_no_list_construction` compares the emitted runtime targets with `char_at`, `byte_at` and `char_count`. `compiler/tests/programs/utf16.osl` checks the values and evaluation order. `a_char_list_index_outside_the_text_panics_in_both_modes` checks both list and byte bounds messages, source positions, and visible variables.
- `compiler/tests/libraries.rs`: Rust libraries in both
- `compiler/examples/build_speed.rs`: a measurement, not a test

## Known gaps (current cycle)

None known.

## Prior evidence

Read on 2026-12-23. These two files are not in this repository.

- `rust-fastbuild.md`, conclusions 2 to 5: phase shares and the effect of debug information, as cited above. They cover github-cli, slack-cli and browser-cli.
- `rust-fastbuild.md`, line 4343: in the simulator, Cranelift cut median rebuild wall time by 33%, but XML tests took 61% longer.
- `rust-fastbuild.md`, conclusion 6: mold was slower than rust-lld in every interleaved sample there. That host was loaded, so measure again before a linker is chosen.
- `rattle.md`: only setup results. It has no data about the Rattle design ideas that the brief names, so those stay unverified.

## Out of scope

- Other processors (USER decision above) and other operating systems.
- Self-hosting: it is not in the request.
