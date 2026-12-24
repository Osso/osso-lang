# Comparison with Rust: eight small programs

Measured 2026-12-24 with `bench/rust/compare.py` on a shared host at a load of 33 to 60, best of 5 runs. The pairs in `bench/rust/` have the same algorithm and the same output. Read the times as ratios.

| Program | Release, osso | Rust | Ratio | Instructions, ratio | Memory, osso | Rust | Dev time, ratio |
|---|---|---|---|---|---|---|---|
| `ints` | 795 ms | 369 ms | 2.2 | 1.4 | < 15 MB | < 15 MB | 3.5 |
| `floats` | 170 ms | 41 ms | 4.2 | 4.8 | < 15 MB | < 15 MB | 12.3 |
| `lists` | 553 ms | 73 ms | 7.5 | 4.4 | 89 MB | 17 MB | 1.5 |
| `maps` | 1231 ms | 215 ms | 5.7 | 2.7 | 20 MB | < 15 MB | 1.2 |
| `text` | 298 ms | 72 ms | 4.1 | 2.5 | 64 MB | 17 MB | 0.9 |
| `records` | 818 ms | 209 ms | 3.9 | 3.0 | 117 MB | 47 MB | 0.9 |
| `trees` | 617 ms | 985 ms | 0.6 | 0.5 | 24 MB | 18 MB | 0.5 |
| `tasks` | 199 ms | 104 ms | 1.9 | 1.5 | < 15 MB | < 15 MB | 3.5 |

The geometric mean of the release instruction ratios is 2.15; it was 2.95 in the morning of the same day. The times in the table are from a run at a ratio of 2.35, before `same_place.rs` and the faster text of ints. The geometric mean of the time ratios is 3.0 here. Runs on the same day gave 2.5 to 3.0, also for programs with unchanged instructions, so the time shows no clear effect of these two changes. At the first measurement of the day it was 4.6, and `floats` was 60.6.

A later change of the same day calculates both sides of a small `if` on ints and has no jump ([runtime](runtime.md)). It gives more instructions but fewer cycles, so cycles are the better measure here. User cycles in millions, best of 9 runs, load 52, both columns against the same Rust programs:

| Program | Before | Now | Rust now | Ratio before | Ratio now |
|---|---|---|---|---|---|
| `ints` | 2,825 | 1,831 | 1,389 | 2.0 | 1.3 |
| `floats` | 575 | 542 | 143 | 4.0 | 3.8 |
| `lists` | 1,797 | 1,132 | 224 | 8.0 | 5.1 |
| `maps` | 3,695 | 2,550 | 544 | 5.1 | 4.7 |
| `text` | 811 | 526 | 208 | 3.0 | 2.5 |
| `records` | 2,552 | 1,800 | 584 | 3.1 | 3.1 |
| `trees` | 2,973 | 2,025 | 3,934 | 0.6 | 0.5 |
| `tasks` | 1,988 | 2,242 | 1,825 | 1.2 | 1.2 |

The geometric mean of the cycle ratios went from 2.58 to 2.22, and that of the instruction ratios from 2.15 to 2.27. The host was quieter in the second part, also for the Rust programs, so compare the ratios and not the cycles. Only `ints` and `lists` clearly have the change as their cause: their wrongly predicted jumps went from 56 to 3 million and from 10.5 to 0.7 million.

After that, `Map` and `Set` got another table and the runtime keeps a spare block for small objects ([runtime](runtime.md)). `maps` went from 3,708 to 3,070 million instructions, and its cycle ratio from 4.7 to 3.0. The table and the spare block gave 12% and 8% fewer cycles in direct comparisons, so part of the change in that ratio is noise of the host. The geometric mean of the instruction ratios is now 2.17.

- **The rest of the difference:** each value is one word, so a float in a struct or a list is an object. List items are found through checks of the object, and a loop repeats them. Reference counts of lists and structs stay.
- `trees` is faster than Rust. The probable reason is the allocator, which was not tested alone: Osso programs use mimalloc, and the Rust program uses the one of the system.

One project from 10 copies of each program, 2,853 lines in each language:

| Build | Clean, osso | Rust | After an edit, osso | Rust | Directory, osso | Rust |
|---|---|---|---|---|---|---|
| dev | 29 ms | 1,901 ms | 38 ms | 1,729 ms | 14 MB | 16 MB |
| release | 2,280 ms | 3,084 ms | 2,344 ms | 3,084 ms | 14 MB | 2 MB |

- A release build of this project took 33.9 s before large functions stayed functions and the program became several units.

# Comparison with Rust: the `phone` CLI

Measured 2026-12-23. `phone` is a real CLI and daemon of the user (HTTP, JSON, SQLite, Unix socket, RS256, child processes). Its source and the port are private and not in this repository. The host was shared and busy (load 40 to 48 on 32 processors); the two programs ran in turn, 8 runs each. Read the times as ratios.

| | Rust, default dev profile | Rust, line tables and `mold` | osso, dev build |
|---|---|---|---|
| Build after a one-line edit in the store, median | 5,101 ms | 4,274 ms | 52 and 88 ms |
| Build after a one-line edit in `main`, median | 3,017 ms | 1,424 ms | 58 and 52 ms |
| All tests after an edit in the store, median | 5,683 ms | 6,165 ms | 738 and 700 ms |
| First build, empty build directory | 38 s | not measured | 23 s, nearly all for the Rust libraries |
| Build directory | 896 MB | 641 MB | 20 MB |

