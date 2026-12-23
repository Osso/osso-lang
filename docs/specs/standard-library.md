# Standard library

The contract for the modules of `std`. The declarations in `std/*.osl` are the reference for names and types; this spec has only the behavior that they do not show. Marks have the meaning in [language.md](language.md).

## Requirements

### JSON (`std::json`)

- [x] CHOSEN: `decode::<T>` reads directly into a type. Its error has the path of the wrong value, such as `items[2].name`, and the problem.
- [x] CHOSEN: numbers are exact. An `int` accepts only an integer, but `2.0` is one. An exponent over 10,000 is an error.
- [x] CHOSEN: a struct is an object. Unknown keys are skipped. A missing `Option` is `None`; another missing field is an error. `None` is written as `null`.
- [x] CHOSEN: a variant without data is its name; a variant with data is `{"Name": data}`.
- [x] CHOSEN: `#[Json { name: "..." }]` changes the key of a field or variant.
- [x] CHOSEN: `1/3` has no exact JSON form and is written as the nearest float. A `float` that is infinite or NaN is a panic.
- [x] CHOSEN: text with more than 128 levels is an error, so input cannot fill the stack.

### HTTP (`std::http`)

- [x] CHOSEN: every status is a response. Only a missing or incomplete response is an `HttpError`.
- [x] CHOSEN: a request has a limit of 30 seconds, which `timeout_seconds` changes. A body over 1 GiB is an error.

### SQLite (`std::sqlite`)

- [x] CHOSEN: parameters are a tuple, one value or `()`. A row becomes a struct by column names, a tuple by position, or one value.
- [x] CHOSEN: a value that does not fit the wanted type is a `SqlError` with the column name. There is no silent conversion, except an integer to `float` and 0 or 1 to `bool`.
- [x] CHOSEN: a locked file is tried again for 5 seconds.

## Sources

- `std/`: declarations
- `runtime/src/json.rs`, `runtime/src/reflect.rs`

## Verified By

- `compiler/tests/libraries.rs`: HTTP against a local server
- `compiler/tests/programs/`: programs with their expected output
- `compiler/src/load.rs`, `compiler/src/link.rs` (test modules): the runtime has every function that `std` declares

## Known Gaps

- [ ] Files, processes, environment, time and arguments do not exist yet.
- [ ] SQLite has no transaction function; use `BEGIN` and `COMMIT` in `execute`.
