# Runtime

How values work at run time. The contract is in [compiler.md](../specs/compiler.md); the source is in `runtime/`.

## Values

Every value is one 64-bit word that describes itself:

| Low bits | Meaning |
|---|---|
| `...1` | A small int in the upper 63 bits |
| `010` | A value without data, such as `true`, `()` or `Tree::Leaf`: type in the upper 32 bits, variant in bits 3 to 31 |
| `110` | A `float` in the upper 61 bits |
| `..00` | A pointer to an object with a reference count. The fields of a record and the captured values of a closure are in the same memory block, directly after the object |

No word is 0, so an `Option<Value>` in Rust is one word too.

A `Map` or `Set` (`ordered.rs`) is a list of entries in the order of insertion and an index of words. A word of the index has 32 bits of the hash of a key and the position of its entry. A removed entry leaves a hole. The table remembers the last position that it found, because programs often read an entry and then write it: the second search compares one key and needs no hash. The hash (`key_hash.rs`) is SipHash-1-3 with one random secret for the whole process, because keys can come from outside the program. Small ints and texts have a direct path; other keys use the hasher of the Rust standard library.

Each thread keeps up to 256 free blocks for each number of fields from 0 to 8, and uses the last one first (`SPARES` in `runtime/src/value.rs`). The allocator gives a block again only after the others of its page, which are no longer in the cache of the processor.

Consequences:

- Generic code has one copy. It needs no hidden type arguments to copy, drop, compare or show a value.
- A trait value is the value itself. A trait call finds the method from the type in the value.
- An `int` has one of three forms: a small int in the word, `Data::Wide` for up to 128 bits in the object, and `Data::Big` with its own memory above that. A number always has the smallest form that fits, so equal ints look equal. Hashes and 64-bit words use mostly the second form.
- A `num` that is an integer has the form of an `int`, so that conversion does nothing. Equal numbers always have the same form.
- A fallible value is the plain value on success, and an `Err` record on failure.
- A `float` whose size is 0 or from 2^-127 to 2^129 is in the word. `FLOAT_BASE` moves its exponent so that the 3 highest exponent bits are always `110`, and a rotation puts them at the low end as the tag. So a read is a rotation and a subtraction. The two zeros get the tag of a value without data and a type number that no type has. Other floats, infinities and NaN are objects. Release builds keep variables in registers as plain numbers.

## Changes

A change to an object with a count above 1 copies the object first (`Value::data_mut`). So no other value sees the change, and data cannot form a cycle. `+=` on text, bytes or a list takes the old value out of its place first, so its count is 1 and it grows without a copy. `text = text + part` copies each time. In the same way, `map[key].push(item)` changes the list in the map, but a list from `map.get(key)` has a count above 1, so its first `push` copies it. The compiler drops a variable after its last use when a later operation could change something in place (`early_drop.rs`), so a value that nothing needs any more does not cause a copy.

`sorted_by` computes the keys in input order. Then, if the input list is unshared, it moves the items into sort storage instead of cloning them. A shared input list keeps its original order. `OrderedList.sorted` uses the items themselves as keys, without calling a key function. It builds ranks directly for small integers and floats. `OrderedList.min()` and `OrderedList.max()` compare borrowed list items without calling a key function. If items compare equal, they keep the first such item in input order.

The backward last-use scan (`last_use.rs`) reads the operations directly in one pass if the function has no labels. It does not allocate a list of scan steps. It clears the set of later uses at an operation that does not fall through. For a function with labels, the scan builds a step list and tracks uses at each label. Only a backward jump can require more passes.

A tuple that the patterns of a `let` or a `match` take apart at once is not allocated: each item has its own slot. This is also so when a block or the branches of an `if` or a `match` write the tuple (`Builder::matched_value`). A pattern that gives the whole tuple a name, and a tuple from a call, need the object.

`value == Some(x)`, and each `==` or `!=` with a variant, struct or tuple whose fields are written on the right side, compares the variant and then each field, without an object for the right side (`compiler/src/lower/equality.rs`). All parts of the right side are calculated first, because one of them can panic or change something.

`get` of a list, a map or `bytes` makes no `Option` when `unwrap_or`, `==`, `match`, `if let`, `while let` or `let ... else` opens it at once: `Op::HasItem` looks at the index, and the item gets its own slot (`compiler/src/lower/optional.rs`). It then costs the same as `items[i]` for a list. A pattern that gives the whole `Option` a name needs the object. For a map, `Helper::Find` gives the value or the word 0, which is not a value, and `Op::IsItem` looks at it. `first` and `last` of a list are `get` of the first and the last index. `pop` uses `Helper::Pop`, which also gives the word 0 for an empty list; a release build changes the length of an unshared list without a call. The statement `items.pop();` also makes no `Option`.

