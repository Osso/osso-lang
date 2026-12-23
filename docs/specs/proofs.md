# Contracts and proofs

The contract for `requires`, `ensures` and `osso prove`. Marks (USER, PROPOSED, CHOSEN) have the meaning in [language.md](language.md).

## What it must do

- [ ] USER: the proof system is optional and used when needed; normal iteration skips it.
- [ ] PROPOSED: functions can have `requires` and `ensures` contracts. CHOSEN: contract expressions must be pure; `result` names the return value in `ensures`.
- [ ] PROPOSED: tests check contracts on generated inputs. CHOSEN: a failure prints the smallest input found and the seed.
- [x] CHOSEN: dev builds check contracts at run time; release builds do not, unless `--contracts` is given.
- [ ] PROPOSED: `osso prove <function>` translates to an SMT solver and/or Lean. CHOSEN: start with SMT. `int` and `num` map to the solver's exact integers and reals, which avoids overflow reasoning.
- [ ] CHOSEN: the result is `proved`, `disproved` with a counterexample, or `unknown` with the reason. `unknown` is never shown as success.
- [ ] CHOSEN: a counterexample is run through the compiled function before it is reported.
- [ ] PROPOSED: unproved builds stay memory-safe. No optimization can use an unproved contract as a fact.
- [ ] PROPOSED: each result lists the trusted assumptions of the Rust wrappers that it depends on.
- [ ] PROPOSED: purity is visible in signatures, and panics and floats have exact definitions. CHOSEN: a proof also shows that the function does not panic when `requires` holds.

## How it works

- `docs/wiki/proofs.md` (planned)

## Implementation inventory

- `compiler/src/lower.rs`: the checks at run time; `compiler/src/link.rs`: `Mode`

## Tests asserting this spec

- `compiler/tests/programs.rs`: a broken contract in dev, and in release with and without `--contracts`

## Known gaps (current cycle)

- [ ] No SMT solver is installed. Request one from Maintenance when milestone 8 starts.

## Out of scope

- Proofs about the Rust code behind the bindings; it is a listed assumption.