The two osso numbers belong to the two Rust columns, in the same order.

| | Rust | osso |
|---|---|---|
| Code without tests, blank lines and comments | 2,120 lines, 59 KB | 1,944 lines, 59 KB, and 145 lines, 5 KB of Rust for the bindings |
| `calls -n 20000`, median | 235 ms release, 2,452 ms dev | 439 ms dev |
| `block list`, median | 2.3 ms release, 3.6 ms dev | 8.8 ms dev |

- **Behavior:** 60 of 64 checks gave the same result: output, exit codes, HTTP replies, socket replies, files with modes, and all tables. The other 4 are the time of day, the order of keys in one JSON value, and the text of two errors.
- **Tests:** the port has the 18 tests of the Rust modules, and they pass.
- **Code size:** there is no real gain. The port has fewer lines but as many bytes. (Counted after `osso fmt`; an earlier count of 1,847 lines was of the unformatted port.)
- **Not tested:** the real phone, adb, the Google services and the voicemail page.

## Release builds

Measured 2026-12-23 in user instructions, because the host was busy (load 40 to 50). The first four are small loops, not real programs.

| Program | Dev | Release |
|---|---|---|
| `fib(35)` | 2,061 million | 1,210 million |
| Sieve to 3,000,000 | 2,349 million | 1,893 million |
| Float fields in a loop | 3,888 million | 3,861 million |
| Generic function and closures on 2,000,000 ints | 4,956 million | 4,747 million |
| `phone calls -n 20000` | 3,369 million | 3,365 million; Rust release 2,188 million |

- **LLVM helps only code with calls and int arithmetic.** In the other programs the time goes to allocation, reference counts and runtime functions, which are the same in both modes.
- A release build of `phone` takes 5.8 to 6.0 s. All its 18 tests pass in release.

## What the port changed in the language

- Text padding, readable errors of `std`, `?` in tests, and an error parameter that can be a union.
- It found a double free in the new padding functions and lost errors on output.
- Still missing: `--version` in `std::cli`, a required `List` argument, and a transaction function in `std::sqlite`.

# Comparison with Rust: the `hackernews` CLI

Measured 2026-12-23 at a load of about 45, against a local server with fixed answers. `hackernews` reads a public API: parallel HTTP, JSON with optional fields, HTML to text. The port is not in this repository.

| | Rust | osso |
|---|---|---|
| Build after a one-line edit, dev, median of 7 | 1,601 ms | 59 ms |
| Build after a one-line edit, release, median of 7 | not measured | 1,178 ms |
| Build directory | 523 MB dev, 307 MB release | 26 MB for both |
| Release executable | 5.3 MB | 12.9 MB |
| Code without tests, blank lines and comments | 320 lines, 10.1 KB | 292 lines, 9.1 KB |
| 500 parallel requests, release, median of 8: time | 252 ms | 205 ms |
| The same: processor time | 101 ms | 326 ms |
| The same: memory | 37 MB | 132 MB |
| 1 story (2 requests), release: processor time | 26 ms | 4 ms |

- **Behavior:** 14 of 14 commands with valid arguments gave the same output and exit code, including failed items, `null`, broken HTML and Unicode. Four commands against the live API also gave the same output. The texts of errors and of `--help` differ.
- **Negative numbers:** osso has no unsigned integer. The port refuses `feed -l -1` with `#[AtLeast { value: 0 }]`, which was added for this.
- **Parallel requests cost more:** each task is a thread, and requests at the same time do not share a connection. On the live API, a tree of comments took 2.4 s against 1.6 s (one run). The TLS connections are the probable reason; this was not measured apart.

What the port changed: `str::from_code_point`, `int::parse_hex`, a help text for `if let ... && let ...`, and `osso fmt` imports private items into the tests of their module.

# Comparison with Rust: the text part of `refextract`

Measured 2026-12-24. This part reads references of scientific papers: about 30 regular expressions, a list of 8,000 journal names, scanning by position. No files, network or database. An agent that did not know the language wrote the port from the documents. The port is not in this repository.

| | Rust | osso |
|---|---|---|
| Code without tests, blank lines and comments | 1,530 lines, 50.6 KB | 1,064 lines, 37.1 KB |
| 20,000 lines, release: instructions | 24,151 million | 117,398 million |
| The same: processor time, one run, before the last correction | 4.2 s | 23.8 s |

- **Behavior:** 95 different lines and the 20,000 lines gave identical text. The agent also compared 56,466 generated lines: equal, except 111 lines where the Rust program panics.
- **Speed:** osso needs 4.9 times the instructions. It was 8.8 times before four corrections: a constant is computed once, a regular expression keeps its search states, a loop does not copy a shared list, and compiled code reads fields without a call of the runtime. Most of the rest is one linear search through the 8,000 names, where each step changes several reference counts.
- **Learning:** the agent saw one compile error in the whole port, and its message gave the fix. The port passed its first `osso check`.

What the port changed: `str::words`, `#[OmitNone {}]` in JSON, and two corrections in `osso fmt`. `std::regex`, `str::find` and `str::slice` were made for it. `include_text` came after it, for the 320 KB of names and numbers.
