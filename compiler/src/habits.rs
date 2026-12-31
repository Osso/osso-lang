//! What to write instead of the words of other languages.

/// The help for a word that has no meaning here, or not at this place.
pub fn replacement(word: &str) -> Option<&'static str> {
    Some(match word {
        "null" | "nil" | "undefined" | "NULL" => {
            "a value that can be missing is an `Option<T>`; write `None`"
        }
        "and" => "write `&&`",
        "or" => "write `||`",
        "not" => "write `!`",
        "is" => {
            "there is no `is`: write `==` for a value; for a pattern, write `if let Some(x) = value`, \
             or `match value { Some(_) => true, None => false }` where a `bool` is needed"
        }
        "uses" => "remove it: only a `test` says what it uses",
        "elif" | "elsif" | "elseif" => "write `else if`",
        "def" | "function" | "func" | "fun" => "write `fn name(value: int) -> int { ... }`",
        "lambda" => "write a closure: `x => x + 1`",
        "self" => "add it to the parameters of the method: `fn name(self)`",
        "assert_eq" | "assertEqual" => "write `assert(a == b);`",
        "expect" => "write `assert(condition);`",
        "where" => "write the bound at the type parameter: `fn name<T: Trait>(value: T)`",
        "..." => "a function has a fixed number of parameters; take a `List<T>`",
        "throws" => "write the error after the result type: `-> int ! IoError`",
        "class" | "record" => "write `struct Name { field: int, fn method(self) { ... } }`",
        "interface" | "protocol" => "write `trait Name { fn method(self); }`",
        "implements" | "extends" => {
            "write the trait after `:`, as in `struct Name: Trait { ... }` or `<T: Trait>`; there is no inheritance"
        }
        "raise" | "throw" => "return an error with `return Err(error)`, or stop with `panic(text)`",
        "try" | "except" | "catch" | "finally" => {
            "an error is a value: handle it with `match`, or pass it on with `?`"
        }
        "import" | "from" | "include" | "require" => "write `use module::name;`",
        "var" | "const" => "write `let name = value;`, or `let mut` for a variable that changes",
        "switch" | "case" | "when" => "write `match value { pattern => result, }`",
        "unless" => "write `if !condition { ... }`",
        "static" => "write `const NAME: int = 1;` outside a function",
        "do" => "write `loop { ... }` with a `break`",
        "pass" => "remove it; an empty block is `{}`",
        "True" => "write `true`",
        "False" => "write `false`",
        "this" => "in a method, write `self`",
        "new" => "write `Type { field: value }`, or call a function such as `Type::new()`",
        "len" => "write `value.len()`, or `text.char_count()` for a `str`",
        "range" => "write a range: `0..n`",
        "console" | "puts" | "echo" | "printf" => "write `print(value)`",
        "eprint" | "eprintln" | "perror" | "stderr" => "write `print_error(value)`",
        "input" | "readline" | "gets" => "add `use std::io::read_line;`",
        "open" => "use `read_text(path)` or `write_text(path, text)` of `std::fs`",
        "sorted" => "write `list.sorted_by(x => x)`; the function gives the key of an item",
        "sum" => "write `list.fold(0, (sum, x) => sum + x)`",
        "die" | "abort" | "todo" | "unreachable" => "write `panic(text)`",
        "assert_ne" => "write `assert(a != b);`",
        "dict" => "write a map: `[\"key\": value]`, or `[:]`",
        "public" | "export" => "write `pub`",
        "private" | "protected" | "internal" => {
            "remove it; without `pub`, only this module sees the name"
        }
        "foreach" => "write `for x in values { ... }`",
        "@" => "an attribute is `#[Name]`; a test is `test \"name\" { ... }`",
        "$" => "a name has no `$`; a text contains a value as `{value}`",
        "&" => "for the bits of two ints, write `a.bit_and(b)`; a condition has `&&`",
        "^" => "for the bits of two ints, write `a.bit_xor(b)`; for a power, `a.pow(b)`",
        "~" => "for all other bits, write `-1 - a`",
        "#" => "a comment starts with `//`",
        "async" | "await" => {
            "there is no async; write a plain `fn` and use `spawn` for concurrency"
        }
        "as" => "an imported name cannot change; a number has methods such as `to_float()`",
        "in" => "test a member with `list.contains(value)`, or `has(value)` of a `Map` or `Set`",
        "+=" | "-=" | "*=" | "/=" | "%=" => {
            "an assignment is a statement, not a value; put it on its own line"
        }
        "!" => {
            "pass an error on with `?`; handle a missing value with `match`, `unwrap_or(other)` or `let Some(x) = ... else`"
        }
        "?" => "write `if condition { a } else { b }`, or the type `Option<T>`",
        _ => return None,
    })
}

