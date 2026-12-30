# Proofs

How `osso prove` works. The contract is in [proofs.md](../specs/proofs.md).

1. **Execute.** `compiler/src/prove.rs` runs the typed tree of a function on symbols. Each value is a term of SMT-LIB, and each way through the function has a list of facts.
2. **Ask.** At each place that can panic, and at each `ensures`, it asks Z3 for values that meet the facts and break the condition. No values: the condition becomes a fact. Values: a possible counterexample.
3. **Call.** A function without a contract becomes a part of its caller. For a function with a contract, the caller must meet `requires` and then knows only `ensures`. This makes recursion an induction, so it assumes that the calls end.
4. **Check the example.** The values become arguments of the compiled function. Only a real panic gives `disproved`.

## Terms

- Structs, enums, tuples and failures are SMT data types with one constructor per variant. `List<T>` is `(Seq (Box T))`.
- A `Map<K, V>` uses the same sequence as its `entries()` list of `(K, V)` pairs. For supported key and value types, `len()` is the sequence length, and `is_empty()` checks whether that length is zero. The sequence preserves iteration order. For symbolic map inputs, the solver does not enforce unique keys. A sequence with duplicate keys is not a valid map witness. Map equality ignores entry order, so comparisons of maps or values that contain maps give `unknown`.
- Map literals and `Map::from` with a literal list of pairs use the same sequence construction. For a map literal, the prover evaluates the entries in source order, with the key before the value. For `Map::from`, it evaluates the list items in source order. An item can be any supported expression that gives a pair, not only a tuple literal. The prover evaluates all entries before it builds the map, even if a later entry replaces an earlier one. A new key appends its pair. An equal key replaces the pair at its original position. After the first pair, construction uses the same position search as lookup. See [map construction coverage](../specs/proofs.md#what-prove-knows) for its limits.
- If the argument to `Map::from` is not a list literal in the typed tree, the prover gives the result a fresh sequence symbol. For the result `m` and input `p`, it asserts `(or (= m p) (< 0 (seq.len m) (seq.len p)))`. The equality compares the full sequences, including order. The shorter branch constrains only length: it does not require the input to have duplicate keys or the output to contain any input pair. Even a `requires` that equates `p` to a literal with distinct keys does not rule out this branch. If a solver example uses that branch but replay does not confirm a failure, the result is `unknown`.
- `keys()` and `values()` use the `List::map` proof model on the entry sequence. The prover selects field `0` or `1` of each pair. It gives the result a fresh list symbol, constrains its length to the entry count, and equates the item at each index to the selected field at that index. It does not run a callback or compare keys. Inside a callback, the prover cannot create that fresh result symbol, so the view gives `unknown`.
- `has`, `get` and indexing search for the first entry whose key matches. On a miss, `has` gives `false`, `get` gives `None`, and indexing panics. The first match agrees with every real map because each key occurs only once.
- The two sides of an `if` become one way again when each has one result. Without this, the number of ways would double at each `if`.
- A callback can be an inline closure or a named function. For `Option`, only the `Some` case needs its value. For a list, the prover executes it once, for an item at any index. If the callback returns a value, that value is a term that contains the name of this item, and `forall` over the indexes gives the facts about the result. So a part of such a term gets no name of its own: the name would mean one item, not each of them.
- A search checks a possible panic after it knows the predicate. It requires that every earlier item continued the search. Nested searches add their own conditions. If no predicate result is available, the prover can still check the first item for a panic.
- The prover distinguishes a callback with no normal exit from one it cannot translate. After it checks for panics, it uses the result for an empty list or `None` if the callback has no normal exit. A translation failure still gives `unknown` if the panic checks do not disprove the contract.
- Supported list comparisons use sequence equality. Outside a callback, the prover also tells Z3 that two lists are equal if their lengths and the items at each index agree. This lets Z3 use the facts about the items of `map`.
- Z3 often cannot decide what a list has at an index after a change. So the prover remembers each change and resolves the index itself.
- `mod` and `div` of SMT-LIB round in another way than `%` and `div` for a negative divisor; the terms correct this.

A wrong model of a function could make a false proof. A `proved` report names the models it trusts. `compiler/tests/contracts/laws.osl` uses every model, and its contracts are also checked on generated inputs.
