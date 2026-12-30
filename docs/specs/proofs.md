# Contracts and proofs

The contract for `requires`, `ensures` and `osso prove`. Marks (USER, PROPOSED, CHOSEN) have the meaning in [language.md](language.md).

## What it must do

- [x] USER: the proof system is optional and used when needed; normal iteration skips it.
- [x] PROPOSED: functions can have `requires` and `ensures` contracts. CHOSEN: when a function omits the result type, its contracts follow the parameters directly, as in `fn f(busy: bool) requires !busy {}`. Contract expressions must be pure; `result` names the return value in `ensures`.
- [x] PROPOSED: tests check contracts on generated inputs. CHOSEN: `osso test` calls each `pure` function of the project that has a contract with up to 500 inputs that meet its `requires`. Any panic is a failure, also a broken `requires` of a function that it calls. A failure prints the smallest input found. Each run generates candidates in the same order, so there is no seed to print. The number tried can vary.
- [x] CHOSEN: when a check had fewer than 20 inputs that meet `requires`, the report says `too few inputs` with their number. A check tries at most 10,000 candidates. It checks the two-second limit after a call returns or rejects an input, not during the call. Half of the inputs are small, and a number is often near another number or a length of the same input, because `requires` often compares them. Random inputs almost never meet `key.len() == 32`, so half of the inputs also use the numbers above 8 that `requires` names, and their sum, as lengths and as near numbers. This is not a pass and does not change the exit code.
- [x] CHOSEN: numbers are between -100 and 100, because an `int` never overflows and large numbers make loops long. A function is left out when it is not `pure`, has type parameters or `mut` parameters, or takes a function, a trait value or a range. `osso test` does not list these functions. A struct gets any values in its fields, so its rules must be in `requires`.
- [x] CHOSEN: dev builds check contracts at run time; release builds do not, unless `--contracts` is given.
- [x] PROPOSED: `osso prove <function>` translates to an SMT solver and/or Lean. CHOSEN: SMT, with the installed command `z3`. `int` and `num` are the solver's exact integers and reals, which avoids overflow reasoning. `osso prove --all` takes every contract. The exit code is 0 only when all are proved, 1 when one is disproved, and 3 when none is disproved but some are unknown. These codes describe completed checks. A command error, such as a missing solver, is not a verdict.
- [x] CHOSEN: the result is `proved`, `disproved` with a counterexample, or `unknown` with the reason. `unknown` is never shown as success.
- [x] CHOSEN: a counterexample is run through the compiled function before it is reported, and made smaller. If replay does not confirm a contract violation, the result is `unknown`. This includes inputs that do not meet `requires`. If the solver's example cannot be represented as an Osso input, the report says so instead of claiming that the function ran. When the solver gives no answer, the function runs with generated inputs as in `osso test`, and a failure is a counterexample too.
- [x] CHOSEN: `prove` can replay solver inputs that contain `bytes`, including bytes that are not valid UTF-8.
- [x] PROPOSED: unproved builds stay memory-safe. No optimization uses a contract as a fact, proved or not.
- [x] PROPOSED: each result lists the trusted assumptions of the Rust wrappers that it depends on. CHOSEN: a `proved` result lists the functions whose models it trusts, including methods written in Osso and the modeled mutators `List::push`, `Map::insert`, and `Map::remove`. A call of a Rust library gives `unknown` unless it has a proof model.
- [x] PROPOSED: purity is visible in signatures, and panics and floats have exact definitions. CHOSEN: a proof also shows that the function does not panic when `requires` holds.
- [x] CHOSEN: a call of a function with a contract uses only its contract, and `prove` proves that contract too. In a contract, a call of a function with a contract gives no facts, except that equal arguments give equal results; if not, a contract could prove itself. A recursive function needs a contract. The report then says that it assumes that every call ends and that the stack is large enough, because `prove` does not show this.
- [x] CHOSEN: `prove` names every contract of the project. One that it cannot take, for example of a function that is not `pure`, is `unknown` with the reason.
- [x] CHOSEN: a contract is checked in the body of its function, so a function without a body cannot have one. An implementation of a trait has its own contract, not that of the default method.
- [x] CHOSEN: `prove` knows `all`, `any`, `filter`, `find`, `position` and `map` of a list, and `map`, `and_then` and `is_some_and` of an `Option`, when the argument is an inline closure, a function name, or an immutable local initialized directly with that function name (`let f = positive; xs.all(f)`). In both named forms, the function must have an Osso body and exactly one parameter. The proof trusts these methods and checks the callback only for a present value. A callback that has or uses a contract gives `unknown` outside a contract. Inside a contract the rule for equal arguments applies, not the callback's `ensures`. Only the methods listed here accept the local binding as a callback. An alias such as `let g = f`, a mutable callback binding or assignment to a callback binding, and general use of a function as a value remain unsupported. Nested list `map`, `filter`, `find` and `position` give `unknown` when the inner callback can return. When it cannot return, only the empty result is needed. Its type must still be supported: an inferred `List<Never>` gives `unknown`.
- [ ] CHOSEN: The same methods accept an immutable local initialized directly with a closure that has exactly one parameter, for example `let f = (x: int) => x > limit; xs.all(f)`. The closure uses the values it captured when the local was bound. A later assignment to a captured variable does not change the value the callback reads. This does not add support for general function values.
- [x] CHOSEN: `find` and `filter(...).first()` give the first matching item. `position` gives its zero-based index. If no item matches, all three give `None`. The proof knows which values a `filter` result contains, but does not in general know their counts or their order after the first match. For `all`, `any`, `find` and `position`, a panic in the predicate matters only if the search reaches that item. `filter` checks every item. An empty list or `None` does not call the callback, even if that callback always panics. The prover must still translate the callback.
- [x] CHOSEN: about `byte_len` of a text, `prove` knows that each character has 1 to 4 bytes and an ASCII character has 1, the length of a literal, and the length of a sum. It does not know the bytes of each other character, so a wrong contract can give `unknown`.
- [x] CHOSEN: each item of a list has a wrapper in the terms for Z3, because Z3 can call a possible case impossible when a sequence is directly in a sequence ([issue 11545](https://github.com/Z3Prover/z3/issues/11545)). Without it, 2 of 1,020 random contracts were `proved` but false. With it, none of about 10,000 was.
- [x] CHOSEN: contradictory `requires` give `unknown`, not `proved`.
- [x] CHOSEN: Outside callbacks, `prove` can show that `str.replace` returns the source unchanged when the pattern is absent. For a one-character pattern and a one-character `contains` query on a tracked result, it can use retention, removal, and introduction facts through replacement chains. A later step can put back a character that an earlier step removed. See [partial text replacement](../wiki/proofs.md#partial-text-replacement) for the limits of chain tracking.
- [x] CHOSEN: `str.split` panics on an empty separator. `prove` checks for this panic before modeling the return value.

- [x] CHOSEN: `prove` models `std::binary::read`. The call returns `Some` with the decoded integer when the complete word fits at the zero-based byte offset. It returns `None` without panicking for a negative offset or insufficient bytes. A proof that uses this model lists `std::binary::read` among its trusted functions.

- [x] CHOSEN: `prove` checks that `num.fixed` precision is in `0..=u32::MAX` before it models the result. The result has at least `precision + 1` characters. For literal precision `0..=38`, the model determines exactly when the result starts with `-`. For larger valid literals and symbolic precision, a leading `-` requires a negative input, and an input at or below `-0.5` guarantees a leading `-`.

- [x] CHOSEN: for supported `List<T>` values, `pop` returns `None` and leaves an empty list unchanged, or returns `Some` of the old last item and leaves the preceding items in order. A proof that uses the model lists `List::pop` as trusted.
- [x] CHOSEN: `prove` models `List<str>.join` only for the cases below. A proof that uses the model lists `List::join` as trusted.

### What `prove` knows

| Part | Known | `unknown` |
|---|---|---|
| Types | `bool`, `int`, `num`, `float`, `str`, `bytes`, `List`, `Map` inputs, `Option`, tuples, structs, enums, errors and unions | sets, ranges as values, functions and traits as values, type parameters of the proved function, text literals with characters above U+2FFFF |
| Control | `if`, `match` with all patterns and guards, `let`-`else`, `?`, `return`, assignment to fields, list items and map entries, recursion with a contract | `for`, `while`, `loop`, `match mut`, `= mut` |
| Operators | all on `int` and `num`; `+ - * /` and comparison on `float`; `+` on text and lists; text interpolation of `str` expressions; `==` and `!=` on text and on lists without floats or maps | `%` on `float`, order of text, `==` and `!=` on maps or on values that contain a float or a map, interpolation of non-`str` values |
| Functions | `div abs min max floor ceil is_nan is_finite`, `is_empty char_count byte_len contains starts_with ends_with` of text, `len is_empty get first last take skip push` of lists, `contains` of lists without floats or maps, `is_some is_none unwrap_or or or_error`, `is_ok is_err`, the callback methods above | `fold`, `show` of a number |
| Equality of `filter` results | Outside callbacks, for lists with supported equality, two tracked `filter` results are equal if their source sequences are equal and their predicates make the same keep-or-drop decision at every source index. This proves equality of the full results, including order and duplicate counts. | Membership alone does not establish equality. The exact count of each value and the order after the first match are not known in general for an arbitrary `filter` result. |
| Byte sequences and slices | `bytes` literals, equality, `len`, `is_empty`, `get` and read indexing; `bytes.slice` and `List.slice` with a direct range, including omitted ends and inclusive upper bounds. Out-of-bounds indexing panics; `get` returns `None` for the same index. A slice outside `0 <= start <= exclusive_end <= len` panics. | Byte assignment, text slices, stored ranges |
| `std::binary::read` | All eight integer formats: `U8`, `I8`, `U16`, `I16`, `U32`, `I32`, `U64`, `I64`. Both `Order::Little` and `Order::Big`, including symbolic format and order. Signed formats use two's complement. A word that ends at the last byte fits. | Other `std::binary` calls such as `pack` and `read_float` are not covered by this model. |
| `num.fixed` | Precision bounds, minimum character count, and [partial leading-minus reasoning](../wiki/proofs.md#partial-fixed-decimal-formatting) | Exact formatted text, exact length in general, and the exact leading-minus threshold for larger or symbolic precision |
| `str.replace` | Unchanged text when the pattern is absent; partial single-character `contains` reasoning on tracked results outside callbacks | Calls inside callbacks; in general, exact result text, length, prefix, suffix, and substring changes after a match, including with empty or longer patterns |
| `str.split` | Outside callbacks, with a nonempty separator: no match gives `[text]`; a match gives 2 to `text.char_count() + 1` parts. The result is always nonempty. | Return values inside callbacks; in general, exact part count and contents when the separator matches. A confirmed panic can still disprove a contract. |
| `List<str>.join` | Any separator for empty and singleton lists. Joining `str.split` output with the same nonempty separator recovers the source. With an empty join separator, the model relates a `push` to the old join and the appended item, and a supported `map` of `item +` a literal text suffix to the original items with that suffix after each item. | General multi-item joining, recovery with a different split separator, nonempty join separators for the push and map rules, and callbacks other than the literal-suffix form for the map rule. `str.split` return values are not modeled inside callbacks. |
| Map literals and `Map::from` with a literal list of pairs | Empty and single-entry literals with supported types, including in callbacks; literals with two or more entries outside callbacks for keys with modeled equality | Literals with two or more entries inside callbacks or with keys without modeled equality |
| `Map::from` with a nonliteral list outside callbacks | The entries equal the input list, or the map is nonempty and shorter. Empty and single-entry lists therefore keep all entries. | Which keys repeat and which values survive when the map is shorter; construction from a nonliteral list inside callbacks |
| Map writes | Outside callbacks for keys with modeled equality, `m[key] = value` and `m.insert(key, value)` replace the entry in place if the key exists, or append at the end and increase the length by one if it does not. `insert` returns the old value as `Some`, or `None` for a new key. `remove` returns the old value as `Some`, decreases the length by one, and preserves the order of the remaining entries, or returns `None` without changing the map for a missing key. Compound assignment and writes through an entry require that key to exist. | Writes inside callbacks or for keys without modeled equality |
| Map access | `len`, `is_empty`, `entries`; `keys` and `values` outside callbacks: one item per entry, in insertion order, with repeated values kept; no key equality check for either view; `has`, `get` and read indexing outside callbacks for keys with modeled equality. To prove `m[key]` does not panic, the prover must show that the key is present, for example from a guard `m.has(key)`. | `keys` and `values` inside callbacks; `has`, `get` and read indexing inside callbacks or for keys without modeled equality |
| Observed map key positions | Outside callbacks, for keys with modeled equality, a valid read of an `entries()` or `keys()` view through indexing, `get`, `first`, or `last` identifies the key's position in the map that produced the view. This lets `prove` rule out equal keys at distinct observed positions in that map. | Uniqueness at unobserved positions; no position fact for a missing item, `values()`, or keys without modeled equality |

## How it works

- [Proofs](../wiki/proofs.md)
- [Binary integer reads](../wiki/proofs.md#binary-integer-reads)
- [List pop and partial text joining](../wiki/proofs.md#list-pop-and-partial-text-joining)

## Implementation inventory

- `compiler/src/lower.rs`: the checks at run time; `compiler/src/link.rs`: `Mode` and the functions to check
- `runtime/src/contract.rs`: generated inputs
- `std/binary.osl`: binary read signature and enums; `runtime/src/binary.rs`: runtime read and shared format table
- `compiler/src/prove.rs`, `compiler/src/prove/closures.rs`, `compiler/src/prove/solver.rs`, `compiler/src/commands/prove.rs`: `prove`

## Tests asserting this spec

- `compiler/tests/programs.rs`: a broken contract in dev, and in release with and without `--contracts`
- `compiler/tests/test_command.rs`: generated inputs
- `compiler/tests/prove_command.rs`: all three results, trusted model names, generated checks of the proof laws, and replay of false claims about text replacement, binary reads, and decimal signs.
- `compiler/tests/prove/maps.rs`: observed key positions, repeated values and ordinary list pairs, missing keys, insert and removal order, and unsupported map equality.
- `compiler/src/prove/solver.rs`: `reads_byte_witnesses` checks empty and nested byte sequences, hexadecimal and binary byte literals, and rejection of invalid witness terms.
- `compiler/tests/prove_command.rs`: `named_callbacks_use_their_own_parameters` covers direct named callbacks; `local_named_callbacks_resolve_by_scope` covers distinct bindings in list branches, an `Option` proof and counterexample, and `unknown` for assignment and aliases.
- `compiler/tests/prove_command.rs`: `invalid_slices_and_non_utf8_inputs_are_replayed` checks that solver inputs reproduce an out-of-bounds inclusive list slice and a false byte contract with `b"\xff\x00"`, even though `osso test` does not find either failure.
- `compiler/tests/contracts/laws.osl`: `byte_at` checks `get`, indexing, byte values from 0 to 255, and emptiness; `byte_slice` and `list_slice` check slice length, first item, and equivalent direct ranges with omitted or inclusive bounds. `map_entries` checks the ordered views; `assign_key` checks the written value and conditional length change; `overwrite` checks replacement in place during construction; `insert_key` checks the previous and written values with named arguments in reverse parameter order; `remove_key` checks the previous value, key absence, conditional length decrease, and unchanged entries on a miss; `escape_text` checks removal of three characters and retention of `é` through a replacement chain

- `pop_leaves_prefix`, `split_join`, and `split_lines` in the same fixture check the removed item, the remaining prefix, and two ways to reconstruct split text. `split_lines_replays_dropped_final_text` checks the failure when the last part is missing.
- `distinct_entry_keys`, `distinct_keys`, and `distinct_key_reads` check observed key positions. Repeated values and ordinary lists of pairs do not have a uniqueness guarantee.

## Known gaps (current cycle)

- [ ] Loops need invariants, and the language has no form for them.
- [ ] The prover does not enforce uniqueness for unobserved keys of a symbolic map input. If it cannot represent a solver witness as an Osso input, or replay does not confirm a violation, the result remains `unknown`.
- [ ] `prove` does not model functions as general values. The callback forms above are exceptions only for the listed methods.

## Out of scope

- Proofs about the Rust code behind the bindings; it is a listed assumption.