A function of the program whose declared result is `Option<T>` can have a second version, `FunctionId::Opened`. It returns the word of the value, or the word 0 for `None`, so it makes no object. A call that opens the result at once uses it; `add_opened` makes the version only when there is such a call. A closure, a call through a trait value and a call whose result is kept use the normal version. When contracts are checked and `ensures` names `result`, the second version makes the whole result and opens it at the end. So `while let Some(to) = next(at, step)` makes no `Option`, but `let mut to = next(at, step); while let Some(square) = to` does.

Both backends replace these direct calls on `text.chars()` with text operations: `get(index)` becomes `text.char_at(index)`, `first()` becomes `text.char_at(0)`, and `len()` becomes `text.char_count()`. Both backends also lower `text.to_bytes().get(index)` to `text.byte_at(index)`, so the lookup reads one UTF-8 byte without making a `bytes` value. Direct indexing with `text.to_bytes()[index]` also reads from the text without making a `bytes` value. The text is evaluated before the index. Unlike `get(index)`, direct indexing panics on an invalid index, with the same message as ordinary `bytes` indexing: it reports the index and the length in bytes, not in Unicode scalars. A separately stored `to_bytes()` result still makes a `bytes` value. Both `text.char_at(index)` and `text.chars()[index]` use a scalar iterator for short skips. For longer skips they use `byte_offset` to find the scalar's UTF-8 byte offset, then decode one scalar. The cutoff is a measurement, not a language rule. In a Rust 1.100.1 `-O` probe with `"aé😀".repeat(20000)`, 10,000 reads per index and `perf stat -e instructions:u`, the iterator and chunk scan respectively used 4,920 and 5,268 instructions per read at index 2,048, then 9,485 and 8,753 at index 4,096. The costs were close at 3,072 (7,183 and 7,100). An offset at the end of the text has no scalar. Direct indexing counts all the scalars only on a miss to report the same list length in the panic. The text value is evaluated before the index, so changing the original variable while evaluating the index does not change the lookup. A separately stored `chars()` result still makes a list.

`text.slice(direct_range).chars()[0]` reads the first Unicode scalar in the slice without allocating a suffix or a character list. It still checks both slice bounds before indexing, even though it only reads the first scalar. `text.slice(direct_range).char_count()` applies the same slice bounds checks, then counts Unicode scalars directly in the borrowed range without allocating a sliced text value.

For `text.chars().take(n).join("")`, `CharacterPrefix` clamps the count as `List.take` does. It finds the byte offset after that many scalars, or the end of the text if there are fewer. For `text.chars().slice(a..b).join("")`, `CharacterSlice` converts scalar bounds to byte offsets. It counts all scalars only if it needs the length for a range error. Both operations can reuse the text buffer. A stored range or a computed separator still uses the list operations.

`utf16_len()` checks the whole text for ASCII. `byte_offset_from_char` counts scalars and `byte_offset_from_utf16` counts UTF-16 code units. Both return UTF-8 byte offsets. With `r` units left, the lookup checks the next `r` bytes. If they are all ASCII, it advances by `r` bytes and stops. Otherwise it rounds the chunk end up to a scalar boundary, counts the units in the chunk and repeats for the remainder. Only the last scalar can exceed the remaining unit count. This happens when a UTF-16 position splits a surrogate pair. The result is then `None`.

For `for c in text.chars()`, the iterator keeps the original text and the byte offset of the next scalar. It advances by the UTF-8 length of each scalar it reads. A `break` leaves the rest unread. The same rule applies to each direct `chars()` input of a loop that unpacks a pair from list `enumerate()` or list `zip()`.

`unwrap_or` and `or_error` of an `Option` are a branch, not a call. When the argument has no effect, the program calculates it only when the value is missing. `effect.rs` decides that from the signatures: each function in the argument is `pure`, and none, also not `show` for a text or `compare`, gets an impure closure or a value that can hold a function. A type parameter counts as such a value. `prove` uses the same rule, and so does the error for a lost value. Any other argument is evaluated first. The same is true for `unwrap_or` and `map_err` of a fallible value and for `map` of an `Option`.

`len` and `is_empty` of a list or of `bytes`, and `byte_len` and `is_empty` of a `str`, read the number of items from the object: `Op::Length` (`compiler/src/lower/length.rs`). They make no call and no copy of the value. `len` of a map or a set is a call.

