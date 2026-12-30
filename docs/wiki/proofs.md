# Proofs

How `osso prove` works. The contract is in [proofs.md](../specs/proofs.md).

1. **Execute.** `compiler/src/prove.rs` runs the typed tree of a function on symbols. Each value is a term of SMT-LIB, and each way through the function has a list of facts.
2. **Ask.** At each place that can panic, and at each `ensures`, it asks Z3 for values that meet the facts and break the condition. No values: the condition becomes a fact. Values: a possible counterexample.
3. **Call.** A function without a contract becomes a part of its caller. For a function with a contract, the caller must meet `requires` and then knows only `ensures`. This makes recursion an induction, so it assumes that the calls end.
4. **Check the example.** The values become arguments of the compiled function. Only a real panic gives `disproved`.

## Terms

- Structs, enums, tuples and failures are SMT data types with one constructor per variant. `List<T>` is `(Seq (Box T))`.
- A `Map<K, V>` uses the same sequence as its `entries()` list of `(K, V)` pairs. For supported key and value types, `len()` is the sequence length, and `is_empty()` checks whether that length is zero. The sequence preserves iteration order. For symbolic map inputs, the solver constrains observed key positions but does not enforce uniqueness for unobserved keys. Replay cannot build a map witness from a sequence with duplicate keys: the decoded map has fewer entries than the sequence. An unrepresentable witness or a replay that does not confirm a violation gives `unknown`. Map equality ignores entry order, so comparisons of maps or values that contain maps give `unknown`.
- Map literals and `Map::from` with a literal list of pairs use the same sequence construction. For a map literal, the prover evaluates the entries in source order, with the key before the value. For `Map::from`, it evaluates the list items in source order. An item can be any supported expression that gives a pair, not only a tuple literal. The prover evaluates all entries before it builds the map, even if a later entry replaces an earlier one. A new key appends its pair. An equal key replaces the pair at its original position. After the first pair, construction uses the same position search as lookup. See [map construction coverage](../specs/proofs.md#what-prove-knows) for its limits.
- If the argument to `Map::from` is not a list literal in the typed tree, the prover gives the result a fresh sequence symbol. For the result `m` and input `p`, it asserts `(or (= m p) (< 0 (seq.len m) (seq.len p)))`. The equality compares the full sequences, including order. The shorter branch constrains only length: it does not require the input to have duplicate keys or the output to contain any input pair. Even a `requires` that equates `p` to a literal with distinct keys does not rule out this branch. If a solver example uses that branch but replay does not confirm a failure, the result is `unknown`.
- `keys()` and `values()` use the `List::map` proof model on the entry sequence. The prover selects field `0` or `1` of each pair. It gives the result a fresh list symbol, constrains its length to the entry count, and equates the item at each index to the selected field at that index. It does not run a callback or compare keys to build the view. Inside a callback, the prover cannot create that fresh result symbol, so the view gives `unknown`.
- Outside callbacks, `compiler/src/prove/closures.rs` tracks `entries()` and `keys()` views against the map snapshot that produced them, if the key type has modeled equality. Indexing, `get`, `first`, and `last` use `list_read`. For each read, it adds the fact that if the index is in bounds, the position function for the snapshot and the key at that index returns that index. Since the function returns one position for the same map and key, two distinct valid observed indices cannot have equal keys. There is no corresponding fact for `values()` or a general uniqueness constraint over all indices.
- `has`, `get` and indexing search for the first entry whose key matches. On a miss, `has` gives `false`, `get` gives `None`, and indexing panics. The first match agrees with every real map because each key occurs only once.
- Index assignment and `Map::insert` use the same update as map construction. The prover replaces the first matching pair in place or appends the pair at the old sequence length. Index assignment does not need the old value. `Map::insert` returns the lookup result from before the write. The prover evaluates mutator arguments in source order, then puts them in parameter order.
- The first position is a function of the entry sequence and key. Equal inputs give the same position, even when a tuple holds the updated map. A negative position means the key is absent. After an insertion or replacement, the prover tells Z3 the position of the written key, which pair is at that position, and that the sequence length increases by one only when the key was absent.
- `Map::remove` uses the position in the old sequence to select the return value. On a match, it joins the prefix before that position to the suffix after it. On a miss, it keeps the old sequence. On the current execution path, it tells Z3 that the key is absent from the result and that the length decreases by one only on a match. The absence fact relies on unique keys in runtime maps. It does not add a general uniqueness constraint to symbolic map inputs.
- Compound assignment such as `m[key] += n` reads the old value before it computes the new one. A write through an entry, such as `m[key].field = value`, reads the entry before it rebuilds the containing value. Both reads check that the key exists and can panic if it is absent. The prover writes the rebuilt values back to the base variable. See [map write coverage](../specs/proofs.md#what-prove-knows) for its limits.
- The two sides of an `if` become one way again when each has one result. Without this, the number of ways would double at each `if`.
- In the [modeled callback methods](../specs/proofs.md#what-prove-knows), a callback can be an inline closure, a function name, or an immutable local initialized directly with either form. These methods pass one argument. For local bindings, the prover records the initializer by body and local ID and resolves it in the current frame. Direct positional calls use the same lookup, but accept only the local form. They do not follow aliases or resolve mutable bindings, parameters, or arbitrary function values. An immediate closure is not supported as a direct callee: it would need to capture before argument evaluation.
- When the prover binds a local directly to a closure, it saves the current local value terms in the proof state. A direct call first evaluates its arguments in source order in the caller. The closure starts with the saved terms, then binds its parameters to the argument values. A method callback binds its one parameter to the item; an inline callback uses the current locals instead of a saved snapshot. The body starts with the facts at the call site, after argument evaluation. The prover joins normal results and explicit returns at the body boundary. For `?`, the closure frame supplies the closure's result type. Only the resulting path facts and value pass back to the caller; the caller keeps its locals and captures as they were after evaluating the arguments.
- For a named initializer, the prover specializes the named target in the current frame, resolves its Osso body, and binds arguments to that body's parameters. Native targets through locals do not have an Osso body to resolve. The same specialized target supplies the body, result type and contracts. The normal call machinery checks `requires` and uses `ensures` when there is a contract, or runs the body otherwise. A direct call does not itself enter the modeled callback context, so it does not impose the callback-only restrictions.
- For `Option`, only the `Some` case needs its value. For a list, the prover executes it once, for an item at any index. If the callback returns a value, that value is a term that contains the name of this item, and `forall` over the indexes gives the facts about the result. So a part of such a term gets no name of its own: the name would mean one item, not each of them.
- A search checks a possible panic after it knows the predicate. It requires that every earlier item continued the search. Nested searches add their own conditions. If no predicate result is available, the prover can still check the first item for a panic.
- The prover distinguishes a callback with no normal exit from one it cannot translate. After it checks for panics, it uses the result for an empty list or `None` if the callback has no normal exit. A translation failure still gives `unknown` if the panic checks do not disprove the contract.
- Supported list comparisons use sequence equality. Outside a callback, the prover also tells Z3 that two lists are equal if their lengths and the items at each index agree. This lets Z3 use the facts about the items of `map`. When both terms are tracked `filter` results, `lists_equal` adds a second sufficient condition: the source sequences are equal, and the two predicate terms give the same Boolean result at every valid index of the first source. Equal sources have the same item at each index, so the prover applies both predicates to that item. The filters keep the same occurrences in the same order, including duplicates. This rule does not give the exact count of each value in an arbitrary filter result. Membership alone is not sufficient: `[1, 2, 1]` and `[1, 2]` have the same members and first item but different counts, and `[1, 2, 3]` and `[1, 3, 2]` also have the same counts but a different order.
- Z3 often cannot decide what a list has at an index after a change. So the prover remembers each change and resolves the index itself.
- `mod` and `div` of SMT-LIB round in another way than `%` and `div` for a negative divisor; the terms correct this.

## Byte reads and direct slices

| Operation | Proof model |
|---|---|
| `bytes` inputs, literals, `==`, `!=`, `len`, `is_empty` | Bytes use `(Seq (Box (_ BitVec 8)))`. Literals use one boxed 8-bit value per byte. Equality compares the full sequence in order. Length and emptiness use `seq.len`. |
| `data[i]`, `data.get(i)` on `bytes` | Both select the byte with `seq.nth`, unbox it, and convert it to an unsigned `int` (`0` to `255`). Indexing checks `0 <= i < len` as a panic condition. `get` returns `Some` within those bounds and `None` otherwise. |
| `bytes.slice` and `List.slice` | The argument must be a direct range in the typed tree. An omitted start becomes zero. An omitted end becomes the receiver length; an explicit inclusive end becomes `end + 1`. The prover checks `0 <= start <= exclusive_end <= len` before using `seq.extract` with length `exclusive_end - start`. Equal bounds give an empty slice. |
| Byte assignment, `str.slice`, stored ranges | These give `unknown`; they do not use the direct slice model. |

For replay, `compiler/src/prove/solver.rs` decodes `seq.empty`, boxed `seq.unit` values, and `seq.++` into Osso `bytes`, including byte values nested in other inputs. Each boxed byte is an eight-bit hexadecimal or binary literal. The decoder preserves byte order and does not interpret the bytes as UTF-8. If it cannot decode a witness, it does not run that witness. See the [test coverage](../specs/proofs.md#tests-asserting-this-spec).

## Binary integer reads

`compiler/src/prove.rs` recognizes the native `read` in `std::binary` by module and name. It uses `FORMATS` from `runtime/src/binary.rs` for each format's byte width and signedness. A literal format selects one case directly. A symbolic format uses a conditional term that selects the case by enum variant.

For a width of `size` bytes, the result is `None` unless `0 <= at <= data.len() - size`. On a fit, the prover selects and unboxes `size` consecutive bytes. It concatenates them in input order for `Order::Big` and in reverse order for `Order::Little`. It converts the resulting bit vector to an unsigned integer `w`. For a signed format of `n` bits, it subtracts `2^n` when `w >= 2^(n - 1)`. The result is `Some` of that integer. A read that does not fit is not a panic condition.

A proof that uses the model lists `std::binary::read` as a trusted function. See [binary read coverage](../specs/proofs.md#what-prove-knows) for the supported calls.

## Partial fixed decimal formatting

In `53054cc`, `compiler/src/prove.rs` checks `0 <= precision <= u32::MAX` as a panic condition before it creates a fresh SMT string for `num.fixed`. It requires `str.len` to be greater than `precision`, so the string has at least `precision + 1` characters.

For literal precision `p` from 0 through 38, `10^p` fits in `u128`. The string starts with `-` if and only if `2 × 10^p × value <= -1`. An exact negative half-unit rounds away from zero, so it retains the minus sign. For larger valid literals and symbolic precision, the prover uses two weaker facts: a leading `-` implies `value < 0`, and `value <= -0.5` implies a leading `-`.

The model does not compute digits, separators, or exact length in general. See the [proof contract](../specs/proofs.md#what-prove-knows).

## List pop and partial text joining

`dde9200` models `List::pop` as a write of the sequence prefix before the last item. On nonempty input, it returns `Some` of the old last item. On empty input, the prefix remains empty and the result is `None`.

`b451736` represents `List<str>.join` with a solver function of the list and separator. A join call constrains an empty list to `""` and a singleton to its sole item, for any separator. There is no general rule that computes the join of a longer list. The model adds these relations:

- Outside callbacks, `str.split` checks that the separator is nonempty. Joining the parts with that same separator recovers the source. The source also equals the joined prefix followed by the separator if the prefix is nonempty, then the last part.
- When a supported `List::map` callback translates to the item plus a literal text suffix, joining the mapped list with `""` gives the original items with that suffix after each item, including the last. This rule does not cover arbitrary callbacks, captured or computed suffixes, or a nonempty separator for the mapped result.
- After `List<str>.push`, joining with `""` gives the old empty-separator join followed by the pushed item. There is no corresponding push rule for nonempty separators.

The `split_lines` law in [the proof fixtures](../../compiler/tests/contracts/laws.osl) proves `result.join("") == text`. It splits on a newline, pops the last part, appends a literal newline to each remaining part, and pushes the last part only if it is nonempty. This result does not establish general joining.

## Partial text replacement

At run time, `str.replace` replaces all matches. In `compiler/src/prove.rs`, each modeled call outside a callback creates a fresh SMT string term and records its source, pattern, and replacement text under that term. The only direct constraint on the result string is that it equals the source if SMT `str.contains` says the pattern is absent. Inside a callback, the prover cannot create the fresh symbol, so the call gives `unknown` if no failure is confirmed.

When `result.contains(part)` receives a recorded term, the prover tests whether both the pattern and `part` have SMT length one. If so, the character is present if either of these conditions holds:

- The source contains the character, and the character is not the pattern.
- The source contains the pattern, and the replacement text contains the character. This can put back a character that this step or an earlier step removed.

Only the first condition follows the recorded source chain recursively. The second uses plain SMT `str.contains` for both tests, as does the assertion for an absent pattern. The character rule does not follow equality between different SMT terms. Other `contains` queries, including queries for longer substrings, use plain SMT containment on the result term. Equality, length, and prefix and suffix checks also use that term without a replacement rule. Thus the model can prove exact equality on a miss, but does not in general determine the output, its length, or the order or count of characters after a match.

For example, `text.replace("é", "a").replace("a", "é!")` can put `é` back when `text` is `"é"`. In contrast, a call such as `"ab".replace("ab", "cd")` has a known match but no constraint that makes the result equal to `"cd"`. A solver example that depends on this incomplete model gives `unknown` if replay does not confirm a violation.

A wrong model of a function could make a false proof. A `proved` report names the models it trusts. `compiler/tests/contracts/laws.osl` uses every model, and its contracts are also checked on generated inputs.
