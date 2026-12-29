# Language

The contract for syntax and semantics. USER: the language is Osso, and its files end with `.osl`. Source is in `compiler/`. The formal grammar is in [grammar.md](grammar.md), the compiler contract in [compiler.md](compiler.md), the commands in [tooling.md](tooling.md), proofs in [proofs.md](proofs.md). The original request is [design-brief.md](../design-brief.md).

**Marks.** Each section or bullet carries one:

- **USER**: the user stated or accepted it. A change needs the user's approval.
- **PROPOSED**: a default from the brief. It can change with a stated reason in [Decision log](#decision-log).
- **CHOSEN**: a detail that the brief left open, decided in this project. It can change in the same way as PROPOSED.

A box is checked only when a test asserts it, or when a recorded measurement shows it ([comparison.md](../wiki/comparison.md)).

## What it must do

### Purpose

- [x] USER: compile faster, use less build directory space and give simpler programs than Rust. Agents write most of the code. Rust libraries are the ecosystem: compile them once, then rebuild only our code.
- [x] USER: Rust-like syntax.
- PROPOSED: first design rule (a rule for the design, no test can prove it): you can understand a line by reading it and the definitions it names.

### Values and bindings

- [x] PROPOSED: `let` is immutable, `let mut` is mutable. There is no null; use `Option<T>`.
- [x] PROPOSED: record literals with spread: `User { ...old, name: "Ada" }`. CHOSEN: the spread comes first and occurs at most once.
- [x] PROPOSED: no lifetimes and no visible ownership; automatic reference counting; no hidden shared mutable state.
- [x] CHOSEN: all data has value semantics. `let mut b = a; b.push(1)` never changes `a`. The runtime copies on write only when the storage is shared.
- [x] CHOSEN: a variable gives its value away at its last use, in dev and in release builds. So `fn added(items: List<int>, item: int)` can change `items` without a copy when its caller does not use the list again, and a loop of such calls takes linear time. A value that can hold a resource, such as a socket or a database connection, stays in its variable to the end of the scope: a resource closes at a place that the reader can see. A stored closure (`let f = x => ...`) stays to the end of the scope only when a value that it captured can hold a resource. The same holds for the last read of a field of a variable, also in a pattern, so `let mut items = self.items; items.push(x); Stack { ...self, items }` makes no copy when `self` has no other reference. A field of a field (`self.inner.items`) still shares its storage.
- [x] CHOSEN: a change copies only when another value that the program still needs shares the storage. After its last use, a variable does not count, and the value of a `match` does not count in the body of an arm. So `let row = rows[i]; let size = row.size; rows[i].size = size + 1` changes the list in its place. A matched value that can hold a resource stays to the end of the arm or block, also when the pattern does not name it: `if let Some(_) = FileLock::try_take(path)? { ... }` holds the lock in the whole block. `let _ = value` drops the value at once.
- [x] CHOSEN: a closure parameter can be a tuple pattern: `ages.entries().map(((name, age)) => ...)`. The inner parentheses show that the closure gets one value; `(name, age) => ...` always has two parameters.
- [x] CHOSEN: closures capture values, not variables. A closure that reads only a field of a variable (`self.ids`) captures that field and not the whole variable, so a change of another field needs no copy. A closure that uses the whole variable, also to call a method of it, captures all of it. A closure cannot assign to a captured variable.
- [x] CHOSEN: a parameter is mutable only when it is declared `mut`, and a non-receiver call site repeats the word: `fn fill(mut buf: List<int>)`, `fill(mut xs)`. A `mut self` method needs a `let mut` receiver.
- [x] CHOSEN: the parts of an expression are evaluated from left to right, and the receiver is the first argument. A whole variable that a later argument of the same call changes is an error (E0446): in `heap.at(heap.add())`, `at` would get the `heap` from before `add`, which no program wanted and two writers took for something else. Use a `let` for the index, or `let old = heap;` for the old value. A part of a variable, as in `both(heap.count, heap.add())`, is read before the change. A `mut` argument or receiver is the variable itself, so `heap.put(heap.add())` changes the `heap` that `add` has changed, and nothing gets lost.
- [x] CHOSEN: `match mut place { Data::Items(items) => items.push(x), ... }`, `if let Some(n) = mut place` and `while let` change the parts of a value in place: each name of the pattern is the part itself, not a copy. Rules:
  - The place is a `let mut` variable or a part of one, as for a `mut` argument.
  - While a pattern has names, the variable that holds the value cannot be used (E0435). An arm without names can use and replace it, and so can `else`.
  - A guard cannot use that variable or change a part, because then no later arm could match.
- [x] CHOSEN: data cannot form reference cycles, because no value can be changed through a second reference. This closes the open cycle question for data: no weak references and no collector. A channel that is sent through itself can leak; the documentation must say so.

### Numbers and text

- [x] USER: no zoo of string and integer types, and exact arithmetic by default.
- [x] PROPOSED: `int` is unbounded with a machine-word fast path. `num` is an exact rational: `0.1` and `1 / 3` are exact. `float` (IEEE 754 binary64) only on request: `0.5f`.
- [x] PROPOSED: `int` converts to `num` implicitly. In `[1] + shares` and `(1, 2) == pair`, the literal takes its type from the other side. Mixing `num` or `int` with `float` is a compile error that names the conversion.
- [x] CHOSEN: `/` on two `int` values gives `num`. `a.div(b)` is floor division and `%` is its remainder, so `a == a.div(b) * b + a % b`. Division by zero panics for `int` and `num`; `float` follows IEEE 754.
- [x] CHOSEN: `float.show()` uses the fewest significant decimal digits that round back to the same finite float. Choose the nearest such decimal. If two are equally near, choose the one with an even last significant digit. Use `e` notation when the decimal exponent is less than -4 or greater than 15. Omit the `+` sign for positive exponents. In fixed notation, whole floats keep `.0`. Positive and negative zero give `0.0` and `-0.0`. Positive infinity, negative infinity and NaN give `inf`, `-inf` and `NaN`.
- [x] CHOSEN: `round()` and `round_even()` on `num` and `float` give the nearest `int`. At an exact half, `round()` rounds away from zero and `round_even()` chooses the even neighbor. For example, `(-2.5).round()` gives -3 and `(-2.5).round_even()` gives -2. Both methods panic for NaN and infinities.
- [x] CHOSEN: `value.round_f32()` gives the same `float` as writing one binary32 value with `std::binary` and reading it back. It rounds to nearest with ties to even, including subnormal values. A result of zero or infinity retains the sign. NaN stays NaN. It does not introduce another numeric type.
- [x] CHOSEN: `x.is_sign_negative()` tests the sign bit of a `float`. It distinguishes `-0.0` from `0.0` and also works on NaN. `x.copysign(y)` returns `x` with only the sign bit replaced by that of `y`, including when either operand is NaN.
- [x] CHOSEN: `x.log1p()` gives the natural logarithm of 1 + x. `x.expm1()` gives e to the power x minus 1. Both retain small results near zero, preserve signed zero and propagate NaN. `log1p` gives negative infinity at -1 and NaN below -1. `expm1` gives -1 at negative infinity. Both give positive infinity at positive infinity.
- [x] CHOSEN: `float.significant(digits)` rounds to at most that many significant decimal digits, with ties to even. A nonpositive count panics. If the rounded decimal exponent is below -4 or at least `digits`, use `e`, a sign and at least two exponent digits. Omit trailing fractional zeros and an unused decimal point. Keep `-0`; use `show` for infinities and NaN.
- [x] CHOSEN: `num` prints as an exact decimal when it has one (`0.1`), otherwise as a fraction (`1/3`). `x.fixed(2)` gives rounded text, and `x.fixed(2, thousands: ",")` groups the digits: `1,234.50`. A `float` has the same method; it rounds the exact value of the float, and NaN and the infinities give the text of `show`. `a.gcd(b)` of two ints is never negative, and `float::pi()` is the float nearest to π.
- [x] CHOSEN: `(a..b).reversed()` and `(a..b).step_by(n)` give a `List<int>`, as `map` and `filter` of a range do, and a `for` loop over them counts without a list. A step below 1 is a panic. 44 places in 23 projects used `while` with `at -= 1` or a list of all ints for this; a forgotten `at -= 1` never ends.
- [x] PROPOSED: `str` (UTF-8) and `bytes`. CHOSEN: `str` has no `[index]` operator. `char_at(index)` returns the same `Option<str>` as `chars().get(index)` without building a list. It counts Unicode scalars from zero. Use `chars()`, `lines()` or `split()` to make a list. `is_char_boundary(at)` is true at the first byte of each Unicode scalar and at `byte_len()`. It is false inside a scalar and outside the text. `byte_offset_from_char(count)` gives the byte position after that many Unicode scalar values, or `None` outside `0..=char_count()`. `utf16_len()` counts UTF-16 code units. `byte_offset_from_utf16(units)` gives the corresponding byte offset, including the end of the text, or `None` for a negative count, a position past the end or a position inside a surrogate pair. `find(part)` and `rfind(part)` give the first and last starting byte positions, including overlapping matches. `split_once(separator)` and `rsplit_once(separator)` return the two parts at those positions without the separator. All four give `None` for no match. An empty part matches at the start and end. `slice(start..end)` and `find(part, start)` take byte positions; one inside a character is a panic. CHOSEN, an idea of the user: in the call of `slice` for `str`, `bytes` and `List`, `start..` goes to the end, as in `text.slice(3..)`. Such a range must be the direct argument of `slice`. It is not a value, so other uses, including `3.. |> text.slice(_)`, give E0413. `..end` starts at 0, and is a usual range everywhere. `str::from_code_point(39)` makes a character from its Unicode number, `str::from_code_points(numbers)` makes a text from many, and `code_points()` gives the numbers of a text. Both `from_` functions give `None` for a number that is not a character. `data[i] = 7` and `data[i] += 1` change one byte of `bytes` in place; a value outside 0 to 255 is a panic. `b'a'` is an `int`, the number of one byte, so a comparison with `data[i]` names the character; it is also a pattern: `b'0'..=b'9'`. One byte cannot be a `mut` argument. `data.overwrite(at, part)` puts `part` in the place of as many bytes, because seven programs (a linker, a file system, video and image decoders, a database) did this one byte at a time or built all of `data` again. `bytes` also has `find(part, start)`, [`contains(part)`](standard-library.md), `starts_with(part)` and `ends_with(part)`, and `to_list()` gives its numbers as a list. `bytes::join(parts, separator)` joins a list of `bytes`, because `list.join` makes a text.
- [x] PROPOSED: sized types (`i32`, `u8`, `f32`, ...) exist only as storage formats for FFI, binary formats and large arrays. A write checks the range. CHOSEN: they are the variants of `Format` in `std::binary`, not types: `pack` and `read` use them on `bytes`, and `Packed` is a compact array. A Rust library declares its own sizes, and a value that does not fit is a `ForeignError`.
- [x] PROPOSED: string interpolation: `"hello {name}"`. CHOSEN: `{{` and `}}` are literal braces; a sequence of decimal digits alone in braces, even with spaces around it, is an error, because `"[0-9]{4}"` is almost always a pattern; a text alone in braces is an error, because `["{", "}"]` would be a list with the one string `", "` (a program had this fault, and its tests passed); `r"..."` has no escapes and no interpolation.

### Types and traits

- [x] USER: a type declares the traits it implements, and traits work as types for parameters and variables. The user is unsure about this design but said it "fits for now", so keep it revisable.
- [x] PROPOSED: declaration in the header: `struct S3Storage: Storage & Named { ... }`. CHOSEN: the body holds fields, then methods; there is no inherent `impl` block. `enum` follows the same rule.
- [x] PROPOSED: `impl Trait for Type` only in the trait's module, for types you do not own. CHOSEN: these are the structs and enums of `std`; a type of the project names its traits in its header. A trait has one `impl` for each type: not one for `List<int>` and one for `List<str>`, because a value does not know its type arguments. CHOSEN: an `impl` can have parameters: `impl<T: Merge> Merge for List<T>` is for each list whose items have the trait. Each parameter is an argument of the type.
- [x] PROPOSED: generics only when types in a signature must match: `fn max<T: Ord>(a: T, b: T) -> T`. CHOSEN: `Self` already includes the type arguments of the enclosing type. In `Box<T>`, write `Self` for `Box<T>` and `Box<str>` for a box of text. `Self<str>` is E0301.
- [x] PROPOSED: no class inheritance, blanket impls, specialization or type-level computation. Explicit delegation is an option and is not in the first version.
- [x] CHOSEN: a field can have a default value: `retries: int = 3`. A literal can leave it out, and JSON, TOML and `std::cli` use it when the input has no value. It is a pure expression that is evaluated for each new value, and it cannot use other fields. A field without a default stays mandatory, so a new field is an error in each literal that needs a decision.
- [x] CHOSEN: `==`, `Show`, `Hash` and `Reflect` are structural and automatic when all fields support them. For a generic type, `Hash` and `Reflect` need each type argument to support them too, also one that no field uses. There is no `derive`. A type can implement `Show` or `Ord` itself in its header. In a value, two functions are equal when they come from the same place in the source and captured equal values; `f == g` for two functions is E0412. The type of the left side guides the right side, so `read() == Err(NotFound {})` also works when `read` has more errors.
- [x] CHOSEN: a type that names a trait has the methods of its parents too (`trait C: P`). An `impl` has only the methods of its own trait, so the type needs an `impl` for each parent (E0316). A type has a trait with only one list of arguments (E0309), so a value decides them: `Count: Iterate<int>` gives `T` in `fn first<T, I: Iterate<T>>(items: I)`. It does the same in a literal: `Reader { items: Count {} }` for `struct Reader<T, I: Iterate<T>>`.
- [x] CHOSEN: the arguments of a type must have the traits that its declaration asks for (E0402). This also applies to trait arguments and nested type arguments. Check these bounds in values, fields, generic parameter bounds, and parameter and return types, including those of methods without a body. The check also applies to traits in struct, enum, and trait headers, and to both the trait and the target type in an `impl` header. If a trait from an alias fails this check in a header, E0402 points to the alias use. In each written parameter and result type, report all missing traits at the type, whether or not the function has a body. Report the same missing trait for the same argument only once at a given location, but report it at each distinct location. For example, `struct Outer<T> { box: Box<T> }` needs `T: Named` when `struct Box<T: Named>` does.
- [x] CHOSEN: `return` and `?` cannot stand in a constant, a default value or a contract (E0444), except in a closure there. They have no function to leave: `requires { return 5; true }` changed the result in dev only.
- [x] CHOSEN: a struct literal cannot make a value of a type whose data is not in fields, such as `int`, `List` or `Channel` (E0445).
- [x] CHOSEN: a type parameter of a method cannot have the name of one of its type (E0203). Before, `fn go<T>` in `struct S<T>` silently meant the `T` of the struct.
- [x] CHOSEN: a method of a type needs only the bounds that its declaration in the trait names (E0304), because a caller sees only those. A header can name `Hash` or `Reflect`, itself or as a parent, only when all fields have it (E0402).
- [x] CHOSEN: a trait cannot have implementations for both `int` and `num`, because an integral `num` is the same value as an `int`.
- [x] CHOSEN: the left operand guides a tuple, list or `Option` on the right: with `sums: List<(num, int)>`, `sums == [(1, 2)]` is valid, as `n == 1` is.
- [x] CHOSEN: `float` is not `Hash` and cannot be a map key.
- [x] CHOSEN: `list.count(matches)` calls the predicate once per item in list order and counts each match, including duplicates. It returns zero for an empty list. It gives the same result as `list.filter(matches).len()` without building the filtered list. Use `list.len()` for the total number of items.
- [x] CHOSEN: `List<T>` implements `OrderedList<T>` when `T: Ord`. `sorted()`, `min()` and `max()` are equivalent to `sorted_by(x => x)`, `min_by(x => x)` and `max_by(x => x)`. Sorting is stable. The extrema return the first matching item in `Some`, or `None` on an empty list.
- [x] CHOSEN: `float` is `Ord`. `<`, `<=`, `>` and `>=` of two floats follow IEEE 754: with NaN, they are false. `compare` is a total order, where NaN stands after all other floats and `-0f` equals `0f`. `sorted_by`, `min_by`, `max_by` and the order of tuples use it, so `max_by` gives an item with NaN if there is one. Before, `float` had no order, and programs sorted by `x.to_num().unwrap_or(0)`, which is slow and puts NaN beside 0; one program had its own merge sort.
- [x] CHOSEN: built-in generic types are `Option<T>`, `List<T>`, `Map<K, V>` and `Set<T>`, plus tuples. Literals are `[1, 2]`, `["a": 1]` and `[:]`. `Map` and `Set` keep insertion order, so output is deterministic; `==` ignores the order.

### Errors

- [x] USER: exhaustive error handling, also at library boundaries.
- [x] PROPOSED: errors are unions in the signature: `fn load(id: int) -> User ! HttpError | DecodeError`.
- [x] PROPOSED: `?` propagates. It is a compile error when the caller's union lacks an error type, and the message gives the corrected signature. CHOSEN: `?` in a test accepts every error and fails the test.
- [x] CHOSEN: in a function or closure whose result is an `Option`, `value?` on an `Option` is `let Some(x) = value else { return None; };` with a hidden name. In every other function it is E0418, also with the result `Option<T> ! E`, where `None` can be a success or a failure: the program says which. A closure needs a known result type. Reason: 192 places in 51 projects wrote the long form, and new writers wrote `?` first.
- [x] PROPOSED: `match` is exhaustive. CHOSEN: match a fallible value with `Ok(user)`, `Err(HttpError::Timeout)` and `Err(e: DecodeError)`.
- [x] PROPOSED: an unmapped foreign failure becomes the mandatory `ForeignError`. CHOSEN: it has the library, the function and the message. A caught Rust panic also becomes `ForeignError`.
- [x] CHOSEN: a catch-all arm such as `Err(_)` counts as exhaustive only because the program states it. The compiler never adds one.
- [x] CHOSEN: every member of an error union is a struct or an enum. When the compiler expands an alias, it checks the substituted error members before it removes duplicates. After type inference, it checks the errors of fallible types and the members of unions that remain as value types outside `!`. Two members cannot be the same generic type with different arguments, such as `E<int> | E<str>`, because `match` cannot tell the values apart (E0310). A type parameter can be an error, alone or with others, and it can stand for a whole union: `fn transaction<T, E>(self, work: fn() -> T ! E) -> T ! SqlError | E`. For a closure, `E` gets all errors that the closure returns, or none. The compiler infers `E` from a callback that returns `T ! E` before it uses the expected error set for the enclosing call's `T ! A | E` result, because `E` can also include `A`. When a function argument must return `T ! A | E` and only `E` is unknown, its errors must include `A`. The compiler infers the remaining errors as `E`, possibly none, regardless of declaration order. For `X | Y`, other arguments can determine `X` and `Y`. If both remain unknown, supply the type arguments explicitly. The order of errors in a union does not assign them to parameters. A closure that is not an argument, such as `let read = path => fs::read_text(path)?;`, returns the errors of each `?` in its body.
- [x] CHOSEN: if a struct or enum uses a parameter as an error in a field, the argument must be a named error or an error union (E0310). This applies through nested fields, even if the program never reads that field or selects a different variant.
- [x] CHOSEN: if a generic body uses a type parameter as an error, its type argument must be a named error or an error union, even when the function signature does not show that use. After inference, check the type arguments of direct calls and named function values. If a type argument is itself a type parameter, apply the same requirement to that parameter, including through further forwarding. An invalid argument is E0310. Check the members of each local union together after substitution. `X | Y` cannot receive `E<int>` and `E<str>`, but two separate results can. Identical members count once.
- [x] CHOSEN: an alias can name a union, `type Failure = IoError | ParseError;`. After `!` it stands for its members, also beside others: `int ! Failure | Timeout`. Elsewhere it is the type of a value that is one of the errors, for a parameter, a field or a list: `fn explain(failure: Failure) -> str`. `==` compares it with one of its errors. It has no `Reflect` and no `Ord`, because the data of a value does not say which error it is. A pattern names one error, not the alias. Reason: 74 of the ported programs use unions, one of them the same union 44 times, and the writers of two programs tried such an alias.
- [x] CHOSEN: a fallible value cannot be the success of another one: write `T ! A | B`, not `(T ! A) ! B`.
- [x] CHOSEN: when the result of a call is a type parameter `T` and its place can fail, `T` can be the plain value or the whole fallible type, and the arguments of the call decide: `same(load())` and `same("text")` both fit `str ! IoError`. When they do not decide, `T` is the plain value. A literal in the arguments still gets its type from the place, as `[1]` in `same([1])` for `List<num> ! E`. Before, `T` was always the plain value, and a function that waits for the answer of another task could not give a fallible one.
- [x] CHOSEN: in a function with a fallible return type, a plain value returns as `Ok`; an error returns as `return Err(e)`.
- [x] CHOSEN: `is_ok()` and `is_err()` test a fallible value, mostly in tests. `load(path).ok()` gives `Some(value)` on success and `None` for every error. It replaces `match` expressions that discard the error in seven independent programs. `load(path).map_err(e => AppError { path: e.path })?` changes the error, and `load(path).unwrap_or("")` replaces any error by a value. The prelude declares the methods in `Fallible<T, E>`; `E` is the whole union. This declaration does not give the type another spelling. Write `T ! E`, also in `Option<T ! E>`. Reason: twelve places in `std` and the ports used four lines of `match` only to change an error, and the tests of two new programs needed a `match` only to expect an error.
- [x] CHOSEN: when the branches of an `if` or `match`, or the items of a list, are fallible and no type is given, the first one with the most errors gives the type. So `if a { Ok(1) } else { load() }` has the type of `load()`. Branches with different errors need a declared type.
- [x] CHOSEN: an unused fallible value is a compile error.
- [x] CHOSEN: `items.partition_point(item => item < x)` is the binary search of a list. It gives the number of items at the start that match, because the callers need the place before, at or after `x`, and also ranges and keys. The name is that of Rust and C++. The ports had written this loop by hand more than 20 times; 17 of the loops became one line. In release code it costs 1.5 times the loop by hand, and a call into the runtime would cost 5 times as much.
- [x] CHOSEN: a statement that only calculates a value and loses it is a compile error, as in `items.sorted_by(key);`, `text.trim();` or `count == 2;`. The compiler reports it only when the statement certainly has no effect: all its calls are to `pure` functions without `mut` parameters. `items.pop();` is good, a literal is good (`_ => 0` in a `match` whose value is not used), and `let _ = value;` loses a value on purpose. This is not a rule against unused code: the line runs, but its author expected a change.
- [x] CHOSEN: a literal key that is in a map literal twice, as in `["a": 1, "a": 2]`, is a compile error (E0456). For keys that the program calculates, the later entry replaces the earlier one.
- [x] CHOSEN: panics are for bugs only: explicit `panic`, failed `assert`, failed contract, index out of range, division by zero, stack overflow. A panic ends its task and cannot be caught inside it. Its report comes at once, because another task can wait for a message of the ended one; `join` gives the message too.

### Calls and pipes

- [x] USER: `.` for methods, `|>` for non-methods. CHOSEN: a plain call `f(x)` stays valid; the pipe is optional.
- [x] PROPOSED: `_` is mandatory, occurs exactly once per pipe step, and is valid only there: `title.trim() |> slugify(_) |> find_post(db, _)?`.
- [x] CHOSEN: a function with a `mut` parameter cannot be a value (E0433), and neither can `assert`. A table of such functions is a list of values of a trait whose method has the `mut` parameter.
- [x] PROPOSED: no general partial calls. Short closures `u => u.active`, functions as values, named arguments.
- [x] CHOSEN: positional arguments come before named ones. A parameter can have a constant default. For a call through a trait, the default of the trait counts. Check the type of a default on a trait method without a body even if a bound elsewhere in its signature fails. A type mismatch (E0401) points to the default expression.

### Macros and reflection

- [x] USER: avoid macros because of their cognitive cost, not their compile cost.
- [x] PROPOSED: typed read-only reflection (`T: Reflect`), attributes that are only data, no registration by annotation, pure functions at compile time without I/O, no runtime modification of types.
- [x] CHOSEN: an attribute is a constant record: `#[Json { name: "user_id" }]`. The compiler checks it as a struct literal, and each value must be a literal, also a default that the attribute leaves out. The struct has no type parameters (E0440), because `attribute::<A>()` finds it only by its name.
- [x] CHOSEN: a function with `T: Reflect` gets a hidden description of `T` from its caller. Only plain data has one: no functions, trait values, tasks or channels. A type cannot have a parameter with this bound, because its values do not know their type arguments; write the bound on the function.
- [x] CHOSEN: a trait can be the type of a value, which then hides its own type. A trait that must know that type is only a bound (E0317): one with a method that takes another `Self`, such as `Ord`, one with such a parent, and `Reflect`. Before, `let a: Ord = 1; let b: Ord = "x"; a < b` was a valid program that ended in the runtime.
- [x] CHOSEN: an alias can join traits, `type Key = Ord & Hash;`. As a bound or in the header of a type it gives all of them; an `impl` is for one trait (E0302).
- [x] CHOSEN: an alias can name any other type, also with parameters: `type ClassId = int;`, `type Table<T> = Map<str, T>;`. It is the same type under a second name, so two aliases of `int` can replace each other. Alias parameters need distinct names (E0203). An alias cannot add bounds (E0318). For `type Items<T> = Box<T>;`, each use of `Items` must meet the bounds of `Box`. A struct with one field is a separate type. The [compiler](compiler.md) can remove its object in a release build.
- [x] CHOSEN: `std::reflect` gives a type as a value (`type_of`), with the fields, variants and attributes of a declared type, so that a library in Osso can read and write a new data format. `take_apart` gives the parts of a value as `Data`, and `build` makes a new value from such parts; parts that do not fit the type are a panic. No function changes a value or a type.

### Modules

- [x] PROPOSED: explicit module-level imports, absolute paths, no wildcard, no import side effects.
- [x] CHOSEN: modules can import each other. Before, each cycle was an error (E0204). A module is one file, so the rule was stricter than that of Rust (cycles inside a crate) and of Go (cycles inside a package). Reason: a parser, a type checker or an interpreter calls itself through all its parts. Of 50 projects by fresh writers, five met the error, three of them made a trait or moved functions only to avoid it, and others kept one file of up to 7,000 lines. No part of the compiler needs an order of the modules. Constants of several modules still cannot need each other (E0442).
- [x] PROPOSED: the formatter adds unambiguous imports and removes unused ones. An unused import does not stop a dev build.
- [x] CHOSEN: one file is one module; its path gives its name. There is no `mod` declaration. The extension is `.osl` until the user names the language.
- [x] CHOSEN: `main` and each task reserve 256 MiB of stack. The available depth depends on the function and the space already in use. A small function in a dev build can reach about 4 million levels. `run`, `eval` and each test reuse the command's main stack rather than reserving a second one. A stack uses physical memory only for the pages that it touches. Additional tasks each reserve their own stack. A full stack is a panic with exit code 101, also when the runtime compares, hashes, shows, encodes or copies a very deep value.
- [x] CHOSEN: the value of a `const` can call pure functions. Each thread computes it once, at its first use, and keeps it. A panic in it is a panic of the program, not a compile error. Constants that need each other are E0442; when a function is between them, the program stops with a full stack.
- [x] CHOSEN: `include_text("data.txt")` is the text of a file at compile time, from the directory of the source file. The path is a text in quotes. `include_bytes("data.bin")` gives the `bytes` of a file. A file that is missing, or a text that is not UTF-8, is E0443. A test that uses the text runs again when the file changes.
- [x] CHOSEN: `std::prelude` is in scope everywhere; it declares the built-in types. No declaration or import can take one of its names (E0206), so `int` and `print` mean the same in every file. Before, `struct int` gave the message "expected `int`, found `int`". A function without a body is allowed in a trait, in `std` where the runtime provides it, and where a Rust library provides it.
- [x] CHOSEN: items are private to the module unless marked `pub`. Test modules are the exception; see [tooling.md](tooling.md).

### Concurrency

- [x] PROPOSED: isolated tasks with messages; no async coloring.
- [x] CHOSEN: `spawn(f)` gives `Task<T>`; `join()` gives `T ! TaskPanicked`. When `T` can fail too, the errors are one union: `int ! Bad` gives `int ! Bad | TaskPanicked`. `Channel<T>` has `send`, `recv`, `recv_within(seconds)` and `close`. `recv_within` gives the error `TimedOut` when no value came, so a task can wait for messages and also do something at a time; two programs had one more task for each timer. Tasks are OS threads in the first version.
- [x] CHOSEN: a message is copied into the receiving task, so reference counts stay non-atomic. Revise if measurements show that copies dominate.

### Purity

- [x] PROPOSED: purity is visible in signatures. CHOSEN: `pure fn` is checked: every function that it names is pure, so it does no I/O. It can panic. It can change its own variables and its `mut` parameters, because a `mut` parameter is only one more result.
- [x] CHOSEN: a pure argument of `unwrap_or`, `or`, `or_error`, `map` and `map_err` is calculated only when it is needed, as in `items.get(at).or_error(self.missing(at))?`. An argument is pure when it only names, builds or indexes values and all its calls are to `pure` functions without `mut` parameters; a call, a text or a comparison that gets an impure closure, or a value that can hold a function, is not pure. In a generic function, a value of type `T` can hold one. So nobody can see that it was skipped, except by the time or by a panic that does not come. Each other argument is always calculated, before the method runs. In the ports, 214 of 232 uses of `or_error` build a value, and a byte reader lost 18% of its instructions to errors that nobody read. A second method such as `or_error_with(() => ...)` would make each author choose.
- [x] CHOSEN: `first.or(second)` gives the first `Option` that has a value, as in `args.get(0).or(keywords.get("source"))`. Before, the language left it out, because `match` can say it. Reason: 6 of 49 fresh writers called it, and 22 programs wrote `Some(x) => Some(x), None => second` by hand, 39 times.
- [x] CHOSEN: `Option<T>.and_then` calls a function from `T` to `Option<U>` and returns its result without adding another `Option`. `is_some_and` tests a `T` and returns a `bool`. Both call the function once for `Some` and skip it for `None`, returning `None` and `false` respectively. Reason: seven trials tried `and_then` and 17 used `map` with `unwrap_or(false)`.
- [x] CHOSEN: a `pure fn` can call a function value that it receives. It is then as pure as that value; a function value made inside a `pure fn` is always pure.

## Implementation inventory

- `std/*.osl`: declarations of the built-in types and the standard library
- `compiler/src/resolve.rs`: imports, visibility and module order
- `compiler/src/types.rs`, `compiler/src/signature.rs`: declared types and trait checks
- `compiler/src/check.rs`, `compiler/src/check/`, `compiler/src/exhaustive.rs`, `compiler/src/hir.rs`: the type checker and its typed tree
- `compiler/src/standard.rs`: the embedded standard library
- `examples/*.osl`: example programs; each `.out` file has the expected output.

## Tests asserting this spec

- `compiler/src/resolve.rs` (test module): imports, visibility
- `compiler/tests/programs.rs`: the behavior of whole programs
- `compiler/src/check/tests.rs`: bodies, conversions, errors, `match`, purity, mutation
- `compiler/src/exhaustive.rs` (test module): pattern coverage
- `compiler/src/signature.rs` (test module): declared types, traits, `impl` placement

## Known gaps (current cycle)

- [ ] On a recursive call, the compiler drops a local error member such as `E<T>` before checking the union if the call expands `T` to a type such as `List<U>` that still has a parameter. This can hide E0310 when the dropped member would conflict with another member. The compiler follows these substitutions outside recursion.
- [ ] When forwarding a local error union through a generic body, the compiler can report E0310 before all type arguments are known. For example, it treats `E<Option<int>>` and `E<Option<T>>` as different even if a later call supplies `T = int`, which would make them identical.

## Decision log

| Date | Decision | Reason |
|---|---|---|
| 2026-12-23 | Value semantics with copy-on-write | Meets "no hidden shared mutable state" and removes the need for a cycle collector |
| 2026-12-23 | Copy messages between tasks | Non-atomic counts keep single-task code fast |
| 2026-12-23 | `pure fn` can have `mut` parameters | The first rule forbade it, so pure code could not build a list with `push`. Value semantics makes such a parameter an extra result |
| 2026-12-23 | Automatic structural equality and display | Removes `derive`, the most common macro in Rust programs |
| 2026-12-23 | `match mut` | Without it, a list in an enum was copied for each `push`: 100,000 pushes took minutes in a key-value server. To take the value out and put it back hides the intention |
| 2026-12-23 | Fields can have default values | Real programs had two structs for one configuration file, and `std::cli` had defaults as unchecked text. Parameters already had defaults |

## Out of scope

- Source compatibility with Rust: Rust libraries are used through bindings.
- User-defined macros (USER decision above).