Both backends lower direct `text.split(separator).len()` and `data.split(separator).len()` on `str` and `bytes` to `Helper::SplitLength` (`compiler/src/lower/length.rs`). It counts one part plus one for each non-overlapping separator match, without building the list or its parts. An empty separator still causes a panic. If the program stores the `split` result first, `split` still builds the list and `len()` reads its length.

`for (index, item) in items.enumerate()` reads the original list. `for (offset, byte) in data.enumerate()` reads the original `bytes` in order, with zero-based byte offsets and integer values from 0 to 255. Neither loop builds a list of pairs (`compiler/src/lower/pairs.rs`).

`zip()` takes two lists, not two `bytes` values. `for (a, b) in left.zip(right)` reads the two inputs directly and builds no list of pairs. It reads the left input first. If the right input ends first, it discards one item from the left. Both methods build the result list unless the call is the direct input to a loop that unpacks the pair.

`for i in (a..b).reversed()` counts down and `for i in (a..b).step_by(4)` counts in steps (`compiler/src/lower/counted.rs`); a step that is not a literal builds the list.

`all`, `any` and `position` on bytes and lists, and `count`, `find` and `partition_point` on lists, use a loop in the caller (`compiler/src/lower/search.rs`), so release code can put the code of the closure into it. On a direct `text.chars()` input, `all`, `any` and `count` use the same scalar iterator as `for`. `all` stops reading at the first false result and `any` at the first true result. `count` reads every scalar.

