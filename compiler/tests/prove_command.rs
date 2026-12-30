//! `osso prove` with the solver `z3`, which must be installed.

use std::path::{Path, PathBuf};
use std::process::Command;

fn osso(args: &[&str]) -> (String, i32) {
    let output = Command::new(env!("CARGO_BIN_EXE_osso"))
        .args(args)
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .output()
        .unwrap();
    let text = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
    (text, output.status.code().unwrap())
}

/// Checks what `prove` says about the functions of a program.
fn check(name: &str, source: &str, expected: &str) {
    let code = if expected.contains("disproved: ") { 1 } else { 3 };
    let file = format!("{name}.osl");
    write_program(&file, source);
    assert_eq!(osso(&["prove", "--all", &file]), (expected.to_string(), code));
}

fn write_program(file: &str, source: &str) {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(file);
    std::fs::write(path, source).unwrap();
}

/// Compare the proof models with the same contracts on generated inputs.
#[test]
fn the_models_of_the_runtime_agree_with_generated_inputs() {
    let laws = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/contracts/laws.osl");
    let laws = laws.to_str().unwrap();
    let (report, code) = osso(&["prove", "--all", laws]);
    assert_eq!(code, 0, "{report}");
    let proved = report.lines().filter(|line| line.starts_with("proved: ")).count();
    assert_eq!(proved, 49, "{report}");
    for law in [
        "map_entries",
        "distinct_entry_keys",
        "distinct_keys",
        "distinct_key_reads",
        "binary_integer_formats",
        "binary_read_at",
        "pop_leaves_prefix",
        "split_join",
    ] {
        assert!(report.contains(&format!("proved: laws \"{law}\" at ")), "{report}");
    }
    let trusts: Vec<_> = report
        .lines()
        .filter_map(|line| line.strip_prefix("  trusts the models of: "))
        .flat_map(|names| names.split(", "))
        .collect();
    for model in [
        "Option::and_then",
        "Option::is_some_and",
        "num::fixed",
        "str::replace",
        "str::split",
        "bytes::len",
        "bytes::is_empty",
        "bytes::get",
        "bytes::slice",
        "std::binary::read",
        "List::slice",
        "List::push",
        "List::pop",
        "List::join",
        "Map::insert",
        "Map::remove",
        "Map::from",
        "Map::entries",
        "Map::keys",
        "Map::values",
        "Map::is_empty",
        "Map::len",
        "Map::has",
        "Map::get",
    ] {
        assert!(trusts.contains(&model), "missing {model}: {report}");
    }
    let (report, code) = osso(&["test", laws]);
    assert_eq!(code, 0, "{report}");
    assert!(report.starts_with(&format!("{proved} passed, 0 failed")), "{report}");
}