/// What to write instead of a method of another language.
pub enum Habit {
    Name(&'static str),
    Help(&'static str),
}

/// The way from a list of ints to `bytes`.
pub const LIST_TO_BYTES: &str = "write `pack(list, Format::U8, Order::Big)?`, with `use std::binary::{Format, Order, pack};` at the top";

/// The replacement of a method that a type of the prelude does not have.
pub fn method(ty: &str, word: &str) -> Option<Habit> {
    let help = match (ty, &*snake_case(word)) {
        ("List" | "bytes", "extend" | "append_all" | "push_all" | "concat" | "add_all") => {
            "write `a + b` or `a += b;`"
        }
        ("List", "to_bytes" | "as_bytes") => LIST_TO_BYTES,
        ("List", "index_of" | "index" | "find_index") => {
            "`list.position(x => x == value)` gives the index as an `Option`"
        }
        ("List", "binary_search" | "binary_search_by") => {
            "use `let i = list.partition_point(x => compare(x) < 0);` then `list.get(i).is_some_and(x => compare(x) == 0)` to check for a match. Compare each item to the target in the list's sort order"
        }
        ("List", "lower_bound" | "bisect_left") => {
            "`list.partition_point(x => x.compare(value) < 0)` gives the index before equal items in `sorted()` order. For `sorted_by`, compare the same keys used to sort"
        }
        ("List", "bisect" | "bisect_right" | "upper_bound") => {
            "`list.partition_point(x => x.compare(value) <= 0)` gives the index after equal items in `sorted()` order. For `sorted_by`, compare the same keys used to sort"
        }
        ("List", "sum") => "write `list.fold(0, (sum, x) => sum + x)`",
        ("List", "flat_map" | "flatten") => {
            "write a loop with `all += part;` that starts with an empty list"
        }
        ("List", "filter_map") => "write `filter` and `map`, or a loop with `push`",
        ("List", "partition") => "write `filter` twice, or a loop with `push`",
        ("List", "unique" | "dedup" | "distinct" | "to_set") => {
            "`Set::from(list)` has each value once; its `values()` is a list"
        }
        ("List", "group_by") => "write a loop that fills a `Map` with lists",
        ("List", "chunks" | "windows") => "write a loop with `list.slice(start..end)`",
        ("bytes", "map") => "write a loop with `for (at, byte) in data.enumerate() { ... }`",
        ("str", "rindex" | "last_index_of") => return Some(Habit::Name("rfind")),
        ("str", "rsplit" | "rpartition") => {
            "use `text.rsplit_once(sign)` for the parts before and after the last separator; for a path, use `fs::parent` and `fs::file_name`"
        }
        ("List", "clear") => "write `list = [];`",
        ("Map", "clear") => "write `map = [:];`",
        ("Set", "clear") => "write `set = Set::from([]);`",
        ("List", "shift" | "pop_front") => "write `list.remove(0)`",
        ("List", "unshift" | "push_front" | "prepend") => "write `list.insert(0, value)`",
        ("List", "swap") => {
            "keep one item in a variable: `let old = list[a]; list[a] = list[b]; list[b] = old;`"
        }
        ("List", "tail") => "write `list.skip(1)`",
        ("List", "sort" | "sort_by" | "sort_by_key") => {
            "`sorted()` gives a new list for items with `Ord`; to sort by one or more keys, use `sorted_by(x => x.a)` or `sorted_by(x => (x.a, x.b))`"
        }
        ("List", "sorted" | "min" | "max") => {
            "the items need `Ord`; use `sorted_by`, `min_by` or `max_by` with a key that has `Ord`"
        }
        ("List" | "Map" | "Set", "for_each" | "each") => "write a loop: `for x in list { ... }`",
        ("Map", "set" | "put") => "write `map[key] = value;`",
        ("Map", "update" | "extend" | "merge") => {
            "write a loop: `for (key, value) in other.entries() { map[key] = value; }`"
        }
        ("Map", "get_or_insert" | "entry" | "setdefault" | "or_insert") => {
            "write `if !map.has(key) { map[key] = value; }` before the use"
        }
        ("Set", "union") => "write `Set::from(a.values() + b.values())`",
        ("Set", "intersection") => "write `Set::from(a.values().filter(x => b.has(x)))`",
        ("Set", "difference") => "write `Set::from(a.values().filter(x => !b.has(x)))`",
        ("int" | "num", "sign" | "signum") => {
            "write `if x < 0 { -1 } else if x > 0 { 1 } else { 0 }`"
        }
        ("str", "len" | "length" | "size") => "use `char_count()` or `byte_len()`",
        ("str", "push" | "push_str" | "append" | "concat") => "add text with `text += \"more\"`",
        ("str", "to_int" | "to_num" | "to_float" | "parse" | "parse_int" | "parse_float") => {
            "use `int::parse(text)`, `num::parse(text)` or `float::parse(text)`"
        }
        ("str", "char_at" | "at") => return Some(Habit::Name("char_at")),
        ("str", "get") => {
            "use `text.char_at(index)` for a character or `text.to_bytes().get(index)` for a byte"
        }
        ("str", "substring" | "substr") => {
            "write `text.slice(start..end)`; the positions count bytes"
        }
        ("str", "split_whitespace" | "fields") => return Some(Habit::Name("words")),
        ("int", "hex" | "to_hex_string") => return Some(Habit::Name("to_hex")),
        ("int", "oct" | "octal" | "to_oct" | "to_octal_string") => {
            return Some(Habit::Name("to_octal"));
        }
        ("str", "format") => "write the value in the text: `\"{value}\"`",
        ("str", "join") => "write `list.join(separator)`",
        ("str", "zfill") => "write `text.pad_start(width, \"0\")`",
        ("str", "reverse" | "reversed" | "rev") => "write `text.chars().reversed().join(\"\")`",
        ("str", "isdigit" | "is_digit" | "is_numeric") => {
            "for one or more ASCII digits, write `!text.is_empty() && text.chars().all(c => \"0123456789\".contains(c))`"
        }
        ("Fallible", "unwrap" | "expect") => {
            "use `match`, `unwrap_or`, or `?` in a function that can fail"
        }
        ("Option", "unwrap" | "expect" | "get" | "value") => {
            "use `match`, `let ... else`, `unwrap_or`, or `?` in a function that gives an `Option`"
        }
        ("Option", "unwrap_or_else" | "unwrap_or_default") => "write `option.unwrap_or(value)`",
        ("str", "skip" | "drop" | "take" | "first" | "last") => {
            "`text.chars()` is a list with these methods, and its `join(\"\")` gives a text"
        }
        ("Option", "or_else") => {
            "write `first.or(second)`: a pure `second` is calculated only when it is needed"
        }
        ("Option", "map_or") => "write `option.map(x => ...).unwrap_or(value)`",
        ("Option", "exists") => return Some(Habit::Name("is_some_and")),
        ("Option", "flat_map") => return Some(Habit::Name("and_then")),
        ("float" | "num", "to_fixed" | "format") => return Some(Habit::Name("fixed")),
        ("int", "to_int" | "to_num") | ("num", "to_num") | ("float", "to_float") => {
            "the value has this type already: remove the call"
        }
        ("float" | "num", "to_int" | "trunc") => "write `x.floor()`, `x.ceil()` or `x.round()`",
        ("float", "asin") => "write `x.atan2((1f - x * x).sqrt())`",
        ("float", "acos") => "write `(1f - x * x).sqrt().atan2(x)`",
        ("float", "atan") => "write `x.atan2(1f)`",
        ("float", "sinh") => "write `(x.exp() - (-x).exp()) / 2f`",
        ("float", "cosh") => "write `(x.exp() + (-x).exp()) / 2f`",
        ("float", "log") => {
            "`x.ln()` is the logarithm to the base e; there are also `x.log2()` and `x.log10()`"
        }
        ("float", "ln_1p") => return Some(Habit::Name("log1p")),
        ("float", "exp_m1") => return Some(Habit::Name("expm1")),
        ("float", "exp2") => "write `2f.pow(x)`",
        ("float", "hypot") => "write `(x * x + y * y).sqrt()`",
        ("float", "sqr") => "write `x * x`",
        ("float", "is_inf" | "is_infinite") => "write `x.abs() == 1f / 0f`",
        ("num", "div") => {
            "`/` gives an exact `num`; for whole numbers, write `a.div(b)` in the place of `a / b`"
        }
        ("int" | "num", "sqrt") => "write `x.to_float().sqrt()`",
        ("int", "rem" | "mod" | "modulo") => "write `a % b`",
        ("List" | "Map" | "Set" | "bytes", "length" | "size") | ("Map" | "Set", "count") => {
            return Some(Habit::Name("len"));
        }
        ("List", "append" | "add") => return Some(Habit::Name("push")),
        ("List" | "Range", "reverse" | "rev") => return Some(Habit::Name("reversed")),
        ("Range", "step") => return Some(Habit::Name("step_by")),
        ("List", "drop") => return Some(Habit::Name("skip")),
        ("List" | "str" | "bytes", "slice_from") => "write `x.slice(start..)`",
        ("List" | "str" | "bytes", "slice_to") => "write `x.slice(..end)`",
        ("List", "reduce") => return Some(Habit::Name("fold")),
        ("List" | "Range" | "bytes", "every") => return Some(Habit::Name("all")),
        ("List" | "Range" | "bytes", "some") => return Some(Habit::Name("any")),
        ("List", "head") => return Some(Habit::Name("first")),
        ("bytes", "filter" | "fold") => "write a loop: `for byte in data { ... }`",
        ("bytes", "splice" | "set" | "write" | "copy_from" | "copy_from_slice" | "blit") => {
            return Some(Habit::Name("overwrite"));
        }
        ("str" | "bytes", "index_of" | "index") => return Some(Habit::Name("find")),
        ("List" | "str" | "bytes", "has" | "includes") => return Some(Habit::Name("contains")),
        ("Map" | "Set", "contains" | "contains_key" | "includes" | "has_key") => {
            return Some(Habit::Name("has"));
        }
        ("Map", "items") => return Some(Habit::Name("entries")),
        ("Map" | "Set", "delete" | "pop" | "discard") => return Some(Habit::Name("remove")),
        ("Set", "to_list" | "items") => return Some(Habit::Name("values")),
        ("Set", "add") => return Some(Habit::Name("insert")),
        ("str" | "bytes", "to_upper" | "to_uppercase" | "to_upper_case") => {
            return Some(Habit::Name("upper"));
        }
        ("str" | "bytes", "to_lower" | "to_lowercase" | "to_lower_case") => {
            return Some(Habit::Name("lower"));
        }
        ("str" | "bytes", "strip") => return Some(Habit::Name("trim")),
        ("str", "trim_prefix" | "remove_prefix" | "removeprefix" | "trim_start_matches") => {
            "`text.strip_prefix(part).unwrap_or(text)` removes the part once"
        }
        ("str", "trim_suffix" | "remove_suffix" | "removesuffix" | "trim_end_matches") => {
            "`text.strip_suffix(part).unwrap_or(text)` removes the part once"
        }
        ("str" | "bytes", "lstrip" | "trim_left") => return Some(Habit::Name("trim_start")),
        ("str" | "bytes", "rstrip" | "trim_right") => return Some(Habit::Name("trim_end")),
        ("str", "bytes" | "as_bytes" | "encode") => return Some(Habit::Name("to_bytes")),
        ("str", "splitlines") => return Some(Habit::Name("lines")),
        ("str", "rjust") => return Some(Habit::Name("pad_start")),
        ("str", "ljust") => return Some(Habit::Name("pad_end")),
        ("Option", "ok_or" | "ok_or_else") => return Some(Habit::Name("or_error")),
        (_, "to_string" | "to_str") => return Some(Habit::Name("show")),
        _ => return None,
    };
    Some(Habit::Help(help))
}

/// The call that replaces a familiar name in a standard module.
pub fn module_name(module: &str, word: &str) -> Option<&'static str> {
    Some(match (module, word) {
        ("std::random", "int") => "write `random::number(start..end)`",
        ("std::time", "Instant") => {
            "measure seconds with `let start = time::monotonic();` and `time::monotonic() - start`"
        }
        _ => return None,
    })
}

/// Help for a function that the type of the same name has in another language.
pub fn function(ty: &str, word: &str) -> Option<&'static str> {
    Some(match (ty, word) {
        ("float", "from") => "convert an `int` or `num` with `x.to_float()`",
        ("float", "infinity" | "INFINITY" | "inf" | "INF") => "write `1f / 0f`",
        ("float", "MAX" | "max_value") => "write `1f / 0f`, which is larger than all numbers",
        ("float", "MIN" | "min_value") => "write `-1f / 0f`, which is smaller than all numbers",
        ("int", "MAX" | "MIN" | "max_value" | "min_value") => {
            "an `int` has no limit; start with `None` in an `Option<int>`, or write a number that is large enough"
        }
        ("float", "nan" | "NAN" | "NaN") => "write `0f / 0f`",
        ("float", "PI") => "write `float::pi()`",
        ("float", "e" | "E") => "write `1f.exp()`",
        ("int", "from") => {
            "a `num` or `float` has `floor()`, `ceil()` and `round()`; a text needs `int::parse(text)`"
        }
        ("num", "from") => {
            "an `int` is also a `num`; a `float` has `to_num()`, and a text needs `num::parse(text)`"
        }
        ("str", "from") => "write the value in a text: `\"{value}\"`",
        ("str", "from_utf8" | "from_bytes" | "decode") => {
            "write `data.to_str()`, which gives an `Option`, or `data.to_str_lossy()`"
        }
        ("bytes", "from") => {
            "a text has `to_bytes()`; for a list of ints, use `pack` of `std::binary`"
        }
        ("bytes", "from_list" | "from_ints" | "from_bytes") => LIST_TO_BYTES,
        ("List", "filled" | "repeat" | "fill") => "write `[value].repeat(count)`",
        ("Set", "from") => "write `Set::from(list)`, or `Set::from([])` for an empty set",
        ("Map", "from") => "write `[\"key\": value]`, or `[:]` for an empty map",
        ("List", "with_capacity") => "the empty list is `[]`, and it grows with `push`",
        ("List", "from") => {
            "a range has `to_list()`, a `Set` has `values()` and a `Map` has `entries()`"
        }
        _ => return None,
    })
}