`pad_start` and `pad_end` reuse the original text when they add no padding. If the byte length is at least four times the requested width, they need not count characters. See the [padding contract](../specs/standard-library.md#files-programs-environment-time).

`slice` of a list, `bytes` or `str` makes no range object when the range is written in the call, as in `items.slice(a..b)`: `Helper::Slice` gets both ends (`compiler/src/lower/slice.rs`). The end of `a..` is `()`, and the runtime takes the length. If the range covers the whole value, `slice` reuses its storage. So do `take` and `skip` when they keep every list item. For a shorter prefix, `slice` and `take` can truncate an unshared buffer in place if the result uses at least half its capacity. A smaller prefix gets a copy so that it does not keep a large buffer alive. `List.reversed` reverses an unshared list in place if its buffer is at least half full. Otherwise, it copies the items directly in reverse order. In `x.slice(..x.len() - 1)`, the length comes from the receiver that already holds `x`, so the call can take `x` if nothing else needs it.

`str.to_bytes()`, `bytes.to_str()`, and `bytes.to_str_lossy()` can move an unshared buffer that holds valid UTF-8 and uses at least half its capacity. For invalid UTF-8, `bytes.to_str()` still returns `None`, and `bytes.to_str_lossy()` still replaces invalid sequences with U+FFFD.

A list or tuple with only literals, such as `[(6, "a"), (7, "b")]`, is a constant like a text (`Constant::List`, `Constant::Tuple`): all uses share one value, and a change copies it. A `const` with a literal value is the literal itself at each use (`Context::literals` in `lower.rs`), so `HALF * x` costs the same as `0.5f * x`.

## Heap comparisons

In [MinHeap](../../std/heap.osl), index `i` is at depth `floor(log₂(i + 1))`. A push to a heap of size `n` starts at index `n`. Each comparison either stops the search or moves to the parent. A pop leaves `n - 1` items when `n > 0`. At each level with children it compares the children if both exist, then compares the smaller child with the displaced value. It stops or descends one level. Thus a push makes at most `floor(log₂(n + 1))` comparisons and a pop at most `2 × floor(log₂(max(1, n - 1)))`. Neither bound covers copying shared storage or the cost of one comparison.

After a dev build of the compiler, run `gdb -nx -batch -x bench/heap.gdb target/debug/osso` with Python-enabled GDB. The [probe](../../bench/heap.gdb) counts calls to the runtime's `order` function between output markers. Its descending integers force each push to reach the root. It checks each removal and the comparison bound at every size, including the empty heap. This is a separate dev check, not a dependency of the compiler or the default test run.

## Direct paths

Compiled code does the usual case of these operations itself. All other cases go to the runtime.

- Arithmetic and comparisons of two small ints. `-x` is `0 - x`, except for a `float`.
- For `<`, `<=`, `>` and `>=` against an integer constant outside the small-int range (`-2^62` through `2^62 - 1`), lowering uses `Op::CompareBound`. It puts the bound on the right and reverses the operator if it swaps the operands. Both the dev x86-64 and release LLVM emitters return a fixed Boolean for tagged small ints. They materialize the original signed constant only for boxed input, which they compare at runtime.
- An item of a list, and a field: to read it, or to change it when the object has a count of 1. The place of the address and the length in a `Vec` comes from `value::list_layout`.
- A `for` loop over a range that is written in the loop. It counts with the operations above and makes no iterator.
- A `for` loop over a list or `bytes`. It reads each item at its index. When the list has no other reference, the item moves out and `()` takes its place, so the body can change the item without a copy.

An operator or an index reads a variable in its slot and does not change the count (`Operand::is_kept`). This is safe for the left operand only when the right one cannot change a variable (`changes_nothing` in `lower.rs`). A runtime function always takes its arguments, so the path to the runtime first adds a reference.

## Early returns with `return` and `?`

On failure, `?` moves the failure value into the function's result slot and jumps to cleanup code. The success path keeps the expression result live and continues. Explicit `return` and `?` use the same cleanup code. Lowering tracks the oldest slots that stayed live since the previous return path. The new path drops only the newer slots in reverse order, then joins the cleanup code for the shared slots. For example, in `add(a, read()?)`, a failure drops the temporary argument `a` before the older locals. With no slots to drop, the path jumps directly to the common function exit.

## Calls and panics

For standalone executables, `osso build` copies the command, then appends the image (`compiler/src/image.rs`). The [`--library` mode](libraries.md) uses `libosso_library.so` as its base instead. Cargo builds the release `osso` package with one code generation unit and strips its symbols. This trades more Rust build time for a smaller copy in both Osso build modes. It does not limit parallel compilation of Osso modules. `compiler/build.rs` asks the linker to pack relative relocations in the command as `DT_RELR`. This reduces the size of every copy without removing unwind data or source positions. The flag does not apply to the shared object that Clang makes for release code.

The image header stores method and hook tables in key order. The linker orders field defaults by type number and then by declaration position before it assigns release code slots. Neither order depends on the compiler's hash tables. The loader still builds the runtime lookup tables from the stored offsets.

- A caller puts the arguments at the bottom of its frame. They are the parameter slots of the called function, so nothing is copied. A runtime function gets a pointer to the same place.
- `r15` points to the `Thread`: the stack limit, this thread's constants (literals, types, and each `const` that is more than a literal, which its function computes at the first use), and the addresses of the runtime functions for the language itself (`Entry`).
- Code does not depend on its address. Calls in the program are relative, and the image starts with one word for the address of each `std` function that it uses. The loader fills these words.
- A panic is a Rust panic. One unwind rule covers all compiled code, because each frame keeps `rbp`.
- An object frees its parts at once, while they are in the cache of the processor, to a depth of 32 (`MAX_DEPTH` in `value.rs`). Deeper parts wait in a queue, so a long chain of objects does not fill the stack.
- A panic frees the values of each frame that it leaves. `Ownership` in `ir.rs` tracks which slots own a value during each call. In release code, LLVM has a cleanup block for each such set of slots. The generated shared object links to `libgcc_s` for unwinding. A library host does not need to provide the unwinder symbols.

The compiler checks and lowers all bodies before `Linker::retain_reachable` selects which bodies to emit. The linker starts at `main` for a program or at every exported function for a library. For `test`, the linker starts at the written tests and enabled generated contract checks that match the name filter. Both build modes use the retained dev code to compute test keys. If every selected test has a reusable pass, the compiler skips linking and release optimization. For a partial cache hit, dev keeps the code already emitted for the keys. Release repeats the reachability check from pending tests and runtime entries before LLVM optimization. Both modes run only the pending tests. After proof search, `prove` builds a dev image only for contracts and dependencies that can run as standalone tests and need replay. It runs the solver's example or, for an unknown result, generates inputs. A generic specialization alone cannot trigger a build. `prove` does not compute test keys. It also keeps the entries for trait implementations and field defaults, including native wrappers. It follows direct calls, computed constants, and closure creation in the lowered code. Bodies outside this set get no machine code or trace region. Release builds discard them before record splitting and LLVM generation, so their literals do not enter the image. The linker still registers native calls from omitted bodies in the image's native table. At program startup, a reference to `std::env::args_bytes` there still opts the program into non-UTF-8 arguments.

In `compiler/src/reuse.rs`, test keys track trait method registrations separately from their function bodies. A referenced named type can reach a registration without a call to a trait method in the test. For example, the runtime can use `Show` during string interpolation or `Compare` during comparison. A registration identifies the trait method, the named type, and the function it selects. The key includes the registration and follows it to the function body, even if a direct call already reaches that body.

When the compiler computes test keys, it scans the reflected attributes once and adds each attribute to the hash of the type it annotates. This includes attributes on variants and fields. The compiler groups tests by identical ordered lists of direct dependencies, including parameter type dependencies for generated contract checks. It walks the dependencies once per group, with the always-included method registrations as additional starting points. Each test key combines the shared dependency hash with the hash of the test function itself. For a generated contract check, the compiler first adds each parameter's full type shape to the function hash in parameter order. This makes a change to tuple arity invalidate a saved pass even when the function code and reachable named types do not change.

In `compiler/src/test_run.rs`, each test child writes its `Checked` outcome as JSON to an internal report file, separate from captured output. The parent decodes `Holds` (ordinary pass or successful replay), `Generated(count)` (generated pass), `Broken(reason)` (failure), or `TooFew(count)` (undecided). It uses the variant to classify the outcome, not the text of the failure reason. If a child exits without a report, the parent uses its exit status to report a failure.

When the linker builds the dev panic trace (`compiler/src/trace.rs`), it converts source byte offsets to one-based line numbers and Unicode scalar columns. The serialized trace stores differences from the previous position, starting from zero in each region. Machine-code offsets never decrease, so their differences are unsigned. Line and column differences are signed because either coordinate can decrease. The trace also keeps a table of file paths. It does not store source text or the line-start and UTF-8 continuation-byte indexes used for the conversion. Release builds use the same calculation to emit LLVM debug locations.

For dev unwinding, the trace stores a table of code positions and cleanup list heads for each function. Each list entry stores a slot offset from `rbp` and an index to the next older slot. Zero marks the end of the list. When the owned set changes, the emitter reuses the entries for slots below the first changed slot and writes new entries for the owned slots at or above it. When the unwinder calls `code::free_frame`, the trace selects the last table entry strictly before the return address. It passes the slot offsets to `free_frame` in newest-to-oldest order without building a separate list during unwinding.

The dev panic trace stores variable names and their offsets from `rbp` once per function, in declaration order. During lowering, each named slot that gains or loses a live value updates the ranges of live indices in that table. Each range has an inclusive start and an exclusive end. At each panic position, lowering copies the current ranges into the position record. The dev emitter uses those ranges directly, but limits the stack overflow position at function entry to parameters. The report reads variable values only for the newest frame. Release lowering does not track or snapshot these ranges. LLVM uses the source spans from the position records for debug locations, not variable ranges.

## Release code

`llvm.rs` writes the same operations as LLVM text, and `clang` makes a shared object that the program loads from memory. Each function takes its arguments as values, so LLVM can put it into its callers. A large program becomes up to 16 units that `clang` compiles at the same time (`llvm::generate`). A unit has copies of the small functions of other units that it calls. A function with at most 40 operations has a higher limit for its cost (`llvm::SMALL`): `columns` needs 16% fewer instructions with it, for 4 to 7% more work in `clang`. A function with more than 100 operations is never put into its caller: LLVM would do that to each function with one caller, and its time grows faster than the size of a function. The functions in `ir::Direct` need no call: the bit operations, `min`, `max`, `abs` and `to_float` of small ints, `abs`, `sqrt`, `min` and `max` of `float`, `floor`, `ceil` and `round` of a `float` below 2^61, and `push` to a list or `bytes` that has space for the item. Code that the runtime or a function value calls has an entry in the dev form, with the distance to the direct form in the 8 bytes before it.

For release address lookup, `compiler/src/load.rs` reads the Linux amd64 shared object as little-endian ELF64. It reads DWARF from the object itself and uses raw DWARF function names without demangling. For a panic, it subtracts the load base and one byte from each return address before looking up source positions and inline calls. For address maps, it adds the load base to the object ranges.

A `for` loop that makes an iterator asks the runtime for the next item and gets the word 0 at the end. This word is not a value.

A function with int operations has two versions in release code. `ir::int_slots` gives the slots that probably always have a small int. The fast version relies on that: it does not test these slots before an operation and does not count references for them. It looks at each value when it puts it into such a slot. For a big int it jumps to the same operation of the general version, which uses the same slots. It comes back only at the end of a round of a large outer loop (`large_loops`), when all its ints are small again: an interpreter runs one loop for a long time, and one big int must not slow all that follows. A small loop has no way back, because LLVM improves it much more when nothing else enters it. So a wrong guess costs speed, not correctness. The slow path of an operation whose result goes into such a slot also continues in the general version (`join`), so the fast version has no call there and no second test of the result.

A call destroys the registers for floats. So one call on a rare path of a loop, such as an addition of ints that gives a big int, would put each float of the loop in memory. In a function with floats, the rare paths of ints and floats call small functions that keep all registers (`rare` in `llvm.rs`). A resampler of sound needs 33% fewer cycles with this. In a function without floats these functions gain nothing, and one program needed 9% more instructions, so they are not used there.

The fast version has no jump for an `if` with two sides that only copy small ints or do at most three cheap calculations on each side (`llvm/choice.rs`). It calculates both sides, tests that all results are small, and then selects. The processor often predicts such a jump wrongly, and that costs more than the second side. If a side does not fit, also the one that does not count, no slot has changed yet and the general version does the `if`.

A test for a big result is written so that LLVM can remove it or the processor does not wait for it. For `n + c` with `c > 0` and `n * c` or `c * n` with `c > 1`, the test is on `n`, not on the result. The small-int path returns `n` directly for `n * 1` and `1 * n`. After `i < count` LLVM can then prove that `i + 1` is small.

A slot that only one operation fills, with a word from the code, is read as that constant (`ir::word_slots`). A division by a constant power of two is then a shift. An operand that is a list item, or a field of one, is read in the list without a reference of its own (`peek` in `lower.rs`), when the other operand cannot change the list. Text and byte literals in comparisons and patterns can be read from the constant table without a new reference. So can a constant that a function computes, such as a table: `TABLE[i][j]` changes no reference count, except when the type is `float`. For `==` and `!=` on two `str` or two `bytes` objects, release code (`same_text` in `llvm.rs`) checks identity, length, and the first byte of nonempty values before it calls the runtime to compare the contents. In dev and release, a literal of at most 16 bytes used only for equality, including literal patterns, can be encoded as a length and bytes in the code (`ir::compared_literals`). When both operands are literals, the compiler keeps at least one object. A literal needed as a value, for example in a panic report, also keeps its object. In release, `match` on 497 texts takes about 440 instructions, near a lookup in a `Map`. In code without a jump, several writes to one place (`p[i].x += a; p[i].y += b;`) find the item and test its references once (`same_place.rs`, for dev and release). A parameter that a function only reads is borrowed (`borrow.rs`): the caller frees the argument after the call, or during a panic, and an argument that is a constant or a copy of an unchanged variable needs no reference. Calls through values and traits enter at `fNa`, which owns its arguments and frees the borrowed ones. Loads and stores have `!tbaa` tags (`Memory`): values, object headers, reference counts and floats have no address in common.

In release functions with at least 3,000 IR operations and no loops, LLVM keeps reference-count updates as `noinline` calls instead of expanding them into blocks. This reduces LLVM's control-flow work. Smaller functions and functions with loops can still inline these calls.

## Buffered input

A failed exact read can leave many records in a file or socket reader. `input.rs` keeps the first unread position so that taking a short record does not move the rest. Before reading more from the source, the reader moves the unread bytes to the front only if it has consumed at least as many. This also bounds the copying when the next exact read fails again.

## Tasks

The `osso` command and standalone programs use 64 MiB as the base size for automatic mimalloc arena reservations. This reserves virtual address space, not 64 MiB of resident memory, and leaves more address space for stacks. To override the default, set `MIMALLOC_ARENA_RESERVE` before launch (for example, `MIMALLOC_ARENA_RESERVE=128MiB`).

The launcher handles compiler help, version and unknown command names before it reserves the 256 MiB main stack. For a built program, `--help` is an argument to the program. Compiler arguments must be UTF-8. A built program and `osso run` after `--` accept non-UTF-8 arguments only if the program links `std::env::args_bytes`. The loader checks the image's native functions before starting `main`. A test process inherits this stack. The runtime reads the lower bound from the thread attributes so it accounts for stack space already used by the command.

A task is a thread. Reference counts are not atomic, so no counted object is shared: a message, the closure of `spawn` and the result of a task are deep copies. Channels and tasks are the exception; they are atomic references to one object. When `main` returns, the process ends and stops all tasks.

## Limits

- A type that is `int` cannot be told from an integral `num` at run time. A trait that has different implementations for both cannot be called through a trait value; the compiler must reject that program.
- Success and failure of a nested fallible value, `(T ! E) ! F`, cannot be told apart; the compiler must reject that type.
