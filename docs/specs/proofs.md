# Contracts and proofs

The contract for `requires`, `ensures` and `osso prove`. Marks (USER, PROPOSED, CHOSEN) have the meaning in [language.md](language.md).

## What it must do

- [ ] USER: the proof system is optional and used when needed; normal iteration skips it.
- [ ] PROPOSED: functions can have `requires` and `ensures` contracts. CHOSEN: contract expressions must be pure; `result` names the return value in `ensures`.
- [x] PROPOSED: tests check contracts on generated inputs. CHOSEN: `osso test` calls each `pure` function of the project that has a contract with up to 500 inputs that meet its `requires`. Any panic is a failure, also a broken `requires` of a function that it calls. A failure prints the smallest input found. The inputs are the same in each run, so there is no seed to print; this replaces the printed seed.
- [x] CHOSEN: when no generated input meets `requires`, the report says `not checked`. This is not a pass and does not change the exit code.
- [x] CHOSEN: numbers are between -100 and 100, because an `int` never overflows and large numbers make loops long. A function is left out when it is not `pure`, has type parameters or `mut` parameters, or takes a function, a trait value or a range. A struct gets any values in its fields, so its rules must be in `requires`.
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

- `compiler/src/lower.rs`: the checks at run time; `compiler/src/link.rs`: `Mode` and the functions to check
- `runtime/src/contract.rs`: generated inputs

## Tests asserting this spec

- `compiler/tests/programs.rs`: a broken contract in dev, and in release with and without `--contracts`
- `compiler/tests/test_command.rs`: generated inputs

## Known gaps (current cycle)

- [ ] `prove` does not exist. The solver Z3 4.16.0 is installed on the development host.

## Out of scope

- Proofs about the Rust code behind the bindings; it is a listed assumption.