/// `toUpperCase` as `to_upper_case`.
fn snake_case(word: &str) -> String {
    let mut out = String::new();
    for character in word.chars() {
        if character.is_uppercase() && !out.is_empty() {
            out.push('_');
        }
        out.extend(character.to_lowercase());
    }
    out
}

/// The type to write instead.
pub fn type_name(word: &str) -> Option<&'static str> {
    Some(match word {
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "int32" | "int64" => "int",
        "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "integer" | "long" => "int",
        "f32" | "f64" | "double" | "float32" | "float64" => "float",
        "String" | "char" | "string" => "str",
        "boolean" | "Boolean" | "Bool" => "bool",
        "Vec" | "Array" | "list" => "List",
        "HashMap" | "BTreeMap" | "Record" | "dict" | "Dict" => "Map",
        "HashSet" | "BTreeSet" | "set" => "Set",
        "Optional" => "Option",
        "Debug" | "Display" | "ToString" | "Stringable" | "Printable" => "Show",
        "PartialOrd" | "Comparable" | "Ordered" => "Ord",
        "Hashable" => "Hash",
        "Iterator" | "IntoIterator" | "Iterable" => "Iterate",
        _ => return None,
    })
}

/// The help for a type that has no single replacement.
pub fn type_replacement(word: &str) -> Option<&'static str> {
    Some(match word {
        "number" | "Number" | "Decimal" => "write `int`, `num` for exact fractions, or `float`",
        "any" | "Any" | "object" | "Object" | "unknown" => {
            "no type takes every value; use a type parameter `<T>`, a trait or an `enum`"
        }
        "void" | "None" | "null" | "undefined" => "write `()`, or leave the result type out",
        "Result" => "write `int ! IoError` for a result that can fail",
        "Error" | "Exception" | "Throwable" => {
            "name each error type that can occur, with `|` between them: `int ! IoError | CliError`"
        }
        "Callable" | "Function" | "Func" | "Fn" | "FnMut" | "FnOnce" => {
            "write a function type: `fn(int) -> str`"
        }
        "Eq" | "PartialEq" | "Equal" | "Equatable" | "Equals" => {
            "leave it out: `==` and `!=` work for every type"
        }
        "Clone" | "Copy" | "Cloneable" => {
            "leave it out: `let mut copy = value;` is a copy for every type"
        }
        "Default" => "give the fields their values in the type: `struct Size { width: int = 80 }`",
        "Box" | "Rc" | "Arc" => "write the type itself; values are shared automatically",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use crate::analysis::analyze_without_libraries;
    use crate::diagnostic::{Diagnostic, Fix};
    use crate::program::{Program, Source};
    use crate::standard;

    fn errors(text: &str) -> Vec<Diagnostic> {
        let mut sources = vec![Source {
            name: "app".to_string(),
            file: "app.osl".to_string(),
            text: text.to_string(),
        }];
        standard::add_needed(&mut sources);
        let errors = analyze_without_libraries(&Program::parse(sources)).err().unwrap_or_default();
        errors.into_iter().map(|(_, error)| error).collect()
    }

    fn apply(text: &str, mut fixes: Vec<Fix>) -> String {
        fixes.sort_by_key(|fix| std::cmp::Reverse(fix.span.start));
        fixes.iter().fold(text.to_string(), |mut text, fix| {
            text.replace_range(fix.span.start as usize..fix.span.end as usize, &fix.replacement);
            text
        })
    }

    #[test]
    fn the_first_error_says_what_to_write() {
        for (body, wanted) in [
            ("let x = true and false;", "`&&`"),
            ("if true {} elif false {}", "`else if`"),
            ("if Some(1) is Some(_) {}", "`if let Some(x) = value`"),
            ("let f = lambda x: x;", "`x => x + 1`"),
            ("assert(r is Err(_));", "`match value { Some(_) => true, None => false }`"),
            ("raise \"bad\";", "`return Err(error)`"),
            ("let d = {\"a\": 1};", "`[\"key\": value]`"),
            ("let x = True;", "`true`"),
            ("let x = P { ...a, ...b };", "`Type { ...old, field: other.field }`"),
            ("for i in range(3) {}", "`0..n`"),
            ("for i in 0..3 { i += 1; }", "`let mut i = i;`"),
            ("const x = 1;", "`let name = value;`"),
            ("if 1 === 1 {}", "`==`"),
            ("let x = f\"a\";", "remove `f`"),
            ("let x = br\"a\";", "`r\"...\".to_bytes()`"),
            ("let x = br#\"a\"#;", "`r\"...\".to_bytes()`"),
            ("let x = `a`;", "double quotes"),
            ("let x = json::encode(1);", "add `use std::json;`"),
            ("let x: int[] = [];", "`List<T>`"),
            ("let mut n = 1; n++;", "`n += 1`"),
            ("# note", "`//`"),
            ("assert 1 == 1;", "`assert(condition);`"),
            ("print \"a\";", "`print(value);`"),
            ("let x = None;", "`let name: Option<int> = None;`"),
            ("print(1, 2);", "`print(\"{a} {b}\")`"),
            ("let mut a = 1; let mut b = 2; (a, b) = (b, a);", "`let (x, y) = ...; a = x; b = y;`"),
            ("let x = [1].first() ?? 0;", "`value.unwrap_or(other)`"),
            ("let x = [1].first() ?: 0;", "`value.unwrap_or(other)`"),
            ("continue;", "`loop`, `while` or `for`"),
            ("print(str(1));", "`\"{value}\"`"),
            ("if 1 in [1] {}", "`has(value)`"),
            ("if true { 1 } else if { 2 }", "`if condition { ... }`"),
            ("for i, x in [1] {}", "`for (index, value) in list.enumerate() { ... }`"),
            ("match 1 { 1: 2, _: 3 }", "`pattern => result,`"),
            ("match 1 { 1 => 2, else => 3 }", "`_ => ...`"),
            ("match 1 { x > 1 => 2, _ => 3 }", "`x if x > 1 => result,`"),
            ("match 1 { 1, 2 => 2, _ => 3 }", "`1 | 2 => result,`"),
            ("let mut x = true; x ||= false;", "`x = x || y;`"),
            ("let x = \"a/b\".rsplit(\"/\");", "`fs::parent`"),
            ("let f = (x: Error) => 1;", "`int ! IoError | CliError`"),
            ("let x = \"a/b\".rpartition(\"/\");", "`text.rsplit_once(sign)`"),
            ("let x = [1][-1];", "`value[value.len() - 1]`"),
            ("let x = 2..;", "`0..items.len()`"),
            ("for n in 1.. { print(n); }", "use `loop`"),
        ] {
            let found = errors(&format!("fn main() {{ {body} }}"));
            let help = found[0].help.as_deref().unwrap_or_default();
            assert!(help.contains(wanted), "{body}: {found:?}");
            assert_eq!(found[0].fix, None, "{body}");
        }
    }

    #[test]
    fn traits_of_other_languages_say_what_to_write() {
        for (name, wanted) in [
            ("Eq", "leave it out: `==`"),
            ("Clone", "leave it out: `let mut copy = value;`"),
            ("Default", "`struct Size { width: int = 80 }`"),
        ] {
            for text in [format!("struct S: {name} {{}}"), format!("fn f<T: {name}>(a: T) {{}}")] {
                let error = &errors(&text)[0];
                let help = error.help.as_deref().unwrap_or_default();
                assert!(help.contains(wanted), "{text}: {help}");
            }
        }
        for (name, right) in [("Display", "Show"), ("Comparable", "Ord"), ("Hashable", "Hash")] {
            let text = format!("fn f<T: {name}>(a: T) {{}}");
            let fix = errors(&text)[0].fix.clone().expect("it has a fix");
            assert_eq!(apply(&text, vec![fix]), format!("fn f<T: {right}>(a: T) {{}}"));
        }
    }

    #[test]
    fn a_function_does_not_say_what_it_uses() {
        let found = errors("fn f() uses files {} fn main() { f(); }");
        let help = found[0].help.as_deref().unwrap_or_default();
        assert!(help.contains("only a `test`"), "{found:?}");
    }

    #[test]
    fn typed_empty_collection_fixes_replace_the_call_and_recheck() {
        for (prefix, collection, suffix, replacement) in [
            ("struct Walk { seen: Set<(int,int)> = ", "Set", ", }", "Set::from([])"),
            ("fn f() { let entries: Map<str, int> = ", "Map", "; }", "[:]"),
            ("fn f() -> List<int> { return ", "List", "; }", "[]"),
        ] {
            for constructor in ["new", "empty"] {
                let call = format!("{collection}::{constructor}()");
                let source = format!("{prefix}{call}{suffix}");
                let found = errors(&source);
                let [error] = found.as_slice() else { panic!("{source}: {found:?}") };
                assert_eq!(error.code, "E0404", "{source}: {error:?}");
                let fix = error.fix.clone().unwrap_or_else(|| panic!("{source}: {error:?}"));
                assert_eq!(fix.span.text(&source), call, "{source}");
                let fixed = apply(&source, vec![fix]);
                assert_eq!(fixed, format!("{prefix}{replacement}{suffix}"), "{source}");
                assert_eq!(errors(&fixed), [], "{source} became {fixed}");
            }
        }
    }

    #[test]
    fn empty_collection_diagnostics_without_a_safe_fix() {
        for source in [
            "fn f() { let items = List::new(); }",
            "fn f() { let items: Map<str, int> = List::new(); }",
            "fn f() { let items: List<int> = List::new::<int>(); }",
            "fn f() { let items: List<int> = List::new(// keep this comment\n); }",
            "fn f() { let items: List<int> = List::new(1); }",
            "fn f() { let items: List<int> = List::new; }",
        ] {
            let found = errors(source);
            let [error] = found.as_slice() else { panic!("{source}: {found:?}") };
            assert_eq!(error.code, "E0404", "{source}: {error:?}");
            assert_eq!(error.fix, None, "{source}: {error:?}");
        }
    }

    #[test]
    fn a_fix_resolves_its_error() {
        for source in [
            "fn main() { print(\"a\")\n print(\"b\") }",
            "fn main() { let y = 1; y = 2; }",
            "fn main() { let x = [1, 2][0..1]; let y = b\"ab\"[0..1]; let z = \"ab\"[0..1]; }",
            "fn main() { let c: char = 'x'; }",
            "struct A { x: int; y: string; }",
            "use std::jsonn; fn f() -> str { json::encode(1) }",
            "use json; fn f() -> str { json::encode(1) }",
            "fn f(count: int) -> int { cuont }",
            "enum E { A } fn f(e: E) { match e { A => {} } }",
            "struct Tag {} #[Tag {}] pub test \"x\" {}",
            "struct A { fn f(self) {}; fn g(self) {} }",
            "struct A: Hash, Reflect + Ord { pure fn compare(self, other: A) -> int { 0 } }",
            "fn f<T: Show + Ord, U: Show>(a: T, b: U) {}",
            "fn f() -> int { let x = 1; let y = &mut x; y }",
            "fn g(mut a: int) { a = 2; } fn f() { let mut x = 1; g(&mut x); }",
            r"fn f() -> str { '\x41' }",
            "struct E {} fn f() ! E {}",
            "struct A {} struct B { x: int } struct C { #[A, B { x: 1 }] y: int }",
        ] {
            let mut text = source.to_string();
            // One error can hide another one.
            for _ in 0..3 {
                let found = errors(&text);
                if found.is_empty() {
                    break;
                }
                let fixes: Vec<_> = found.iter().filter_map(|error| error.fix.clone()).collect();
                assert_ne!(fixes, [], "{text}: {found:?}");
                text = apply(&text, fixes);
            }
            assert_eq!(errors(&text), [], "{source} became {text}");
        }
    }
}
