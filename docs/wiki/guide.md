# A short guide to Osso

For a writer who knows Rust, Python or TypeScript. Each example is a whole program, and a test checks it. The exact rules are in the [language contract](../specs/language.md).

**The standard library declares its methods and functions in [`std/`](../../std/)**. To find a method before you write a helper, run `osso doc bytes`, `osso doc str` or `osso doc List`. For a whole module, use `osso doc std::fs`. For a single type or function, use `osso doc std::io::Input` or `osso doc std::fs::read_text`. To read one method, use `osso doc str::next_char_boundary` or `osso doc std::io::Input::read_record`. For a trait method, `osso doc OrderedList::sorted` shows the trait’s description and `osso doc List::sorted` shows the `T: Ord` requirement for lists. These commands show the signatures and comments from your compiler. They work outside a project. `std/prelude.osl` needs no import. The other modules need one, such as `use std::fs;`.

| Module | What it has |
|---|---|
| `prelude` | `str`, `bytes`, `List`, `Map`, `Set`, `Option`, numbers; hexadecimal, octal and base64 texts; `print_error` |
| `std::ascii` | test one byte or code point: `ascii::is_digit(data[i])`, `is_hex_digit`, `is_letter`, `is_upper`, `is_lower`, `is_space` |
| `std::binary` | binary files and protocols: ints and floats of 1 to 8 bytes from and to `bytes`; `pack` makes `bytes` from a `List<int>`; `Packed` is a list that needs less memory |
| `std::cli` | the arguments of a program as a struct, with `--help` |
| `std::csv`, `std::json`, `std::toml` | read and write these formats |
| `std::deflate` | compression for gzip, ZIP and PNG. `decompress` reads the whole input. `let (data, next) = deflate::decompress_one(input, format, limit, at)?;` reads one stream. Pass `next` as the next offset in `input`. |
| `std::env` | arguments, environment variables, the current directory. Use `env::args()` for text or `env::args_bytes()` for raw arguments such as a non-UTF-8 field separator. Neither list includes the program name. |
| `std::fs` | files, directories, links and paths; `Reader` and `Writer` for large files; `FileLock` for files that several programs change; `replace_text` changes a file in one step |
| `std::hash` | SHA-1, SHA-2, MD5, HMAC-SHA256, CRC-32 and CRC-32C; `Hasher` for data in pieces |
| `std::heap` | priority queue: `let mut jobs: MinHeap<(int, str)> = MinHeap {};` after `use std::heap::MinHeap;`. `jobs.push((2, "build"));` adds a job. `jobs.pop()` takes the smallest pair, or gives `None`. |
| `std::http` | client and server, also for WebSockets (`Exchange.open`); `encode_part` and `decode_part` for `a%20b` |
| `std::io` | standard input and output, also as `bytes`. Use [`io::Input`](#read-from-a-file-or-standard-input) to read from either a file or standard input. `io::read_until(b'\n')?` keeps the newline and accepts any bytes. For NUL-separated data use `io::read_until(0)?`. A record longer than the limit (default 1 MiB) comes in pieces. Empty bytes mean end of input. `fs::Reader` and `socket::Stream` also have `read_until`. If the limit stops the read just before a newline, `read_line` then gives `Some("")`. |
| `std::process` | run other programs; `exit` |
| `std::random` | random numbers and bytes |
| `std::reflect` | the fields and variants of a type |
| `std::regex` | regular expressions |
| `std::socket` | TCP and Unix sockets |
| `std::sqlite` | SQLite databases |
| `std::task` | threads and channels |
| `std::terminal` | the columns that a text takes (`width`, `fit`), also for `語` and `😀`; `code_point_width` measures one Unicode scalar by number; keys and full screen |
| `std::time` | the clock, dates and times; `Date::parse` reads `2026-01-31` |
| `std::zone` | `use std::zone::Zone;` then `let ny = Zone::load("America/New_York")?;` reads the system files. `ny.at(0).clock()` gives `19:00:00`. For `date` equal to `2024-11-03`, `ny.instants(date, 1, 30, 0)` gives `[1730611800, 1730615400]` because the clock repeats that hour. |
| `std::url` | addresses and relative links |
| `std::utf8` | `utf8::decode(data, at)` reads one character. `Decoded::Scalar(point, size)` gives its Unicode number and byte count. For `Invalid(size)`, report the error or skip `size` bytes. For `Incomplete`, keep the tail for the next read. A nonempty tail at end of input is a truncated character. |

## A project

`osso.toml` has the name of the project: `name = "shop"`. This name is the first part of each module path.

| File | Module | Import |
|---|---|---|
| `src/main.osl` | `shop` | |
| `src/price.osl` | `shop::price` | `use shop::price;` or `use shop::price::total;` |
| `src/db/store.osl` | `shop::db::store` | `use shop::db::store;` |
| `src/price.test.osl` | tests of `shop::price` | it sees the private items too |

There is no `mod`, `crate` or `super`. Modules can import each other, so a large type can keep its helpers in several files: functions such as `pub fn block(mut parser: Parser) -> Block`. A module and its items need two lines: `use shop::price;` and `use shop::price::{Total, total};`, not `{self, Total}`. A single file is also a program: `osso run words.osl`. `osso fmt` adds missing imports and removes unused ones.

## Values, methods and texts

```osso
struct Item: Show {
    name: str,
    count: int = 1,

    /// Methods stand in the body of the type, after the fields. There is no `impl`.
    fn is_many(self) -> bool {
        self.count > 1
    }

    fn add(mut self, count: int) {
        self.count += count;
    }

    pure fn show(self) -> str {
        "{self.count} x {self.name}"
    }
}

fn rename(mut item: Item, name: str) {
    item.name = name;
}

fn main() {
    let first = Item { name: "tea" };
    let mut second = first;
    second.add(2);
    rename(mut second, "coffee");
    print("{first}, {second}, {second.is_many()}");
    print(r"body { margin: 0 }");
    print("{{{first.name}}}");
}
```

It prints `1 x tea, 3 x coffee, true`, then `body { margin: 0 }`, then `{tea}`.

- `: Show` after the name of the type is a trait. Its method `show` makes the text for `print` and for `"{item}"`. A type without it shows its source form: `Item { name: "tea", count: 1 }`, or `Color::Red` for an enum. The float `2f` shows as `2.0`.
- An assignment gives a copy: `first` stays the same. There are no references, no `&`, and no `clone`. A copy can update a reference count. It does not copy the items of a list or map until one of the two values changes. So give a large list to a function without a thought, but do not change it in a loop while a second name that you use later still has it. A field is such a name: `let mut rows = self.rows; rows.push(row); self.rows = rows;` copies the list. Change `self.rows` itself, or write `self.rows = [];` after the first line.
- `Item { ...first, count: 5 }` is a copy of `first` with another count. The `...first` comes first.
- A `mut` parameter changes the variable of the caller, also a list or a number. Write `mut` before the parameter name: `mut item: Item`, not `item: mut Item` or `item: &mut Item`. The call says it: `rename(mut second, ...)`. For a copy that only the function changes, leave `mut` off the parameter and start the body with `let mut items;`. This copies an existing local or parameter, then hides the old name for the rest of this scope. The short form does not check a pattern. For example, `let mut Ok;` can copy a parameter named `Ok`, but `let mut Ok = Ok;` checks the first `Ok` as a pattern. A method that changes `self`, or calls a method that does, has `mut self`.
- Values are read from left to right, the receiver first. `heap.at(heap.add())` would give `at` the old `heap`, so it is an error (E0446). Use `let index = heap.add(); heap.at(index)` instead. The same rule applies to calls through function values, including closures: `let f = both; f(parser, parser.next())` is also an error. The rule also applies when the compiler converts a whole variable, for example from `int` to `num`. A part, as in `both(parser.at, parser.next())`, is read before the change and is allowed, even if the compiler converts that part.
- One call cannot change two places that can overlap (E0458): `both(mut v, mut v.a)` and `both(mut xs[i], mut xs[j])` are errors. Different fields are allowed, as in `both(mut v.a, mut v.b)`. For two items of a list, copy one to a `let mut` variable and assign it after the call.
- `{` in a text starts a value, which can have texts of its own: `"{names.join(", ")}"`. For a brace, write `{{` or a raw string, `r"..."` or `r#"..."#`: the list `["{", "}"]` is an error, and `[r"{", r"}"]` has two strings. A raw string is the text as it stands, so `r"{name}"` does not contain the value of `name`. Write a pattern raw: `r"[0-9]{4}"`.
- `a.name(...)` is always a method of the value `a`. A function of a module is `plan::name(...)`, also when a variable has the name `plan`.
- There is no character type. `text.chars()` gives a list of texts, one per Unicode scalar. `char_at` counts these scalars from zero. `"a🎯".char_at(1)` gives `Some("🎯")`. An index outside the text gives `None`.
- Use `text.byte_at(index)` to read one UTF-8 byte directly without copying the text. It counts bytes from zero and gives `None` for an index outside the text. `"é".byte_at(1)` gives `Some(169)`, the second UTF-8 byte of `é`.
- `text.slice(2..5)`, `text.slice(..3)` and `text.slice(3..)` use byte positions. A position inside a UTF-8 character causes a panic. Before you slice, use `text.is_char_boundary(at)` to check a byte position. It accepts the end of the text but rejects positions outside the text. A slice of `bytes` also counts bytes. A list slice counts items. To slice after two characters, get the byte position with `text.byte_offset_from_char(2)`. It gives `None` if the text is shorter.
- `byte_len()` counts bytes and `char_count()` counts Unicode scalars. For an editor that counts UTF-16 code units, `"a🎯".utf16_len()` is 3. `"a🎯".byte_offset_from_utf16(3)` gives `Some(5)`, but position 2 splits the emoji and gives `None`.
- For text and bytes, `count(part)` counts matches from left to right without overlap: `"aaa".count("aa")` gives `1`. Use `data.count(b"\n")` to count line breaks without splitting the bytes. An empty part counts Unicode scalar boundaries in text and byte boundaries in `bytes`: `"é".count("")` gives `2` and `"é".to_bytes().count(b"")` gives `3`.
- `"a:b:c".split_n(":", 2)` gives `["a", "b:c"]`. `"a:b:c".rsplit_n(":", 2)` gives `["a:b", "c"]`. The limit counts parts, not separators. Both keep empty parts and require a nonempty separator.
- `"aaa".rfind("aa")` gives `Some(1)`. On raw bytes, `b"dir/\xff/file".rfind(b"/")` gives `Some(5)` without decoding the path. `"aaa".rsplit_once("aa")` gives `Some(("a", ""))`. `text.code_points()` gives the Unicode numbers, and `str::from_code_points(numbers)` makes a text from them.
- `bytes` has `len()`; `data[i]` is one byte as an `int`, `data.overwrite(at, part)` changes several in place, and `for byte in data` gives each; `+` and `+=` join two of them, and `bytes::join(parts, b",")` joins a list.
- To write the same byte at several consecutive positions, use `data.fill(at, count, value)`. For example, `data.fill(1, 2, b'x')` changes `b"abcd"` to `b"axxd"` without changing the length.
- To split raw bytes and keep the delimiters, use [`split_inclusive(separator)`](../specs/standard-library.md#random-values-and-base64). For example, `b"\xff\nA\n".split_inclusive(b"\n")` gives `[b"\xff\n", b"A\n"]`. Unlike `split`, it keeps each match at the end of its part and does not add an empty final part. It keeps any bytes after the last match. Empty input gives `[]`, and an empty separator causes a panic.
- To read a value attached to a command-line option, use `split_once(b"=")`. It splits at the first `=` and leaves it out: `b"--output".split_once(b"=")` gives `None` (no attached value), while `b"--output=".split_once(b"=")` gives `Some((b"--output", b""))` (an empty attached value). To split at the last match instead, use `rsplit_once`: `b"aaa".rsplit_once(b"aa")` gives `Some((b"a", b""))` because overlapping matches count. An empty separator matches at the end: `b"abc".rsplit_once(b"")` gives `Some((b"abc", b""))`.
- `bytes.lower()` and `bytes.upper()` change only ASCII letters. For example, `b"\xffA".lower()` gives `b"\xffa"` and leaves the invalid UTF-8 byte `\xff` unchanged. In contrast, `str` uses Unicode case conversion: `"É".lower()` gives `"é"`.
- `bytes.trim()`, `trim_start()` and `trim_end()` remove consecutive matching bytes from both ends, only the start or only the end, respectively. The default is ASCII space and bytes 9 through 13. Pass `set` to replace the default with individual byte values, not an exact sequence. For example, `b"\0\xff A\xff\0".trim(set: b"\xff\0")` gives `b" A"`. An empty set removes nothing. These methods do not decode UTF-8.
- To check for a marker at a known byte offset, use `starts_with(part, start: offset)`. For example, `b"\xffab".starts_with(b"ab", start: 1)` gives `true`. Without `start`, the same check gives `false`: it compares at offset zero and does not search ahead. To search at or after an offset, use `find`.
- To remove one exact header or line ending from raw bytes, use [`strip_prefix` or `strip_suffix`](../specs/standard-library.md#random-values-and-base64). `b"\xffab\0ab\n".strip_prefix(b"\xffa")` gives `Some(b"b\0ab\n")`. `b"\xffab\0ab\n".strip_suffix(b"ab\n")` gives `Some(b"\xffab\0")`. Use `None` to detect a missing match.
- An `int` has no size limit: `2.pow(200)` is exact, and `int::parse` reads any number of digits. An `int` of more than 63 bits is exact but about ten times slower, so in code for hashes or ciphers mask with `bit_and` before a value gets that large. `1 / 2` is the exact number `0.5` (`num`). `a.div(b)` gives an `int`. `0.5` is a `num` too; a float is `0.5f`. An `int` is accepted where a `num` is wanted. There is no `as`: write `count.to_float()`.
- `==` works on your own structs and enums, on lists and on maps, without a declaration.
- The other operators of numbers are methods: `a.pow(b)`, `a.shift_left(b)`, `a.bit_and(b)`, `a.gcd(b)`. `a % b` rounds down, so `-1 % 3` is `2`; only for floats it has the sign of `a`: `-1f % 3f` is `-1.0`. `float::pi()` is π.
- Use `num.pow` with an `int` exponent for exact powers of fractions: `(2 / 3).pow(3)` gives `8 / 27`. As with `int.pow`, an exponent of zero gives 1, even for zero. An exponent outside `0..=4294967295` causes a panic.
- To scale a fraction by a signed power of two, use `num.ldexp`: `(1 / 3).ldexp(-2)` gives `1 / 12`. Even `1.0.ldexp(-1200)` is exact, whereas `1f.ldexp(-1200)` rounds to zero. For `num.ldexp`, the exponent must be in `-4294967295..=4294967295`.
- For an exact `int` or `num`, `x.sqrt_float()` rounds only the square root. For example, `2.pow(1200).sqrt_float()` gives the float for 2⁶⁰⁰. Converting 2¹²⁰⁰ to a float first would give infinity.
- `x.fma(y, z)` multiplies `x` by `y` and adds `z` before rounding. For a finite product `p = x * y`, `x.fma(y, -p)` gives the rounded error of the multiplication.
- Use `x.sinh()`, `x.cosh()` and `x.tanh()` for the hyperbolic functions. For example, `1e-20f.sinh()` gives `1e-20`, where subtracting two rounded exponentials would give zero.
- For the length of a two-dimensional vector, write `x.hypot(y)`. `3f.hypot(4f)` gives `5.0`. Unlike `(x * x + y * y).sqrt()`, it also works when the squares overflow or round to zero but the length fits.
- Use `x.erf()` for the error function and `x.erfc()` for its complement. Use `x.erfc()` instead of `1f - x.erf()` when the complement is small. For example, `10f.erfc()` gives a positive value of about `2.09e-45`, but `1f - 10f.erf()` gives zero. Neither method has a numerical accuracy guarantee or a proof model.
  Osso uses the C `erf` and `erfc` functions from the system math library (`libm`). It needs no new package. The Rust float methods are still unstable in Rust 1.100.1 under `float_erf` ([tracking issue #136321](https://github.com/rust-lang/rust/issues/136321)).
- Use `x.lgamma()` for the natural logarithm of the absolute value of Gamma. Osso uses `lgamma_r` from the system math library (`libm`) and discards the separate sign output.
- `12f.frexp()` gives `(0.75, 4)`. Use `0.75f.ldexp(4)` to get `12.0` back. Unlike `x * 2f.pow(n)`, `ldexp` does not need the power of two to fit in a `float`: `5e-324f.ldexp(1074)` gives `1.0`.
- Angles use radians. For example, `0.5f.asin()` gives π/6 and `0f.acos()` gives π/2. Use `slope.atan()` for a slope or `y.atan2(x)` for a point. The point keeps the quadrant: `1f.atan2(-1f)` gives 3π/4.
- Near zero, `(1f + x).ln()` and `x.exp() - 1f` can lose accuracy. For `x = 1e-20f`, both give `0.0` because `1f + x` and `x.exp()` round to `1.0`. Use `x.log1p()` and `x.expm1()` instead. Both give `1e-20` for this input.
- `value.trunc()` drops the fractional part toward zero and gives an `int`. `(-1.75).trunc()` gives `-1`, while `(-1.75).floor()` gives `-2`. A `float` must be finite.
- `value.round()` and `value.round_even()` give the nearest `int` for a `num` or `float`. At an exact half, `round()` rounds away from zero and `round_even()` selects the even integer. For example, `(-2.5).round()` gives `-3` and `(-2.5f).round_even()` gives `-2`. For a `float`, both methods use the stored value and panic on NaN or infinity.
- `value.fixed(2)` returns text with two digits after the point for a `num` or `float`. For a float, `value.significant(2)` keeps up to two significant digits. For example, `1.25f.fixed(1)` gives `"1.3"` (ties away from zero), but `1.25f.significant(2)` gives `"1.2"` (ties to even). `12345678f.significant(6)` gives `"1.23457e+07"`.
- `for i in 0..n` counts up, and `0..=n` includes `n`. `(0..n).reversed()` goes down, and `(0..n).step_by(4)` takes steps. A `while` loop is for the other cases.
- On a list, `items.enumerate()` pairs each zero-based index with its item. On `bytes`, `data.enumerate()` returns a `List<(int, int)>` of zero-based byte offsets and byte values in order. For example, `b"A\xff".enumerate()` gives `[(0, 65), (1, 255)]` without decoding text. Use `for (offset, byte) in data.enumerate()` to read the bytes without building that list.
- To pair items from two lists, use `left.zip(right)`. It stops at the end of the shorter list. `bytes` has `enumerate()`, not `zip()`.
- `+` and `+=` also join lists: `all += part;`. `push` adds one item. To replace items instead of adding them, use [`items.overwrite(at, part)`](../specs/language.md#types-and-traits). For example, `items.overwrite(1, [8, 9])` changes `[1, 2, 3, 4]` to `[1, 8, 9, 4]`. To write the same value at several consecutive positions, use `items.fill(at, count, value)`. For example, `items.fill(1, 2, 0)` changes `[1, 2, 3, 4]` to `[1, 0, 0, 4]`.
- `type ClassId = int;` gives a type a second name, which tells the reader what a number means: `Map<ClassId, str>`. It is the same type: the compiler accepts each `int` for it.
- A constant stands outside the functions and needs its type: `const LIMIT: int = 10;`. In a pattern it stands for its value: `match n { FIRST..=LAST => ... }`.
- `E0426` shows a pattern that a `match` or a `let` without `else` does not cover. A record pattern names the fields that need a specific value, as in `Point { visible: false, .. }`. The `..` stands for the other fields. A one-item tuple keeps its comma, as in `(false,)`. An enum variant declared with empty parentheses keeps them, as in `State::Ready()`. A unit pattern stays `()` inside other patterns, as in `Some(((), false))`.
- If you import the module but not the type, E0426 uses the module name in the missing pattern, as in `event::Item::Set { .. }` or `Err(e: event::Failure)`. In the same situation, E0420 suggests `event::Item::Skip` for a bare `Skip` variant.
- A range pattern `first..=last` includes both ends. The compiler reports `E0427` if earlier arms without guards together cover every value that matches the later arm. For an `int`, `1..=2` and `3..=4` cover `1..=4`. For a `num`, the later arm can still match `2.5`. For a tuple, an earlier arm covers a value only if it matches every item.
- A `Map` and a `Set` keep the order in which keys were added. `map.get(key)` gives a copy. `map[key]` is the value in the map, and the key must exist, so this makes groups without a copy: `if !groups.has(key) { groups.insert(key, []); }`, then `groups[key].push(item);`.
- A method such as `items.sorted_by(key)` or `text.trim()` gives a new value and does not change the old one. A line that loses this value is an error; write `items = items.sorted_by(key);`. To lose a value on purpose, write `let _ = value;`.
- In a list sorted with `sorted()`, `items.partition_point(item => item.compare(x) < 0)` returns the first index where `x` can be inserted. If all items compare less than `x`, this is `items.len()`. To insert after equal items, use `items.partition_point(item => item.compare(x) <= 0)`. Use the same order for the search and the sort. For example, `compare` puts NaN last, but `<` is always false with NaN.
- If the items have `Ord`, `items.sorted()` gives a new list from smallest to largest. `items.min()` and `items.max()` return `Some(item)` for the first smallest or largest item, or `None` for an empty list. To compare keys instead of items, use `sorted_by(key)`, `min_by(key)` or `max_by(key)`. A float can be the key, and NaN comes last. For several keys, the key is a tuple. For the reverse order, the key is `-count`, or a struct with the trait `Ord` and your own `compare`:

```osso
struct Down: Ord {
    name: str,

    pure fn compare(self, other: Down) -> int {
        other.name.compare(self.name)
    }
}

fn main() {
    let rows = [("a", 1), ("b", 1), ("c", 0)];
    print(rows.sorted_by(row => (row.1, Down { name: row.0 })));
}
```

It prints `[("c", 0), ("b", 1), ("a", 1)]`.

## Missing values and errors

```osso
struct BadLine {
    line: str,
}

fn price(line: str) -> int ! BadLine {
    let Some((_, text)) = line.split_once("=") else {
        return Err(BadLine { line });
    };
    match int::parse(text) {
        Some(value) => value,
        None => return Err(BadLine { line }),
    }
}

fn total(lines: List<str>) -> int ! BadLine {
    let mut sum = 0;
    for line in lines {
        sum += price(line)?;
    }
    sum
}

fn main() {
    match total(["tea=3", "milk"]) {
        Ok(sum) => print(sum),
        Err(error) => print("wrong line: {error.line}"),
    }
}
```

- `T ! E` is a result that can fail, and `T ! A | B` has two kinds of error. A success needs no `Ok(...)`: the last value is the result. There is no `(T ! A) ! B`. `type Failure = A | B;` names a union, for `T ! Failure` and for a parameter such as `failure: Failure`. A `match` on a fallible value has arms such as `Err(e: A) => ...`; on the error itself, `e: A => ...`.
- If `take<E>` expects a callback of type `fn() -> int ! A | E`, then `take(read)` infers `E` as `B` when `read` returns `int ! A | B`, regardless of the declaration order of `A` and `B`. If `read` returns only `int ! A`, `E` adds no errors. If `read` returns `int ! B`, the call fails to type-check because `A` is missing.
- `?` gives an error to the caller. In a function that gives an `Option`, `items.first()?` gives `None` to the caller. In a function that can fail, give `None` an error first: `items.first().or_error(MyError { ... })?`. The error is built only when it is needed, also when a `pure` function builds it. In another function, write `let Some(x) = value else { ... };`. For a second try, write `options.get("name").or(defaults.get("name"))`.
- For a list of strings, `items.first().and_then(int::parse)` gives an `Option<int>`, not an `Option<Option<int>>`. Add `.is_some_and(n => n > 0)` to test for a positive number. An empty list or invalid number gives `false`.
- There is no `unwrap`. A test can use `?` on every error, also in `assert(load(path)? == "x")`, and then it fails with this error. A helper function of a test needs the error in its result type. For a fault of the program, write `let Some(x) = value else { panic("...") };`.
- An assignment has no value, so an arm of a `match` needs braces: `"a" => { out += "x"; }`.

## Arguments of a program

`osso run --help` shows the Osso command options. `osso run app.osl -- --help` passes `--help` to the program.

`osso run app.osl -- one two` passes `one` and `two` to the program. `cli::parse` reads them as text with `env::args()`.

```osso
use std::cli;
use std::cli::{Help, Short};

struct Args {
    #[Help { text: "who gets a greeting" }]
    names: List<str>,
    #[Short { letter: "g" }]
    #[Help { text: "the first word" }]
    greeting: str = "Hello",
    loud: bool,
}

fn main() {
    let args = cli::parse::<Args>("greet", "Greets people.");
    let end = if args.loud { "!" } else { "." };
    print("{args.greeting} {args.names.len()} people{end}");
}
```

`greet Ann Bo -g Hi --loud` prints `Hi 2 people!`. `greet --help` shows each argument with its help, and a wrong argument ends the program with exit code 2. With `osso run`, the arguments come after `--`. For commands such as `shop add tea`, use an enum: the variant `Add { name: str }` is the command `add` with its arguments, and `#[Help { ... }]` stands before the variant.

With `version: "1.2"`, the pure functions `cli::read` and `cli::read_bytes` return `Err(CliError::Help("greet 1.2"))` when they reach the `--version` option for `greet`, without printing or exiting.

### Scan options in argument order

Use `cli::scan_bytes(env::args_bytes())` when the order of options and operands matters. `next()` returns one item at a time, including repeated options, and returns `None` at the end. A short cluster gives one `Argument::Short` per byte, with its one-byte name and the original word. `Argument::Long` gives the name including `--` and the optional bytes after the first `=`. For example, `--tag=` gives `Some(b"")`, not `None`. A lone `-` is an operand. When `next()` reads `--`, it skips that word and returns all subsequent words as operands.

The caller decides which options take values and which inputs are valid. For a short option or a long option without `=`, call `take_value()` to consume the rest of the short cluster or the next word verbatim, even `--`. It returns `None` if there is no value. For a long option with `=`, use the attached bytes instead.

Save this as `scan.osl`. It takes a value only for `-n` and prints operands as hex so it can show any bytes.

```osso
use std::cli;
use std::cli::Argument;
use std::env;

fn main() {
    let mut scan = cli::scan_bytes(env::args_bytes());
    while let Some(arg) = scan.next() {
        match arg {
            Argument::Short(name, _) => {
                if name == b"n" {
                    match scan.take_value() {
                        Some(value) => print("n: {value.to_hex()}"),
                        None => print("n: missing value"),
                    }
                } else {
                    print("short: {name.to_hex()}");
                }
            },
            Argument::Long(name, _) => print("long: {name.to_hex()}"),
            Argument::Operand(word) => print("operand: {word.to_hex()}"),
        }
    }
}
```

Run `osso run scan.osl -- -vvn5 - -- -v`. It prints `short: 76` twice, then `n: 35`, `operand: 2d`, and `operand: 2d76`, each on its own line.

### Keep raw path bytes

Use `cli::parse_bytes` with an explicit `List<bytes>` when a path can contain non-UTF-8 bytes. The fields `bytes`, `Option<bytes>`, and `List<bytes>` keep the original bytes. Other fields still require UTF-8 and use the usual typed parsing.

Save this as `raw_path.osl`. The default path is `-`.

```osso
use std::cli;
use std::env;

struct Args {
    path: bytes = b"-",
    count: int = 1,
}

fn main() {
    let args = cli::parse_bytes::<Args>("raw_path", "Shows the exact path bytes.", env::args_bytes());
    print(args.path.to_hex());
    print(args.count);
}
```

In Bash or Zsh, run `osso run raw_path.osl -- --path=$'a\xff' --count=2`. It prints `61ff` and then `2`, on separate lines. It does not open the path. With `--count=$'\xff'` instead, `cli::parse_bytes` reports that `count` is not UTF-8 and exits with code 2.

The first `--` belongs to `osso run`. A built executable takes the program arguments directly. In both cases, the [launcher](../specs/tooling.md#build-run-eval) rejects non-UTF-8 arguments before `main` unless the program links `env::args_bytes()`, as this example does. Linking it does not change `cli::parse`: that function still panics on non-UTF-8 arguments. Use the pure `cli::read_bytes` to get help or errors without printing or exiting.

Use `fs::list_bytes(dir)?` when you only need the exact entry names. By default, it sorts names by unsigned byte order. Use `fs::list_bytes(dir, sort: false)?` to keep the file system order, which can change between calls. Use `fs::entries_bytes(dir)?` when you need each entry's exact `name` and its `kind`. When the file system supplies the kind in the directory listing, this needs no additional metadata lookup for each entry. A symbolic link has kind `FileKind::Link` even if its target does not exist. Use `fs::join_bytes(dir, name)` to make each entry path. Keep the directory, name, and path as bytes. To check the kind of a single path, use `fs::metadata_bytes(path)?.kind`. This lookup does not follow a symbolic link at the end of the path. For `FileKind::Link`, use `fs::read_link_bytes(path)?` to get the exact target bytes without resolving the target, even if it does not exist. Use `Reader::open_bytes(path)?` to open a file by its byte path. Inspection and opening are separate operations: the path can change between them, and the open can follow a symbolic link.

Use `fs::target_metadata(path: str)` for a text path or `fs::target_metadata_bytes(path: bytes)` for a byte path when you want metadata for the target. Both return `Metadata ! IoError` and use the `Files` effect. They follow symbolic links without decoding target names as UTF-8, even when the input is a text path. If the lookup fails, `IoError.path` shows the original input path, not the target path. For a path that is not UTF-8, the error shows byte escapes. Use `fs::metadata` or `fs::metadata_bytes` instead to inspect the final link itself.

If the file is already open, use `reader.metadata()`. It describes that open file even if the original path now points to a different file. It does not move the read position or discard buffered bytes.

### Read from a file or standard input

Use `Input::open(path)?` for a text path or `Input::open_bytes(path)?` for raw path bytes. Only `-` selects standard input. To open a file named `-`, use `./-` or `Reader::open("-")?`.

Use `input.read_record(b'\n')?` for a line of bytes or `input.read_record(0)?` for a NUL-delimited record. The result includes the delimiter if present. If EOF comes first, the result contains the remaining bytes. An empty result means there are no bytes left. The entire record must fit in memory. To read long records in bounded pieces, use `input.read_until` as shown below.

```osso
use std::env;
use std::fs::IoError;
use std::io;
use std::io::Input;

fn main() -> () ! IoError {
    let path = env::args_bytes().first().unwrap_or(b"-");
    let input = Input::open_bytes(path)?;
    loop {
        let part = input.read_until(b'\n')?;
        if part.is_empty() {
            break;
        }
        io::write_bytes(part);
    }
}
```

This copies the first file or standard input without decoding the bytes. `read_until` keeps the delimiter. At the limit (default 1 MiB), the next read continues from the next byte. Copies share a position. `Input::Stdin` also shares it with `io::read`.

Use `input.read(limit)?` when you want to process bytes as they become available. It can return fewer bytes than the limit before EOF. Use `input.read_up_to(count)?` when you want full blocks and can accept a short final block. It waits for `count` bytes across short reads and, for a positive count, returns fewer bytes only at EOF. Use `input.read_exact(count)?` when early EOF must be an error.

Use `std::io::read_up_to(count)` to read directly from standard input or `fs::Reader.read_up_to(count)` to read directly from a file. With all three forms, a count of zero or less returns empty bytes without consuming input. The buffer grows as bytes arrive. If a read returns `IoError`, file input keeps the partial bytes for the next read, but standard input discards them.

A successful `fs::Reader.seek` clears pending bytes; a failed seek keeps them for the next read.

### Batch small writes to standard output

Use `io::BufferedStdout {}` to group small byte writes. It writes the whole buffer when it reaches 65,536 bytes. Dropping the buffer does not flush it. Save the result of the work, flush, then propagate the error with `?`. This sends pending bytes on success and when a read returns an early error.

```osso
use std::env;
use std::fs::IoError;
use std::io;
use std::io::Input;

fn copy(input: Input, mut out: io::BufferedStdout) -> () ! IoError {
    loop {
        let part = input.read_until(b'\n')?;
        if part.is_empty() {
            break;
        }
        out.write_bytes(part);
    }
}

fn main() -> () ! IoError {
    let path = env::args_bytes().first().unwrap_or(b"-");
    let input = Input::open_bytes(path)?;
    let mut out = io::BufferedStdout {};
    let result = copy(input, mut out);
    out.flush();
    result?;
}
```

Direct writes still bypass the buffer. Flush before a direct write if it must follow the buffered bytes. Buffered writes use the same failure behavior as `io::write_bytes`: a closed pipe ends the program with exit code 0; another write failure prints a message and ends it with exit code 1.

## Tests

```osso
pure fn double(value: int) -> int {
    value * 2
}

test "double" {
    assert(double(4) == 8);
    assert(!["a", "b"].contains("c"));
}

fn main() {
    print(double(21));
}
```

`assert` is a function with one condition: not `assert x;`, and not `assert(a) == b;`. When `assert(a == b)` fails, the message shows both values. To expect any error, write `assert(load(path).is_err());`, and for one error `assert(load(path) == Err(Missing { path }));`. `osso test` runs the tests of a project, and skips a test that passed when its code is still the same. A file `src/price.test.osl` tests `src/price.osl`: it needs its own `use` lines, also for private items. A test that touches the computer names it: `test "load" uses files { ... }`, with `files`, `network`, `clock`, `processes`, `environment`, `input`, `random` or `libraries`. `fs::create_temp_dir()` in a test needs no cleanup: `osso test` removes the directory at the end. A `pure` function does no input or output, and it calls only functions that are `pure` too, also in its own module. You can leave `pure` out everywhere, except in a contract (`requires`, `ensures`) and where a trait asks for it.

Generated contract checks can sample exact numbers from `requires`, including
fractions such as `x == 3 / 17` or `x == -0.03125` for `x: num`. They can also
sample `float`, text, and byte literals.
Write a direct equality with the parameter on either side, for example
`n == -(514 / 2)`,
`("猫" == mode || mode == "犬") && n > 0`, or
`sep == b"\xff\x00" && data.len() == 4`. The generator can also use a direct equality
between parameters of the same type. For `xs == ys && ys == b"123456789"`,
it can copy the suggested bytes from `ys` to `xs`. The checker still tests the full
`requires` and also tries ordinary candidates without the hints. Direct comparisons
such as `a.len() == 12`, `s.byte_len() == 24` and `t.char_count() == 6` can guide
each argument separately. Direct and pooled length targets share a budget of
4,096 with text and byte literals. Numeric arguments do not use this budget. The checker does not guarantee
that it will try each suggested value or that any input will meet `requires`.
See [argument hints](proofs.md#argument-hints-in-generated-checks).

A generated check of a function with no parameters makes one call. If the call
returns normally, the check passes with one generated input. If the function's
own `requires` rejects the call, the check reports `too few inputs` with zero
accepted inputs and explains that the only call was rejected. It does not
report a minimum or suggest a different input. A panic or a failed
postcondition is a failure.

For a function with parameters, the checker tries at most 10,000 candidates and
stops at 500 accepted inputs. It checks the two-second sampling limit before
each attempt, even if the previous attempt could not generate an argument.
This limit does not interrupt generation or a call. The separate per-test `--limit` also applies to functions with no
parameters. If the check ends without a failure and fewer than 20 inputs met
`requires`, it reports `too few inputs` with the count and the minimum for a
pass. It suggests a test that calls the function with a valid input.

A `too few inputs` result does not count as a pass or a failure in the summary.
It does not change the exit code, and the next run that selects the check tries
again.

Use `osso test --counts` to print accepted input counts before the summary. It
prints one line for each generated check that ran and passed. For example:

```text
checked: app "contract of answer": 1 generated input
checked: app "contract of identity": 500 generated inputs
```

Failed or undecided checks, reused passes, and ordinary tests do not get these
lines. The option does not change reports of too few inputs, pass caching,
input generation, or `osso prove`.

## What costs time

Instructions of the processor for one operation in a release build, measured on amd64:

| Operation | Instructions |
|---|---|
| `+`, `-`, `bit_and` of ints, `div` by a constant, a sum of floats | 1 to 5 |
| A record, a tuple, an `Option` or an error that goes only into a small function or out of it | 0 to 5 |
| `list[i]`, `list[i] = x`, `data[i] = x` | 10 to 20 |
| The same through a field, `self.items[i] = x` | 5 more for each field |
| `list.push(x)` | 20 |
| `text += "ab"` | 110 |
| A new record in a list, a map or a field | 140 |
| `map[key] = x` with an int as the key | 270 |
| The same with a tuple or a record as the key | 970 |
| `/` or a sum with a fraction (`num`) | 320 to 410 |
| A new text, `"a{i}"` | 460 |
| The first change after a copy of a list | 17 for each item |

The low cost for a record assumes that the compiler can remove most of the work. A release build can pass [up to eight words](../specs/compiler.md) as separate values. A recursive call can pass all those fields again at each level. In a loop of 300,000 iterations with ten recursive calls per iteration, passing a six-field record took 198.6 million instructions for the whole loop, compared with 126.3 million for two fields. The loop read the same two fields in both cases.

So in the inner loop of a program: give a function that changes one buffer the buffer itself (`mut data: bytes`) and not the record that has it; make one int from two small ones for the key of a map (`y * width + x`); write `list.push(x)` and not `list += [x]`, which makes a list first (360); and use `div` or floats, not `/` on ints. Elsewhere, write the code that is easiest to read.

To count split parts, call `len()` directly on `text.split(separator)` or `data.split(separator)` for `str` or `bytes`. This counts the parts, including empty ones, without building a list. An empty separator still causes a panic. If you store the result of `split` first, it still builds a list.

## Build an executable or library

Run `osso build` to build the project in the current directory. Use `--library` to build a shared library instead. If the default output path or the path you give with `-o` resolves to a loaded source file, test file, `osso.toml` manifest, file read by `include_text` or `include_bytes`, or file in the [Rust binding scan](bindings.md), the command stops without replacing that file. Use `-o` with a different path to continue. This check also applies when the output path is a symbolic link to one of those files.

## Find more

- [Examples](../../examples/), each with its output
- [Standard library](../specs/standard-library.md), [tools](../specs/tooling.md), [grammar](../specs/grammar.md)
- Speed: `osso build --release`. A dev build checks contracts and shows the values of variables in a panic; a release build does not. To see where the time goes, set `OSSO_PERF=1` for the program and use `perf record` and `perf report`: they then know the names of its functions. The runtime has no names in it, because they would make every program larger; to see them too, build `osso` with `CARGO_PROFILE_RELEASE_STRIP=debuginfo cargo build --release`, and the program with that `osso`. For the hot lines of a release build, set `OSSO_PERF=lines` and use `perf script -F ip,sym | awk '{print $2}' | sort | uniq -c | sort -rn | head`.
