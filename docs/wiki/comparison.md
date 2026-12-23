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