#[test]
fn invalid_slices_and_non_utf8_inputs_are_replayed() {
    let file = "byte_slice_replay.osl";
    write_program(
        file,
        r#"pure fn outside(items: List<int>, end: int) -> List<int>
    requires items.len() == 2
    ensures true
{ if end == 700000 { items.slice(..=end) } else { items } }
pure fn wrong_byte(data: bytes, marker: int) -> Option<int>
    ensures marker != 700000 || data != b"\xFF\x00" || result != Some(255)
{ data.get(0) }
fn main() {}
"#,
    );
    // Neither failure can occur on the small integers from `osso test`.
    let (report, code) = osso(&["test", file]);
    assert_eq!(code, 0, "{report}");
    assert!(report.starts_with("2 passed, 0 failed"), "{report}");

    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("disproved: byte_slice_replay \"outside\" at "), "{report}");
    assert!(report.contains("the range 0..700001 is outside a length of 2"), "{report}");
    assert!(report.contains("disproved: byte_slice_replay \"wrong_byte\" at "), "{report}");
    assert!(report.contains("the contract does not hold: ensures marker != 700000"), "{report}");
    assert!(report.contains(r#"data = b"\xff\x00""#), "{report}");
}

#[test]
fn binary_read_replays_a_wrong_byte_order_claim() {
    let file = "binary_read_replay.osl";
    write_program(
        file,
        r#"use std::binary;
use std::binary::{Format, Order};

pure fn wrong_order(data: bytes, marker: int) -> Option<int>
    ensures marker != 700000 || data != b"\x80\x01" || result == Some(384)
{ binary::read(data, 0, Format::I16, Order::Big) }

fn main() {}
"#,
    );
    // The generated integers do not reach the marker that exposes the wrong byte order.
    let (report, code) = osso(&["test", file]);
    assert_eq!(code, 0, "{report}");
    assert!(report.starts_with("1 passed, 0 failed"), "{report}");

    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("disproved: binary_read_replay \"wrong_order\" at "), "{report}");
    assert!(report.contains("the contract does not hold: ensures marker != 700000"), "{report}");
    assert!(report.contains("marker = 700000"), "{report}");
    assert!(report.contains(r#"data = b"\x80\x01""#), "{report}");
}

#[test]
fn fixed_replays_a_wrong_sign_and_invalid_digits() {
    let file = "fixed_replay.osl";
    write_program(
        file,
        r#"pure fn wrong_sign(value: num)
    requires value == -0.004
{
    assert(value.fixed(2).starts_with("-"));
}

pure fn invalid_digits(value: num) -> str
    ensures true
{
    value.fixed(-1)
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("disproved: fixed_replay \"wrong_sign\" at "), "{report}");
    assert!(
        report.contains(r#"the assertion is false: assert(value.fixed(2).starts_with("-"))"#),
        "{report}"
    );
    assert!(report.contains("value = -0.004"), "{report}");
    assert!(report.contains("disproved: fixed_replay \"invalid_digits\" at "), "{report}");
    assert!(report.contains("-1 is not a valid number of digits"), "{report}");
}

#[test]
fn splitting_with_an_empty_separator_panics_before_returning() {
    let file = "split_text.osl";
    write_program(
        file,
        r#"pure fn bad(text: str, sep: str, n: int) -> List<str>
    requires n == 700000
    ensures true
{ text.split(sep) }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("`split` needs a separator that is not empty"), "{report}");
    assert!(report.contains("n = 700000"), "{report}");
}

#[test]
fn split_lines_replays_dropped_final_text() {
    let file = "split_lines_replay.osl";
    write_program(
        file,
        r#"pure fn drops_last_text(text: str) -> List<str>
    requires text == "first\nlast"
    ensures result.join("") == text
{
    let mut parts = text.split("\n");
    let _ = parts.pop();
    parts.map(line => line + "\n")
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("disproved: split_lines_replay \"drops_last_text\" at "), "{report}");
    assert!(
        report.contains(r#"the contract does not hold: ensures result.join("") == text"#),
        "{report}"
    );
    assert!(report.contains(r#"text = "first\nlast""#), "{report}");
}

#[test]
fn a_replacement_can_reintroduce_a_character() {
    let file = "replace_text.osl";
    write_program(
        file,
        r#"pure fn reintroduced(text: str) -> str
    requires text == "é"
    ensures !result.contains("é")
{ text.replace("é", "a").replace("a", "é!") }
pure fn unchanged(text: str) -> str
    requires !text.contains("ab")
    ensures result == text
{ text.replace("ab", "cd") }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("disproved: replace_text \"reintroduced\""), "{report}");
    assert!(report.contains("proved: replace_text \"unchanged\""), "{report}");
}

#[test]
fn key_uniqueness_applies_only_to_map_key_views() {
    let file = "map_key_uniqueness.osl";
    write_program(
        file,
        "pure fn distinct(m: Map<int, int>) -> int
    requires m.len() == 2
    ensures m.entries()[0] != m.entries()[1]
{ m.len() }

pure fn repeated_values(m: Map<int, int>) -> bool
    requires m.entries() == [(700000, 8), (700001, 8)]
    ensures result
{ m.values()[0] != m.values()[1] }

pure fn repeated_pairs(pairs: List<(int, int)>) -> bool
    requires pairs == [(700000, 8), (700000, 8)]
    ensures result
{ pairs[0] != pairs[1] }
",
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    for verdict in [
        r#"proved: map_key_uniqueness "distinct" at "#,
        r#"disproved: map_key_uniqueness "repeated_values" at "#,
        r#"disproved: map_key_uniqueness "repeated_pairs" at "#,
    ] {
        assert!(report.lines().any(|line| line.starts_with(verdict)), "{report}");
    }
}

#[test]
fn a_proof_names_what_it_uses() {
    check(
        "proved",
        "pure fn sum_to(n: int) -> int
    requires n >= 0
    ensures result * 2 == n * (n + 1)
{ if n == 0 { 0 } else { sum_to(n - 1) + n } }
pure fn half_sum(n: int) -> int
    requires n > 0
    ensures result <= sum_to(n)
{ sum_to(n).div(2) }
pure fn swap(items: List<int>, i: int, j: int) -> List<int>
    requires i >= 0 && i < items.len() && j >= 0 && j < items.len()
    ensures result.len() == items.len() && result[i] == items[j] && result[j] == items[i]
{
    let mut all = items;
    all[i] = items[j];
    all[j] = items[i];
    all
}
pure fn weak(n: int) -> int
    ensures result >= 0
{ if n < 0 { 0 } else { n } }
pure fn uses_weak(n: int) -> int
    ensures result == n || n < 0
{ weak(n) }
fn main() {}
",
        r#"proved: proved "sum_to" at proved.osl:2
  with the contracts of: sum_to
  assumes: every call ends, and the stack is large enough
proved: proved "half_sum" at proved.osl:6
  with the contracts of: sum_to
  assumes: every call ends, and the stack is large enough
  trusts the models of: int::div
proved: proved "swap" at proved.osl:10
  trusts the models of: List::len
proved: proved "weak" at proved.osl:19
unknown: proved "uses_weak" at proved.osl:22
  the solver found the input `n = 0`, but replay did not confirm a failure; a contract that it uses says too little, or `prove` knows a runtime function that it uses only in part
"#,
    );
}

#[test]
fn a_counterexample_is_run() {
    check(
        "disproved",
        "pure fn far(n: int) -> int
    ensures result != 700000
{ n + 1 }
pure fn half(n: int) -> int
    requires n % 2 == 0
{ n.div(2) }
pure fn caller(n: int) -> int
    requires n > 1000000
{ half(n) }
pure fn after(n: int) -> int
    requires n > 1000000
    ensures result > 0
{ caller(n) }
pure fn first(items: List<str>) -> str
    ensures true
{ items[0] }
pure fn echo(text: str) -> str
    ensures result.byte_len() == text.char_count() + 1 || text != \"é\"
{ text + \"x\" }
fn main() {}
",
        r#"disproved: disproved "far" at disproved.osl:2
  the contract does not hold: ensures result != 700000
    at disproved.osl:2:13 in far
         n = 699999
proved: disproved "half" at disproved.osl:5
  trusts the models of: int::div
disproved: disproved "caller" at disproved.osl:8
  the contract does not hold: requires n % 2 == 0
    with the input:
      n = 1000001
    at disproved.osl:5:14 in half
         n = 1000001
    at disproved.osl:9:3 in caller
disproved: disproved "after" at disproved.osl:11
  the contract does not hold: requires n % 2 == 0
    with the input:
      n = 1000001
    at disproved.osl:5:14 in half
         n = 1000001
    at disproved.osl:9:3 in caller
    at disproved.osl:13:3 in after
disproved: disproved "first" at disproved.osl:15
  the index 0 is outside a list of length 0
    at disproved.osl:16:3 in first
         items = []
disproved: disproved "echo" at disproved.osl:18
  the contract does not hold: ensures result.byte_len() == text.char_count() + 1 || text != "é"
    at disproved.osl:18:13 in echo
         text = "é"
"#,
    );
}

#[test]
fn a_closure_can_make_a_contract_wrong() {
    let source = "pure fn index(items: List<int>) -> List<int>
    ensures true
{ items.map(n => items[n]) }
pure fn same(items: List<int>) -> bool
    ensures result
{ items.all(a => items.all(b => a == b)) }
pure fn kept(items: List<int>) -> List<int>
    ensures result == items
{ items.filter(n => n > 0) }
pure fn small(n: int) -> int
    ensures result <= n
{ n - 1 }
pure fn contract(items: List<int>) -> List<int>
    ensures result == items
{ items.map(n => small(n)) }
pure fn smaller(items: List<int>) -> List<int>
    ensures result.len() == items.len()
{ items.map(n => small(n)) }
fn main() {}
";
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("closures.osl");
    std::fs::write(file, source).unwrap();
    let (report, code) = osso(&["prove", "--all", "closures.osl"]);
    let verdicts: Vec<_> = report.lines().filter(|line| !line.starts_with(' ')).collect();
    let expected = [
        "disproved: closures \"index\" at closures.osl:2",
        "disproved: closures \"same\" at closures.osl:5",
        "disproved: closures \"kept\" at closures.osl:8",
        "proved: closures \"small\" at closures.osl:11",
        // The solver does not know a closure that uses a contract; a generated input shows the error.
        "disproved: closures \"contract\" at closures.osl:14",
        "unknown: closures \"smaller\" at closures.osl:17",
    ];
    assert_eq!(verdicts, expected, "{report}");
    assert_eq!(code, 1);
}

#[test]
fn option_closures_only_run_for_present_values() {
    let source = "pure fn positive(x: Option<int>) -> bool
    ensures result == x.map(n => n > 0).unwrap_or(false)
{ x.is_some_and(n => n > 0) }
pure fn next(x: Option<int>) -> Option<int>
    ensures result == x.map(n => n + 1)
{ x.and_then(n => Some(n + 1)) }
pure fn absent(x: Option<int>) -> bool
    requires x.is_none()
    ensures !result
{ x.is_some_and(n => n.div(0) > 0) }
pure fn drops(x: Option<int>) -> Option<int>
    ensures result == x
{ x.and_then(n => if n == 123456 { None } else { Some(n) }) }
fn main() {}
";
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("option_closures.osl");
    std::fs::write(file, source).unwrap();
    let (report, code) = osso(&["prove", "--all", "option_closures.osl"]);
    let verdicts: Vec<_> = report
        .lines()
        .filter_map(|line| line.split_once(": option_closures ").map(|(v, _)| v))
        .collect();
    assert_eq!(verdicts, ["proved", "proved", "proved", "disproved"], "{report}");
    assert!(report.contains("x = Some(123456)"), "{report}");
    assert_eq!(code, 1);
}

#[test]
fn named_callbacks_use_their_own_parameters() {
    let source = "pure fn positive(n: int) -> bool { n > 0 }
pure fn keep(n: int) -> Option<int> { if n > 0 { Some(n) } else { None } }
pure fn choose(x: Option<int>) -> Option<int>
    ensures result.is_some() == x.is_some_and(positive)
{ x.and_then(keep) }
pure fn any(xs: List<int>) -> bool
    ensures result == xs.any(n => n > 0)
{ xs.any(positive) }
pure fn wrong(x: Option<int>) -> Option<int>
    ensures result == x
{ x.and_then(keep) }
pure fn checked(n: int) -> bool
    ensures result == (n > 0)
{ positive(n) }
pure fn partial(x: Option<int>) -> bool
    ensures result == x.is_some_and(positive)
{ x.is_some_and(checked) }
fn main() {}
";
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("named.osl");
    std::fs::write(file, source).unwrap();
    let (report, code) = osso(&["prove", "--all", "named.osl"]);
    let verdicts: Vec<_> = report.lines().filter(|line| !line.starts_with(' ')).collect();
    let expected = [
        "proved: named \"choose\" at named.osl:4",
        "proved: named \"any\" at named.osl:7",
        "disproved: named \"wrong\" at named.osl:10",
        "proved: named \"checked\" at named.osl:13",
        "unknown: named \"partial\" at named.osl:16",
    ];
    assert_eq!(verdicts, expected, "{report}");
    assert!(report.contains("needed to evaluate the callback"), "{report}");
    assert_eq!(code, 1);
}

#[test]
fn a_list_comparison_checks_length_and_each_item() {
    let source = "pure fn identity(n: int) -> int { n }
pure fn same(xs: List<int>) -> List<int>
    ensures result == xs
{ xs.map(identity) }
pure fn add(xs: List<int>, k: int) -> List<int>
    ensures result == xs.map(n => k + n)
{ xs.map(n => n + k) }
pure fn different(xs: List<int>) -> List<int>
    requires !xs.is_empty()
    ensures result != xs && result != []
{ xs.map(n => n + 1) }
pure fn wrong(xs: List<int>) -> List<int>
    ensures result == xs
{ xs.map(n => n + 1) }
pure fn equal_inputs(xs: List<int>, ys: List<int>) -> bool
    requires xs == ys
    ensures result
{ xs.contains(3) == ys.contains(3) && Some(xs) == Some(ys) }
fn main() {}
";
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("list_eq.osl");
    std::fs::write(file, source).unwrap();
    let (report, code) = osso(&["prove", "--all", "list_eq.osl"]);
    let verdicts: Vec<_> = report.lines().filter(|line| !line.starts_with(' ')).collect();
    let expected = [
        "proved: list_eq \"same\" at list_eq.osl:3",
        "proved: list_eq \"add\" at list_eq.osl:6",
        "proved: list_eq \"different\" at list_eq.osl:9",
        "disproved: list_eq \"wrong\" at list_eq.osl:13",
        "proved: list_eq \"equal_inputs\" at list_eq.osl:16",
    ];
    assert_eq!(verdicts, expected, "{report}");
    assert_eq!(code, 1);
}

#[test]
fn a_repeated_key_replaces_the_value_but_still_evaluates_it() {
    let file = "map_literal.osl";
    write_program(
        file,
        "pure fn literal(n: int) -> Map<int, int>
    requires n == 700000
    ensures result.len() == 1
{ [n: 1.div(n - 700000), n: 2] }
",
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("n = 700000"), "{report}");
}

#[test]
fn variable_map_inputs_may_have_repeated_keys() {
    let file = "map_pairs.osl";
    write_program(
        file,
        "pure fn repeated(pairs: List<(int, int)>) -> int
    requires pairs == [(700000, 1), (700000, 2)]
    ensures result == 2
{ Map::from(pairs).len() }
pure fn distinct(pairs: List<(int, int)>) -> int
    requires pairs == [(700000, 1), (700001, 2)]
    ensures result == 2
{ Map::from(pairs).len() }
",
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("disproved: map_pairs \"repeated\""), "{report}");
    assert!(report.contains("pairs = [(700000, 1), (700000, 2)]"), "{report}");
    assert!(report.contains("unknown: map_pairs \"distinct\""), "{report}");
    assert!(report.contains("replay did not confirm a failure"), "{report}");
}

#[test]
fn map_views_keep_insertion_order_and_repeated_values() {
    let file = "map_views.osl";
    write_program(
        file,
        "pure fn wrong_order(n: int) -> int
    requires n == 700000
    ensures result == 1
{ [n: 8, 1: 8].keys()[0] }
pure fn wrong_count(n: int) -> int
    requires n == 700000
    ensures result == 1
{ [n: 8, 1: 8].values().len() }
",
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(report.matches("disproved: map_views").count(), 2, "{report}");
    assert_eq!(report.matches("n = 700000").count(), 2, "{report}");
}

#[test]
fn removing_an_entry_preserves_the_order_of_the_others() {
    let file = "map_remove.osl";
    write_program(
        file,
        "pure fn order(n: int) -> List<(int, int)>
    requires n == 700000
    ensures result == [(5, 8), (1, 5)]
{ let mut m = [5: 8, n: 9, 1: 5]; let _ = m.remove(n); m.entries() }
pure fn wrong(m: Map<int, int>) -> Option<int>
    requires m.get(7) == Some(700000)
    ensures result.is_none()
{ let mut out = m; out.remove(7) }
",
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.starts_with("proved: map_remove \"order\""), "{report}");
    assert!(report.contains("disproved: map_remove \"wrong\""), "{report}");
    assert!(report.contains("7: 700000"), "{report}");
}

#[test]
fn only_direct_assignment_can_add_a_map_key() {
    let file = "map_write.osl";
    write_program(
        file,
        "pure fn increment(m: Map<int, int>) -> int
    requires !m.has(700000)
    ensures true
{ let mut out = m; out[700000] += 1; 0 }
pure fn nested(m: Map<int, List<int>>) -> int
    requires !m.has(700000)
    ensures true
{ let mut out = m; out[700000].push(1); 0 }
",
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(report.matches("the map has no key 700000").count(), 2, "{report}");
}

#[test]
fn an_absent_map_key_panics_on_replay() {
    let file = "map_access.osl";
    write_program(
        file,
        "pure fn absent(m: Map<int, int>, key: int) -> int
    requires key == 700000 && !m.has(key)
    ensures true
{ m[key] }
",
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("the map has no key 700000"), "{report}");
}

#[test]
fn a_false_map_size_claim_is_disproved_by_replay() {
    let file = "map_replay.osl";
    // Generated keys cannot reach 700000. The solver must supply the singleton map.
    let source = "\
pure fn wrong_size(names: Map<int, str>) -> int
    ensures result != 1 || names.entries()[0].0 != 700000
{ names.len() }
fn main() {}
";
    write_program(file, source);
    let (report, code) = osso(&["test", file]);
    assert_eq!(code, 0, "{report}");
    assert!(report.starts_with("1 passed, 0 failed"), "{report}");

    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("disproved: map_replay \"wrong_size\" at "), "{report}");
    assert!(report.contains("the contract does not hold: ensures result != 1"), "{report}");
    assert!(report.contains("names = [700000:"), "{report}");
}

#[test]
fn map_comparisons_are_unknown() {
    let file = "map_unknown.osl";
    let source = r#"
pure fn same_maps(left: Map<int, str>, right: Map<int, str>) -> bool
    ensures result == (right == left)
{ left == right }
pure fn same_map_lists(left: List<Map<int, str>>, right: List<Map<int, str>>) -> bool
    ensures result == (right == left)
{ left == right }
pure fn same_optional_maps(left: Option<Map<int, str>>, right: Option<Map<int, str>>) -> bool
    ensures result == (right == left)
{ left == right }
pure fn membership(items: List<Map<int, str>>, item: Map<int, str>) -> bool
    ensures !result || !items.is_empty()
{ items.contains(item) }
fn main() {}
"#;
    write_program(file, source);
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    let order = "equality ignores entry order";
    let expected = [
        ("same_maps", order),
        ("same_map_lists", order),
        ("same_optional_maps", order),
        ("membership", order),
    ];
    for (name, reason) in expected {
        let title = format!("unknown: map_unknown \"{name}\" at ");
        let mut lines = report.lines().skip_while(|line| !line.starts_with(&title));
        assert!(lines.next().is_some(), "missing {title}: {report}");
        assert!(lines.next().is_some_and(|line| line.contains(reason)), "{name}: {report}");
    }
}

#[test]
fn a_search_returns_the_first_match() {
    let source = "pure fn first(xs: List<int>) -> Option<int>
    ensures result == xs.first()
{ xs.find(n => true) }
pure fn locate(xs: List<int>) -> Option<int>
    ensures result == if xs.is_empty() { None } else { Some(0) }
{ xs.position(n => true) }
pure fn wrong(n: int) -> Option<int>
    ensures result == Some(2)
{ [0, n, n].position(x => x == n) }
pure fn later() -> List<int>
    ensures result.contains(1) && !result.contains(4)
{ [2, 1, 2, 3, 3].filter(i => i < 3) }
fn main() {}
";
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("search.osl");
    std::fs::write(file, source).unwrap();
    let (report, code) = osso(&["prove", "--all", "search.osl"]);
    let verdicts: Vec<_> = report.lines().filter(|line| !line.starts_with(' ')).collect();
    let expected = [
        "proved: search \"first\" at search.osl:2",
        "proved: search \"locate\" at search.osl:5",
        "disproved: search \"wrong\" at search.osl:8",
        "proved: search \"later\" at search.osl:11",
    ];
    assert_eq!(verdicts, expected, "{report}");
    assert_eq!(code, 1);
}

#[test]
fn a_search_only_checks_reachable_items() {
    let source = "pure fn skip(n: int) -> Option<int>
    ensures result == Some(0)
{ [1, 0].position(i => i == 1 || n.div(i) > 0) }
pure fn every(n: int) -> bool
    ensures !result
{ [1, 0].all(i => i != 1 && n.div(i) > 0) }
pure fn nested(n: int) -> bool
    ensures result
{ [1, 0].any(i => [1, 0].any(j => i * j == 1 || n.div(i * j) > 0)) }
pure fn hit(n: int) -> Option<int>
    ensures true
{ [0, 1].find(i => i == 1 || n.div(i) > 0) }
pure fn eager(n: int) -> List<int>
    ensures true
{ [1, 0].filter(i => i == 1 || n.div(i) > 0) }
pure fn always(n: int) -> Option<int>
    requires n * 3 == 370368
    ensures true
{ [n].find(i => panic(\"bad\")) }
pure fn stop(n: int) -> bool { panic(\"bad\") }
pure fn empty(xs: List<int>) -> bool
    requires xs.len() == 0
    ensures result
{ xs.all(i => panic(\"bad\")) && !xs.any(stop) && xs.filter(stop) == xs }
pure fn absent(x: Option<int>) -> bool
    requires x == None
    ensures !result
{ x.is_some_and(stop) }
fn main() {}
";
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("visits.osl");
    std::fs::write(file, source).unwrap();
    let (report, code) = osso(&["prove", "--all", "visits.osl"]);
    let verdicts: Vec<_> = report.lines().filter(|line| !line.starts_with(' ')).collect();
    let expected = [
        "proved: visits \"skip\" at visits.osl:2",
        "proved: visits \"every\" at visits.osl:5",
        "proved: visits \"nested\" at visits.osl:8",
        "disproved: visits \"hit\" at visits.osl:11",
        "disproved: visits \"eager\" at visits.osl:14",
        "disproved: visits \"always\" at visits.osl:17",
        "proved: visits \"empty\" at visits.osl:22",
        "proved: visits \"absent\" at visits.osl:26",
    ];
    assert_eq!(verdicts, expected, "{report}");
    assert_eq!(code, 1);
}

#[test]
fn a_contract_cannot_prove_itself() {
    let source = "\
pure fn own(n: int) -> int
    ensures result == 1 + own(n)
{ 0 }
pure fn first(n: int) -> int
    ensures second(n) != second(n)
{ 0 }
pure fn second(n: int) -> int
    ensures first(n) != first(n)
{ 0 }
fn main() {}
";
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("circle.osl");
    std::fs::write(&file, source).unwrap();
    let (report, code) = osso(&["prove", "--all", "circle.osl"]);
    assert_eq!((report.matches("disproved: ").count(), code), (3, 1), "{report}");
    assert!(!report.contains("\nproved: "), "{report}");
}

/// Z3 4.16 calls the counterexample impossible when a list of texts is a `(Seq String)`.
#[test]
fn a_list_of_texts_does_not_make_a_contract_true() {
    check(
        "texts",
        r#"pure fn twice(p: bool) -> List<str>
    ensures p
{ ["a"].filter(v => p).filter(v => p) }
fn main() {}
"#,
        r#"disproved: texts "twice" at texts.osl:2
  the contract does not hold: ensures p
    at texts.osl:2:13 in twice
         p = false
"#,
    );
}

#[test]
fn what_prove_does_not_know_is_unknown() {
    check(
        "unknown",
        "pure fn never(n: int) -> int
    requires n > 1 && n < 1
{ n }
pure fn looped(n: int) -> int
    ensures result >= 0
{ let mut s = 0; for i in 0..n { s += i; } s }
pure fn count(n: int) -> int { if n <= 0 { 0 } else { count(n - 1) } }
pure fn counted(n: int) -> int
    ensures result == 0
{ count(n) }
pure fn all(items: List<int>) -> bool
    ensures result
{ let same = (n: int) => n == n; items.all(same) }
trait One {
    pure fn one(self) -> int
        ensures result == 1
    { 2 }
}
pure fn call(get: fn(int) -> int) -> int
    ensures result == 1
{ get(0) }
fn show(n: int)
    requires n > 0
{ print(n); }
pure fn change(value: Option<int>) -> int
    ensures result == 0
{ let mut own = value; if let Some(n) = mut own { n += 1; } 0 }
fn main() {}
",
        r#"unknown: unknown "never" at unknown.osl:2
  no input meets `requires`
unknown: unknown "looped" at unknown.osl:5
  it has a loop; `prove` knows only recursion with a contract
unknown: unknown "counted" at unknown.osl:9
  `count` is recursive; give it an `ensures`
unknown: unknown "all" at unknown.osl:12
  it uses a function as a value
unknown: unknown "change" at unknown.osl:26
  it changes a part of a value with `match mut` or `= mut`
unknown: unknown "One::one" at unknown.osl:16
  it is a method of a trait, for every type that implements it
unknown: unknown "call" at unknown.osl:20
  it has a parameter that is not plain data, such as a function, a trait value or a union of errors
unknown: unknown "show" at unknown.osl:23
  it is not a `pure fn`
"#,
    );
    let (message, code) = osso(&["prove", "count", "unknown.osl"]);
    assert!(message.starts_with("error: there is no function `count` with"), "{message}");
    assert_eq!(code, 2);
}

#[test]
fn the_command_names_what_is_missing() {
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("no_contract.osl");
    std::fs::write(&file, "fn main() {}\n").unwrap();
    let (text, code) = osso(&["prove", "no_contract.osl"]);
    assert!(code == 2 && text.contains("`osso prove --all no_contract.osl`"), "{text}");
    let nothing = "no function has `requires` or `ensures`, so there is nothing to prove\n";
    assert_eq!(osso(&["prove", "--all", "no_contract.osl"]), (nothing.to_string(), 0));
}

#[test]
fn interpolated_str_expressions_are_proved_and_replayed() {
    let file = "interpolation.osl";
    write_program(
        file,
        r#"pure fn wrap(text: str, tail: str) -> str
    ensures result == "(" + text + ")\n" + tail
    ensures result.byte_len() == text.byte_len() + tail.byte_len() + 3
{ "({text})\n{tail}" }
pure fn echo(text: str) -> str
    ensures result == text
{ "{text}" }
pure fn first(items: List<str>) -> str
    ensures true
{ "({items[0]})" }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    for verdict in [
        "proved: interpolation \"wrap\" at ",
        "proved: interpolation \"echo\" at ",
        "disproved: interpolation \"first\" at ",
    ] {
        assert!(report.lines().any(|line| line.starts_with(verdict)), "{report}");
    }
    assert!(report.contains("the index 0 is outside a list of length 0"), "{report}");
}
