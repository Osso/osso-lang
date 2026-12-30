# Standard library

The contract for the modules of `std`. The declarations in `std/*.osl` are the reference for names and types; [osso doc](tooling.md#doc) shows them without the function bodies. This spec has only the behavior that they do not show. Marks have the meaning in [language.md](language.md).

## Requirements

### JSON (`std::json`)

- [x] CHOSEN: `decode::<T>` reads directly into a type. Its error has the path of the wrong value, such as `items[2].name`, and the problem.
- [x] CHOSEN: numbers are exact. An `int` accepts only an integer, but `2.0` is one. An exact number with an exponent outside -10,000 through 10,000 is an error, as is a number that is too large for a `float`.
- [x] CHOSEN: a struct is an object. Unknown keys are skipped. A `Map` keeps the order of the text. Its keys are texts when they are `str`, `int` or an enum without data; a map with other keys is an array of `[key, value]`, so `decode` reads everything that `encode` writes. A missing field gets its default value, and without one a missing `Option` is `None`; another missing field is an error. `None` is written as `null`. An `Option` directly in an `Option` is an array with one item, so `Some(None)` is `[null]`. Two values do not come back as they were: a fraction such as `1/3`, and `Some(Value::Null)`, which becomes `None`.
- [x] CHOSEN: a variant without data is its name; a variant with data is `{"Name": data}`.
- [x] CHOSEN: `#[Json { name: "..." }]` changes the key of a field or variant.
- [x] CHOSEN: `1/3` has no exact JSON form and is written as the nearest float. `encode` writes finite floats as JSON numbers with the [`float.show()` format](language.md#numbers-and-text). It panics for either infinity or NaN.
- [x] CHOSEN: text with more than 128 levels is an error, so input cannot fill the stack.
- [x] CHOSEN: `None` is `null` in the text. `#[OmitNone]` leaves the field out. A field that is left out reads back as its default when it has one, so do not combine `OmitNone`, or TOML, with a default other than `None`.
- [x] CHOSEN: with `#[NoUnknownKeys]` on a struct (`use std::json::NoUnknownKeys;`), an unknown key is an error that names the known keys. It is not the default, because an API can add keys.

### HTTP (`std::http`)

- [x] CHOSEN: every status is a response. Only a missing or incomplete response is an `HttpError`.
- [x] CHOSEN: a redirect is followed, up to 10 times. The next request keeps the method and the body after 307 and 308, and never has the `authorization` and `cookie` of the first one. With `follow_redirects: false`, the redirect itself is the response. `Response.url` is the address that answered, because the relative links of a page count from there.
- [x] CHOSEN: `std::url` has `Url`: `parse` gives the parts, and `resolve` gives the full address of a relative link (RFC 3986). The text of an address always reads back with the same host and scheme, so a path such as `//b` without a host is written `/.//b`. Reason: three programs had their own code for this, and two of them had errors.
- [x] CHOSEN: `Server::listen(address)`, `next` and `respond` are a server for local tools: a preview, a webhook or the end of a login in the browser. It has no TLS. `next` gives one request, and the program starts a task when it wants to answer several at a time. `read(limit)` reads the body only when the program asks, so it can first refuse the sender. A request without a response gets the status 500, or 400 or 408 when `read` failed because of the client. A body with a declared length over the limit is refused before it is sent.
- [x] CHOSEN: `exchange.read_part(limit)` gives the next bytes of a body, for one that is larger than the memory. An S3 server had its own HTTP server only for this. `read` after it is an error, because the start of the body would be missing without a sign.
- [x] CHOSEN: `exchange.open(response)` sends a response without a length and gives the connection as a `Stream`. It is one operation for WebSockets (status 101), events and large downloads. Two programs had their own HTTP server only for this. The program can give a `content-length`; otherwise the end of the connection is the end of the response. The server still checks the headers, and the limits for time are the program's from then on. WebSocket frames are not in `std`: the two programs need different limits and answers.
- [x] CHOSEN: `Received` is plain data, so a test calls the code that answers without a server.
- [x] CHOSEN: a request has a limit of 30 seconds, which `timeout_seconds` changes. A body over 1 GiB is an error.
- [x] CHOSEN: `http::escape_html(text)` is for content and for values between quotes. Five programs that give pages had this function.
- [x] CHOSEN: `http::format_date(unix)` and `http::parse_date(text)` are the dates of headers such as `last-modified`. Three servers had their own table of months for it. `parse_date` accepts `Sun, 06 Nov 1994 08:49:37 GMT`, `Sunday, 06-Nov-94 08:49:37 GMT`, and `Sun Nov  6 08:49:37 1994` as the three date forms. Spaces, punctuation, and letter case must follow the form shown. Use two day digits. The last form also accepts one day digit with an extra space before it. Only the hyphenated form uses a full weekday name and a two-digit year (1970–2069). The other forms use an abbreviated weekday name and a four-digit year. Use a valid weekday name, but it does not have to match the date. In all three forms the hour, minute and second each need two digits. A leap second (`:60`) is valid.

### Priority queue (`std::heap`)

- [x] CHOSEN: For `T: Ord`, a `MinHeap<T>` starts empty with `MinHeap {}`. `push` keeps duplicates. `pop` removes one smallest item according to `compare` and gives `None` when `is_empty()` is true. Use `(priority, tie_breaker)` to compare by priority first and then by the tie-breaker. See the [MinHeap fixture](../../compiler/tests/programs/min_heap.osl).
- [x] CHOSEN: `push` and `pop` each use at most `O(log(n + 1))` calls to `compare`, where `n` is the heap size before the operation. This bound counts comparisons, not total work. See the [level bounds and comparison test](../wiki/runtime.md#heap-comparisons).

Equal items have no insertion-order guarantee.

### Random values and base64

- [x] CHOSEN: `std::random` has `data(count)` and `number(range)`. Both use the random source of the system, so they are right for tokens, and there is no second, weaker source to choose by mistake. A test declares `uses random`. There is no seed: a test that needs fixed values passes them as arguments.
- [x] CHOSEN: `random::data` panics for a negative count, because an empty token is a silent error.
- [x] CHOSEN: `str.split_n(separator, max_parts)` and `str.rsplit_n(separator, max_parts)` take non-overlapping matches from the left and right respectively. Both keep empty parts and return parts in source order. An empty separator panics at any limit. For a nonempty separator, a nonpositive limit returns `[]`, and a limit of one returns `[self]`. With a positive limit, split at up to `max_parts - 1` matches and keep the rest as one part.
- [x] CHOSEN: `str.count(part)` and `bytes.count(part)` count non-overlapping matches from left to right without building a list. An empty part matches at each Unicode scalar boundary in `str` (`char_count() + 1`) and at each byte boundary in `bytes` (`len() + 1`). Both counts include the start and end, which are the same boundary on empty input.
- [x] CHOSEN: `bytes.rfind(part)` returns the last starting byte offset of a match, including overlapping matches. An empty part gives `Some(self.len())`; no match gives `None`.
- [x] CHOSEN: `bytes.split(separator)` splits at non-overlapping matches from left to right, keeping empty parts. No match gives a list containing the original bytes. An empty separator causes a panic.
- [x] CHOSEN: `bytes.trim()`, `trim_start()` and `trim_end()` remove consecutive bytes from both ends, the start or the end. By default they remove ASCII space and bytes 9 through 13. The optional `set` replaces this default. Each byte in it matches separately, in any order. An empty set removes nothing. No text decoding is involved.
- [x] CHOSEN: `bytes.lower()` converts ASCII `A` to `Z` to lowercase. `bytes.upper()` converts ASCII `a` to `z` to uppercase. Neither method decodes text or changes any other byte.
- [x] CHOSEN: `bytes.strip_prefix(part)` and `bytes.strip_suffix(part)` return `Some` of the remaining bytes after removing one exact match at the specified end. No match gives `None`. An empty part always matches and leaves the bytes unchanged. No text decoding is involved.
- [x] CHOSEN: `bytes.contains(part)` tests for a contiguous byte sequence, including non-UTF-8 data. It gives the same boolean as `find(part).is_some()`. An empty part matches even empty input.
- [x] CHOSEN: `bytes.all`, `any` and `position` test bytes as integers from 0 to 255 in order, without building a list. `all` stops at the first failure. `any` and `position` stop at the first match. `position` returns its zero-based index as `Some(index)`. On empty input the results are `true`, `false` and `None` respectively.
- [x] CHOSEN: `bytes` has `to_base64`, `to_base64_url` and `to_hex`, and the `from_` functions read them. Reading base64 is strict: each value has one text, so a wrong `=`, a space or needless bits give `None`.

### Sockets (`std::socket`)

- [x] CHOSEN: `Listener` and `Stream` have the same operations for TCP and for a socket file. `phone` needs a socket file for its commands; before, it had its own Rust code.
- [x] CHOSEN: `read` gives what is there, and `read_exact(count)` waits for all of it. Without `read_exact`, each program for a binary protocol needs its own loop, and one that forgets the loop fails only when the network splits the data. An error, such as a timeout, loses no data.
- [x] CHOSEN: a socket file has the mode `0600` from the start. `Listener::unix` replaces the file of a program that has ended, but not a socket in use and not another kind of file.
- [x] CHOSEN: a read has no time limit until `set_timeout`. After a timeout, no data is lost. A line has a limit of 1 MiB, which `read_line(limit)` changes, so another program cannot fill the memory.
- [x] CHOSEN: `peer_ip()` is the address of the other computer, for a log or a limit for each client. It has no port, because the system chooses that one, and it is `None` for a socket file.
- [x] CHOSEN: `close()` ends the connection for every task that has it, so a read that waits in another task ends. `end()` closes only the sending side. `close` has no error, because a connection that is gone already is what the program wants.

### SQLite (`std::sqlite`)

- [x] CHOSEN: parameters are a tuple, one value or `()`. A row becomes a struct by column names, a tuple by position, or one value.
- [x] CHOSEN: a value that does not fit the wanted type is a `SqlError` with the column name. There is no silent conversion, except an integer to `float`, 0 or 1 to `bool`, and a float to `num` with the digits of [`float.show()`](language.md#numbers-and-text), including its tie rule. The last one is there because a `num` parameter that is not an integer is stored as the nearest float; without it, a price of 2 could be read back and a price of 0.5 not. NaN is an error, because SQLite would store NULL.
- [x] CHOSEN: a locked file is tried again for 5 seconds.
- [x] CHOSEN: `open` can make the file, `open_existing` cannot, and `open_read_only` also refuses changes. After a writer stopped during a change, `open_read_only` can fail, because SQLite must write to undo the change.
- [x] CHOSEN: the message of an error at opening has the path.
- [x] CHOSEN: `transaction` runs a closure as one change, and undoes it after an error, also one of the program itself.

### Files, programs, environment, time

- [x] CHOSEN: `std::fs` path inputs are `str` except for `Reader::open_bytes`, `fs::list_bytes`, `fs::entries_bytes`, `fs::join_bytes`, `fs::metadata_bytes` and `fs::read_link_bytes`. A name that is not UTF-8 is an error in `fs::list`. `fs::list_lossy` gives display strings for these names separately, not the original bytes.
- [x] CHOSEN: `fs::list_bytes` has the `Files` effect. It returns the exact names of all directory entries except `.` and `..`, sorted in unsigned byte order by default. With `sort: false` it keeps the order from the directory read, which may change between calls. It returns an `IoError` if the directory cannot be opened or read.
- [x] CHOSEN: `fs::entries_bytes` has the same order, path handling and effect as `fs::list_bytes` with the default sort. Each `DirEntry` has the exact `name` and a `kind` that does not follow links. When the directory supplies the kind, reading it does not require search permission on the directory. If the file system needs a lookup and it fails, the call returns `IoError`.
- [x] CHOSEN: `fs::join_bytes` is pure and follows Rust's `Path::join` without decoding the bytes. An absolute `part` replaces `base`.
- [x] CHOSEN: an answer of `http::Server` cannot have its own `Content-Length` or `Transfer-Encoding`, or a header name with other characters than HTTP allows. A request with a wrong length gets the status 400 and does not reach the program.
- [x] CHOSEN: `http::Server` is our own code, which replaces the library `tiny_http`. In that library, a request could wait until another client came, and a client that sent half a request kept a thread without an end. The judge of a tracker program needs 27 seconds with the new server and 175 with the old one. Limits: 64 KiB and 100 headers for the head of a request, 30 seconds for the head and for each pause in a body, and 500 connections at a time; more clients wait. A request with two lengths, with a length and chunks, or without `Host` gets the status 400, because two servers can read it differently. A body in chunks that ends too early is an error.
- [x] CHOSEN: `fs::copy` of a file to itself is an error and does not change the file, also when the target is a symbolic or hard link to it. An error of `copy` or `rename` names both paths, because the system does not tell which one it refused.
- [x] CHOSEN: `fs::replace_text` and `fs::replace_bytes` write a new file in the same directory and rename it, so a program that stops, or a full disk, leaves the old file. The permissions and a symbolic link stay. Only a regular file can be replaced. `sync: true` also protects against a power failure; it is not the default, because it can need many milliseconds.
- [x] CHOSEN: the message of an `IoError` is the text of the system without its number, as other tools print it. A program decides with `kind`.
- [x] CHOSEN: `fs::metadata` does not follow a symbolic link, so a program that walks a directory finds links and cannot loop. It also gives the owner, the group, the number of names, and `inode` and `device`, which are equal for two names of one file. `fs::create_link` makes a symbolic link, and `fs::create_hard_link` a second name. `fs::is_file` and `fs::is_dir` follow a link; `is_file` is false for a device or a pipe, which a program that reads a file must not open by accident.
- [x] CHOSEN: `fs::remove_dir` removes only an empty directory, and `fs::remove_dir_all` removes one with everything in it. The names are the ones of Rust, so a wrong guess deletes no data. `fs::list` sorts the names. `fs::metadata` does not follow a link.
- [x] CHOSEN: `Metadata.size` is apparent length in bytes. `Metadata.allocated_bytes` is the allocated byte count reported by Linux for the same entry (`st_blocks` × 512), not a count of unique physical bytes. It can be zero for a nonempty sparse file. This field is required in `Metadata` literals.
- [x] CHOSEN: `reader.metadata()` returns `Metadata ! IoError` for the open file, not the path. It describes the target of a link and still describes the same file if its name changes. It does not move the read position or discard buffered bytes.
- [x] CHOSEN: `fs::metadata_bytes` describes the entry itself, like `fs::metadata`. `fs::read_link_bytes` returns the exact target bytes without resolving the link or requiring its target to exist. Both use the `Files` effect.
- [x] CHOSEN: `Reader::open_bytes`, `fs::list_bytes`, `fs::metadata_bytes` and `fs::read_link_bytes` use the exact path bytes. A NUL in the path returns an `IoError`. `IoError.path` shows a UTF-8 path unchanged. For other paths it uses ASCII byte escapes for display, including `\xNN` for non-ASCII bytes. The system receives the original bytes, not the escaped string.
- [x] CHOSEN: `fs::Reader` and `fs::Writer` read and write a file in pieces, so a program can use files that are larger than the memory. A `Reader` is an `Iterate<str ! IoError>`, so `for` gives its lines. `seek` sets the byte at which the next read starts, for formats with parts at known places, such as archives and databases. A `Writer` has no buffer: a full disk is an error of the `write` that found it, and nothing can be lost because a program forgot a last call.
- [x] CHOSEN: `Writer::open` changes a file in place: `seek` sets the place of the next write and `set_len` the length of the file. A tool for file system images had to start `dd` for this. `open` does not make a file, because an empty one would hide a wrong path. `seek` after `append` panics, because the system would ignore it. A `Reader` sees such a change after its next `seek`; before, it can still hold old bytes.
- [x] CHOSEN: `fs::FileLock` is a lock that other tasks and programs respect, because a Git server, a database tool and a backup program each needed one. It is a value that ends with its scope, so an error, a panic or a killed program cannot leave a lock behind, as a lock file does. `take` waits and `try_take` does not. A lock can be `shared`. If `part` is `None`, it covers the whole file, including bytes added later. Otherwise `start..end` locks byte offsets from `start` up to but not including `end`, even past the end of the file. `start..=last` is the same as `start..(last + 1)`. With a range, both operations panic unless `0 <= start < end <= 2.pow(63)`. It is the lock of `fcntl` for open files (OFD), because SQLite respects that one. A limit for the waiting time is not there: a program can call `try_take` in a loop.
- [x] CHOSEN: `env::args_bytes()` returns one `bytes` value per program argument in order, excluding the program name. It accepts non-UTF-8 arguments under the [launcher rule](tooling.md#build-run-eval). `env::args()` returns the same arguments as text and panics if one is not UTF-8.
- [x] CHOSEN: `env::var(name)` gives one environment variable and `env::vars()` all of them as a map. A value that is not UTF-8 counts as missing in both.
- [x] CHOSEN: `IoError` has the path and one of five kinds, so a program can match "not found" without the text.
- [x] CHOSEN: the errors of `std` print as text for people, such as `a.txt: No such file or directory`, not as their fields.
- [x] CHOSEN: `std::binary::float_bits(value, format)` gives the unsigned IEEE bit pattern as an `int`, independent of byte order. `F32` converts the value to binary32 before it gives the bits, as `pack_floats` does. `F64` gives the binary64 bits unchanged.
- [x] CHOSEN: `std::binary::float_from_bits(bits, format)` returns `None` unless `0 <= bits < 2^32` for `F32` or `0 <= bits < 2^64` for `F64`. Every in-range pattern gives `Some`, including signed zeros, infinities and NaNs. `F32` converts the decoded binary32 value to `float`, as `read_float` does.
- [x] CHOSEN: With the same format in both calls, encoding a decoded pattern gives the original bits for all `F64` patterns and all non-NaN `F32` patterns. The conversions for `F32` do not guarantee preservation of NaN bits.
- [x] CHOSEN: `float` has `min`, `max`, `floor`, `ceil`, `round`, `sin`, `cos`, `atan2`, `pow`, `exp` and `ln`. `min` and `max` give NaN when one number is NaN, so a wrong value is not hidden. `floor`, `ceil` and `round` give an `int` and panic for NaN and the infinities; `is_finite` tells whether they can.
- [x] CHOSEN: `int::parse_radix(text, radix)` accepts an optional `-` followed by one or more ASCII digits of the base, with `a` to `z` or `A` to `Z` for 10 to 35. It does not strip prefixes, whitespace or separators. Invalid input or a base outside 2 through 36 returns `None`. `value.to_radix(radix)` uses lowercase digits, no leading zeros except `0` itself, and `-` for negative values. An invalid output base panics. The fixed-base `parse_hex` and `parse_octal` do not accept signs.
- [x] CHOSEN: `int` has the bit operations `bit_and`, `bit_or`, `bit_xor`, `shift_left` and `shift_right` as methods, not operators: they are rare outside binary formats, and a name needs no precedence rule. An `int` has no size, so a negative one is as in two's complement with endless ones, and `shift_left` loses no bit. `bit_length()` is the number of bits without the sign: eight of the ports had their own loop. `to_hex()` gives the hexadecimal digits, and `int::parse_hex(text)` reads them. `to_octal()` and `int::parse_octal(text)` do the same for octal digits: seven of the ports read file modes or `tar` fields with their own loop.
- [x] CHOSEN: `io::Input::open(path)` and `open_bytes(path)` interpret exactly `-` as `Input::Stdin`. Other paths open `Input::File(reader)` with `fs::Reader` and propagate `IoError`. `read`, `read_until` and `read_exact` use the selected input with its usual defaults and error behavior. `Input.read_record(byte)` reads one whole raw record through the first matching byte (included) or through EOF. It has no 1 MiB cutoff. Only EOF with no bytes left gives empty bytes. A delimiter outside 0..=255 panics. `read_record` propagates `IoError`: file input retains partial bytes for the next read, but standard input discards them. Copies share the position. All `Stdin` values share standard input with the free `io` functions. `Reader::open("-")` still opens a literal file.
- [x] CHOSEN: `io::read_until(byte, limit)`, `fs::Reader.read_until` and `socket::Stream.read_until` read raw bytes through the first matching byte (included), up to `limit` bytes (default 1 MiB), or to the end, whichever comes first. They preserve CR and invalid UTF-8. An empty result means end of input. A limit is not an error: the next read starts with the next byte. A byte outside 0..=255 or a limit below 1 panics. A socket timeout retains the partial record for the next read.
- [x] CHOSEN: `io::write` writes text and `io::write_bytes` writes bytes to standard output, both at once and without a new line. `io::write_error` writes bytes to the standard error output, for a message without a new line or the errors of another program. `io::read_all` reads all standard input as text, and `io::read_all_bytes` as bytes. `io::read_exact(count)` waits for exactly so many bytes, for messages that give their length; an earlier end is an error. `io::read(limit)` gives what is there, for a program that passes its input on at once.
- [x] CHOSEN: `terminal::full_screen(work)` gives a program an empty screen and single keys, and `terminal::read_key` waits for a key. The terminal is as before after `work`, also after an error, a panic or `process::exit`, and before a panic report is printed. A panic in a task also gives the terminal back, although the program can continue. A signal that ends the program, such as from `kill`, leaves the terminal as it is; `reset` repairs it.
- [x] CHOSEN: `terminal::width(text)` is the number of columns of a text, and `terminal::fit(text, columns)` is the longest start that fits. They add the columns of the characters, so an emoji of several characters can be narrower on some terminals. `terminal::code_point_width(point)` gives the same width for one Unicode scalar as `Some(columns)`, including zero for controls. Negative numbers, surrogates and numbers above `0x10ffff` give `None`. `char_count`, `str.pad_start` and `str.pad_end` count Unicode scalar values, not columns. Padding treats `width` as a minimum and does not shorten text. Both methods panic if `fill` is not exactly one scalar value, even when no padding is needed.
- [x] CHOSEN: keys come from the terminal and not from standard input, so `program < data` can read both. Ctrl-C is a key inside `full_screen`. A changed window size is the key `Resized`.
- [x] CHOSEN: `io::BufferedStdout {}` collects bytes for standard output. `write_bytes(data)` writes the entire buffer when it reaches at least 65536 bytes. `flush()` writes the pending bytes at once and empties the buffer. Both use the same output and failure rules as `io::write_bytes`. A copy has its own pending bytes. Dropping a buffer does not flush it. Use `flush()` before a return, including an early error, or before a direct write that must follow buffered data.
- [x] CHOSEN: a closed standard output ends the program with exit code 0, as in `program | head`. Another failure to write to it, such as a full disk, ends the program with a message and exit code 1. It is not a bug of the program, and a panic would say so. A failure to write to standard error is ignored.
- [x] CHOSEN: `Command` runs a program without a shell. An exit code other than 0 is a result, not an error. A statement that loses the result of `status` or `output` is a compile error (E0457), because a script would go on after a failure; `let _ = ...;` loses it on purpose. The same is true for the response of `Request::send` and `http::get`.
- [x] CHOSEN: `Command::start` gives a `Process`, and `for line in process` reads its output while it runs. Each line tells whether it is from the error output. The order of lines from the two outputs is not certain; a program that needs it writes both to one pipe, such as `sh -c "exec 2>&1; ..."`.
- [x] CHOSEN: `timeout_seconds` includes the time to read the output. A valid duration can exceed the system clock's range for an absolute deadline. After it, the program and all programs that it started are stopped, and the result is an `IoError` of the kind `TimedOut`. A program that detached itself from its parent continues, but nothing waits for it.
- [x] CHOSEN: a started program stays in the process group of its parent, so Ctrl-C stops both. When the parent ends in another way, the program continues.
- [x] CHOSEN: when the directory of a `Command` is the cause of the error, `IoError` has the path of the directory, not of the program.
- [x] CHOSEN: a time is an exact `num` of seconds since 1970. `DateTime` is only for calendars and text. `DateTime.to_unix()` uses the stored offset. `from_local` uses the system time zone. When a clock time occurs twice, the system selects one occurrence. Both conversions panic if the system cannot represent the normalized date.
- [x] CHOSEN: `Date` is a day of the calendar without a time zone, with pure functions: read, compare, add days, weekday. Reason: three programs filled a `DateTime` with false parts only to check a day. The days between two dates are the difference of their `day_number()`. `Date::parse` reads the exact text that `show` writes. The year has at least four digits, with a minus sign before the digits for negative years. The day before `0000-01-01` is `-0001-12-31`.
- [x] CHOSEN: `std::zone` loads a named zone from `/usr/share/zoneinfo` without changing the process time zone. `Zone::load(name)` reads files and returns `Zone ! ZoneError`. A zone is a snapshot. `at(unix)` gives its local `DateTime` including the offset. `abbreviation(unix)` gives the local label. `instants(date, hour, minute, second)` returns a `List<int>` of matching Unix seconds in ascending order: `[]` for an invalid or skipped time, one entry for an ordinary time and multiple entries for a repeated time. These queries are pure. The system TZif file must have a 64-bit table, no leap seconds and a nonempty footer with a fixed offset or two `Mm.w.d` rules for yearly changes. Reason: a calendar and a date filter each needed this conversion.

### TOML (`std::toml`)

- [x] CHOSEN: for configuration files, because Rust programs of the user have them. A type has the same form as in JSON, with the same attributes, so a type can have both. A date is a `str`.
- [x] CHOSEN: a field that is `None` is left out. `None` in another place (a list, a map, the data of a variant), an integer over 64 bits, and a value that is not a struct or map are a panic in `encode`. An infinite number is a `SyntaxError` in `decode`.
- [x] CHOSEN: `SyntaxError` and `DecodeError` have the line in the file, so a program can print `site.toml:12: ...`. In JSON, `DecodeError.line` is the line in the text. A missing key has the line where its table or object starts.
- [x] CHOSEN: comments and the layout are not kept, so a program should not write a file that a person edits.

### CSV (`std::csv`)

- [x] CHOSEN: `parse` gives rows of `str` fields, each with the line where it starts, because a program shows that line with an error of its own. The header is an ordinary row. `write` gives a text that `parse` reads back.
- [x] CHOSEN: a line ends with `\n` or `\r\n`; in a quoted field both are text and stay as they are. Empty lines and a byte order mark at the start are skipped. A quote inside a field that does not start with one is a `SyntaxError`.

### Regular expressions (`std::regex`)

- [x] CHOSEN: a `Regex` is a struct with only its pattern, so it is an ordinary value and can be a constant: `const YEAR: Regex = Regex { pattern: r"\d{4}" };`. The runtime keeps the compiled forms. `match_at(text, start)` gives the match that starts exactly at a position, and `find(text, start)` the first match at a position or after it, so a program can read a long text from left to right without a copy of the rest. The syntax is that of the Rust library `regex`; its running time is linear in the text.
- [x] CHOSEN: a wrong pattern in the program is a panic at its first use. `Regex::new(pattern)` gives an error, for patterns from users.
- [x] CHOSEN: all functions are pure. A `Match` has its text, its positions in bytes and its groups.
- [x] CHOSEN: `Regex.group_names()` returns one entry per capturing group in `Match.groups` order, even for optional groups. An unnamed group gives `None`. The whole match has no entry.

### Compression (`std::deflate`)

- [x] CHOSEN: `compress` and `decompress` for raw deflate data, zlib and gzip. ZIP archives, PNG images, Git objects and `.gz` files need them. `decompress` has a size limit, because a small input can become very large. `decompress` rejects cut or damaged data and trailing bytes. It joins consecutive gzip members. `hash::crc32` gives the checksum of ZIP and PNG.
- [x] CHOSEN: For each gzip member they decode, `decompress` and `decompress_one` apply a separate 65,535-byte limit to the optional file name and the optional comment. The terminating zero does not count toward either limit. A longer field gives `DeflateError`.
- [x] CHOSEN: `decompress_one` decodes one raw deflate or zlib stream or one gzip member from a byte offset (default 0). It returns the decoded bytes and the absolute offset of the next byte without checking the remaining input. The output limit applies to this stream. A cut stream, including an empty input, is an error. An offset outside `0..=data.len()` panics.

### Hashes (`std::hash`)

- [x] CHOSEN: `crc32c` came when a second program needed it (ext4, then the checksums of S3). `crc32` and `crc32c` take the checksum of the data before, so data in pieces needs no other type, and a format with its own start value can use them.
- [x] CHOSEN: `sha256`, `sha384`, `sha512`, `sha1` and `crc32`, because several programs need each of them. `sha1` and `md5` are only for old formats and protocols; `md5` came when a second program needed it (FLAC, then the `ETag` of S3).
- [x] CHOSEN: `Hasher` hashes data that comes in pieces, such as a file that is larger than the memory. It is a value: a copy keeps its own state, and `finish` can stand between two updates.
- [x] CHOSEN: `hmac_sha256(key, data)`, because four programs wrote it themselves. `pbkdf2_sha256(password, salt, rounds)` gives the 32 bytes for a stored password, because both servers with logins wrote it themselves; in the runtime it has the speed of OpenSSL or near it.

### ASCII (`std::ascii`)

- [x] CHOSEN: the predicates test one `int` without truncation. They return false for negative numbers and numbers above 127. `is_space` includes vertical tab. `is_letter` excludes `_`. Parsers can add their own rules for identifiers and whitespace.
- [x] CHOSEN: `hex_value(byte)` gives the value 0 through 15 of one ASCII digit `0`–`9`, `A`–`F` or `a`–`f`, and `None` for every other integer. A caller can read a single digit without building text or requiring a pair of digits.

### UTF-8 (`std::utf8`)

- [x] CHOSEN: `decode(data, start = 0)` reads one scalar. `Decoded::Scalar(point, size)` gives its Unicode number and byte count. `Invalid(size)` consumes an invalid lead byte or the longest valid prefix of the malformed sequence, not the byte that broke it. `Incomplete` means the remaining bytes, including an empty tail, could begin a valid sequence. Overlong sequences, surrogates and values above U+10FFFF are invalid. A start outside `0..=data.len()` panics.

### Binary data (`std::binary`)

- [x] CHOSEN: an int outside the range of its format is a `RangeError`. A read outside the data is `None`.
- [x] CHOSEN: `F32` takes the nearest value, because a rounded float is still a float.

### Arguments (`std::cli`)

- [x] CHOSEN: `scan_bytes(args)` preserves raw words and option order, including repetitions. `Scanner.next()` returns `Argument::Operand(word)`, `Short(one_byte_name, original_word)` or `Long(name_with_dashes, attached_value)` until exhausted. It splits short clusters byte by byte and long options at the first `=`. A lone `-` is an operand. `--` ends option recognition. `take_value()` consumes a short cluster's remaining bytes or the next word verbatim, even `--`, or returns `None` at the end. The caller controls validation and when to take values.

- [x] CHOSEN: the arguments are a typed value. A struct gives values and options, and an enum gives commands. `Help` and `Short` are attributes, letters of options can be joined (`-vn 3`), a digit can name a flag (`-3`; `-30`, `-3.5`, `-3e2` and `-3/4` stay values), and a field with a default value is an option. The parser checks that a `bool` default is `false` when it reads the field declaration. For other fields, it evaluates a default only to fill a missing value or to show that default in help or error usage. Usage never shows list defaults. This needs no macro. An option of the outer struct comes before the command, as the usage line shows: `tool [options] <command>`.
- [x] CHOSEN: with a nonempty `version`, `cli::parse` and `cli::parse_bytes` print the program name and version and exit 0 as soon as they reach `--version` as an option, including in a subcommand. Earlier errors and help take precedence. An option value or a word after `--` is not a version request. `cli::read` and `cli::read_bytes` accept the same optional version and return the text in `CliError::Help` without printing. Without a version, `--version` follows ordinary option rules. A `List` with `#[Required {}]` needs at least one command-line value. The CLI parser does not evaluate a default for this list.
- [x] CHOSEN: `#[AtLeast { value: 0 }]` is the smallest number that a field accepts. An int has no unsigned form, so this keeps out `--limit -1`. `AtMost` is the largest. Both work for `int`, `num` and `float`; on another type they are a panic.
- [x] CHOSEN: an enum whose variants are only names is a value such as `most-voted`, also in an `Option`; the help has the names. `#[Named {}]` makes a field an option that must be there, and a `List` an option that can come several times: `--tag a --tag b`. Only one `List` without it is possible, because it takes all other values; a second one is a panic. `#[Positional {}]` makes an `Option`, or a field with a default value, a value in order that can be missing: `[url]`.
- [x] CHOSEN: a field whose type is a struct is not one argument: the fields of the struct are arguments of the same command. So commands share options, as in `Show { file: str, output: Output }` with `struct Output { json: bool, csv: bool }`. A second argument with the same name or letter is a panic. Reason: six of the ported programs repeat options in each command, one of them the same three nine times.
- [x] CHOSEN: `cli::parse` prints help with exit code 0 and wrong arguments with exit code 2. `cli::read` is the pure form for tests.
- [x] CHOSEN: `cli::parse_bytes` takes an explicit `List<bytes>`. To parse non-UTF-8 program arguments, the caller passes `env::args_bytes()` and thereby opts in under the [launcher rule](tooling.md#build-run-eval). The parser itself does not enable raw arguments at launch. `cli::read_bytes` parses the same list without printing or exiting. `bytes`, `Option<bytes>` and `List<bytes>` fields preserve the exact bytes, including values attached to an option. Other fields require UTF-8. Invalid text is `CliError::Wrong`. `parse` reads text from `env::args()`; `read` takes a `List<str>`. Both give byte fields the UTF-8 encoding of their text input. Diagnostics for an extra argument or an unknown option show the word unchanged if it is UTF-8 and show its ASCII-escaped bytes otherwise (for example, `b\xff`).

## Sources

- `std/`: declarations
- `runtime/src/`: `json.rs`, `reflect.rs`, `system.rs`, `process.rs`, `cli.rs`, `sqlite.rs`, `binary.rs`, `regex.rs`, `socket.rs`, `file.rs`, `input.rs`, `terminal.rs`, `toml.rs`

## Verified By

- `compiler/tests/libraries.rs`: HTTP against a local server
- `compiler/tests/programs/`: programs with their expected output
- `compiler/src/load.rs`, `compiler/src/link.rs` (test modules): the runtime has every function that `std` declares

## Known Gaps

None known.
