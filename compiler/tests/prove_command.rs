//! `osso prove` with the solver `z3`, which must be installed.

use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "prove/callbacks.rs"]
mod callbacks;
#[path = "prove/generics.rs"]
mod generics;
#[path = "prove/maps.rs"]
mod maps;
#[path = "prove/text.rs"]
mod text;

#[test]
fn list_elements_keep_the_prefix_on_each_call_exit() {
    let file = "list_prefix.osl";
    write_program(
        file,
        r#"pure fn step(mut n: int, stop: bool) -> int {
    n += 1;
    if stop { return 7; }
    n += 1;
    8
}
pure fn items(seed: int, stop: bool) -> List<int>
    ensures result == if stop { [seed, 7, seed + 1] } else { [seed, 8, seed + 2] }
{
    let mut n = seed;
    [n, step(mut n, stop), n]
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(verdicts_without_locations(&report), [r#"proved: list_prefix "items""#]);
}

fn osso(args: &[&str]) -> (String, i32) {
    run_osso(&mut Command::new(env!("CARGO_BIN_EXE_osso")), args)
}

fn osso_with_timeout(args: &[&str]) -> (String, i32) {
    run_osso(
        Command::new("timeout").args(["--kill-after=1s", "15s", env!("CARGO_BIN_EXE_osso")]),
        args,
    )
}

fn run_osso(command: &mut Command, args: &[&str]) -> (String, i32) {
    let output = command.args(args).current_dir(env!("CARGO_TARGET_TMPDIR")).output().unwrap();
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

fn verdicts_without_locations(report: &str) -> Vec<&str> {
    report
        .lines()
        .filter(|line| !line.starts_with(' '))
        .map(|line| line.split_once(" at ").unwrap().0)
        .collect()
}

/// Compare the proof models with the same contracts on generated inputs.
#[test]
fn the_models_of_the_runtime_agree_with_generated_inputs() {
    let laws = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/contracts/laws.osl");
    let laws = laws.to_str().unwrap();
    let (report, code) = osso(&["prove", "--all", laws]);
    assert_eq!(code, 0, "{report}");
    let proved = report.lines().filter(|line| line.starts_with("proved: ")).count();
    assert_eq!(proved, 120, "{report}");
    for law in [
        "gcd_parity",
        "integer_powers",
        "rational_powers",
        "signed_shifts",
        "packed_sample",
        "masked_integer",
        "optional_success",
        "nearest_integer",
        "toward_zero",
        "ratio_parts",
        "text_prefix_at",
        "text_slice",
        "text_byte_at",
        "text_byte_views",
        "read_scalar_at_byte",
        "text_byte_offset",
        "adjacent_boundaries",
        "text_section",
        "text_scalar",
        "text_chars",
        "text_utf16",
        "text_utf16_offset",
        "text_utf16_selection",
        "text_parts",
        "text_scalar_slice",
        "select_chars",
        "text_edges",
        "strip_edges",
        "text_split_once",
        "text_rsplit_once",
        "last_suffix",
        "set_from_rows",
        "set_values",
        "set_union",
        "set_intersection",
        "set_difference",
        "set_insert",
        "set_remove",
        "map_entries",
        "distinct_entry_keys",
        "distinct_keys",
        "distinct_key_reads",
        "binary_integer_formats",
        "binary_read_at",
        "binary_read_loop",
        "decoded_width",
        "byte_concat",
        "byte_assign",
        "byte_push",
        "byte_overwrite",
        "list_overwrite",
        "byte_fill",
        "list_fill",
        "byte_edges",
        "byte_search",
        "reverse_byte_search",
        "byte_count",
        "byte_split_once",
        "known_prefix",
        "byte_enumerate",
        "list_enumerate",
        "list_reverse",
        "sorted_three",
        "exact_bounds",
        "float_bounds",
        "list_bounds",
        "stable_keys",
        "byte_keys",
        "byte_order",
        "tuple_keys",
        "directory_keys",
        "keyed_extrema",
        "list_extrema",
        "list_fold",
        "list_zip",
        "pop_leaves_prefix",
        "replacement_count",
        "text_count",
        "pieces",
        "split_join",
    ] {
        assert!(report.contains(&format!("proved: laws \"{law}\" at ")), "{report}");
    }
    let trusts: Vec<_> = report
        .lines()
        .filter_map(|line| line.strip_prefix("  trusts the models of: "))
        .flat_map(|names| names.split(", "))
        .collect();
    assert!(!trusts.contains(&"num::round_even"), "{report}");
    assert!(!trusts.contains(&"num::trunc"), "{report}");
    for model in [
        "Fallible::ok",
        "Option::and_then",
        "Option::is_some_and",
        "int::pow",
        "int::shift_left",
        "int::shift_right",
        "int::bit_and",
        "int::bit_or",
        "int::bit_xor",
        "num::fixed",
        "num::round",
        "num::numerator",
        "num::denominator",
        "num::floor",
        "str::byte_at",
        "str::byte_offset_from_char",
        "str::char_at",
        "str::char_count",
        "str::chars",
        "str::contains",
        "str::count",
        "str::is_char_boundary",
        "str::next_char_boundary",
        "str::previous_char_boundary",
        "str::slice",
        "str::replace",
        "str::split",
        "str::to_bytes",
        "bytes::len",
        "bytes::is_empty",
        "bytes::get",
        "bytes::slice",
        "str::starts_with",
        "str::find",
        "str::rfind",
        "str::split_once",
        "str::strip_prefix",
        "str::strip_suffix",
        "bytes::starts_with",
        "bytes::ends_with",
        "bytes::find",
        "bytes::rfind",
        "bytes::contains",
        "bytes::count",
        "bytes::split",
        "bytes::split_inclusive",
        "bytes::join",
        "bytes::enumerate",
        "bytes::push",
        "bytes::overwrite",
        "bytes::fill",
        "std::binary::read",
        "List::reversed",
        "List::sorted_by",
        "List::sorted",
        "List::min_by",
        "List::max_by",
        "List::min",
        "List::max",
        "List::fold",
        "List::slice",
        "List::enumerate",
        "List::zip",
        "List::take",
        "List::skip",
        "List::push",
        "List::overwrite",
        "List::fill",
        "List::pop",
        "List::join",
        "Set::from",
        "Set::values",
        "Set::has",
        "Set::is_empty",
        "Set::len",
        "Set::insert",
        "Set::remove",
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
fn list_overwrite_replays_an_invalid_range_and_a_stale_read() {
    let file = "list_overwrite_replay.osl";
    write_program(
        file,
        r#"pure fn outside() ensures true {
    let mut items = [1, 2, 3];
    items.overwrite(2, [8, 9]);
}
pure fn stale() ensures true {
    let mut items = [1, 2, 3];
    items.overwrite(1, [8]);
    assert(items[1] == 2);
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("disproved: list_overwrite_replay \"outside\" at "), "{report}");
    assert!(report.contains("2 items from position 2 do not fit into a length of 3"), "{report}");
    assert!(report.contains("disproved: list_overwrite_replay \"stale\" at "), "{report}");
    assert!(report.contains("items = [1, 8, 3]"), "{report}");
}

#[test]
fn small_fills_change_membership_counts_and_byte_sequences() {
    let file = "filled_span.osl";
    write_program(
        file,
        r#"pure fn replace(x: int, y: int) requires x != y ensures true {
    let mut xs = Set::from([y]).values();
    xs.fill(0, 1, x);
    assert(!xs.contains(y));
    let mut data = [1, 2, 3];
    data.fill(0, 3, x);
    assert(Set::from(data).len() == 1);
    let mut bytes = b"abcd";
    bytes.fill(1, 2, 120);
    bytes.fill(4, 0, 90);
    assert(bytes == b"axxd");
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert!(report.contains("proved: filled_span \"replace\""), "{report}");
}

#[test]
fn fill_replays_invalid_counts_bytes_and_stale_reads() {
    let file = "fill_replay.osl";
    write_program(
        file,
        r#"pure fn negative() ensures true {
    let mut items = [1, 2];
    items.fill(1, -1, 3);
}
pure fn invalid_byte() ensures true {
    let mut data = b"ab";
    data.fill(2, 0, 256);
}
pure fn stale() ensures true {
    let mut items = [1, 2, 3];
    items.fill(value: 8, count: 2, at: 1);
    assert(items[2] == 3);
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(report.matches("disproved: fill_replay ").count(), 3, "{report}");
    assert!(report.contains("cannot fill -1 items from position 1"), "{report}");
    assert!(report.contains("256 is not a byte"), "{report}");
    assert!(report.contains("items = [1, 8, 8]"), "{report}");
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
fn power_proofs_distinguish_invalid_and_unsupported_exponents() {
    let file = "powers.osl";
    write_program(
        file,
        r#"pure fn cube(n: int, e: int) -> int
    requires e == 3
    ensures result == n * n * n
{ n.pow(e) }
pure fn wrong() -> int
    ensures result > 0
{ (-2).pow(3) }
pure fn negative() -> int
    ensures true
{ 1.pow(-1) }
pure fn invalid() -> int
    ensures true
{ 1.pow(4294967296) }
pure fn large() -> int
    ensures result > 0
{ 3.pow(65) }
pure fn scale(x: num) -> num
    ensures result == x
{ x.ldexp(-1200).ldexp(1200) }
pure fn product_scale(x: num) -> num
    ensures result == x
{ x.ldexp(30 * 40).ldexp(-1200) }
pure fn constrained_scale(e: int) -> int
    requires e >= 1200 && e < 1201
    ensures result == 2.pow(1200)
{ 2.pow(e) }
pure fn ambiguous_scale(e: int) -> int
    requires e == 1200 || e == 1201
    ensures result > 0
{ 2.pow(e) }
pure fn wrong_scale(e: int) -> int
    requires e == 1200 || e == 1201
    ensures result == 2.pow(1200)
{ 2.pow(e) }
pure fn binary_symbolic(e: int) -> int
    requires e >= 0 && e <= 64
    ensures result == 1.shift_left(e)
{ 2.pow(e) }
pure fn binary_limit() -> bool
    ensures result
{ 2.pow(4096) == 2.pow(4095) * 2 }
pure fn beyond() -> int
    ensures result > 0
{ 2.pow(4097) }
pure fn zero(e: int) -> int
    requires e >= 0 && e <= 4294967295
    ensures result == if e == 0 { 1 } else { 0 }
{ 0.pow(e) }
pure fn bad_scale() -> num
    ensures true
{ 0.0.ldexp(-4294967296) }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: powers "cube""#,
            r#"disproved: powers "wrong""#,
            r#"disproved: powers "negative""#,
            r#"disproved: powers "invalid""#,
            r#"unknown: powers "large""#,
            r#"proved: powers "scale""#,
            r#"proved: powers "product_scale""#,
            r#"proved: powers "constrained_scale""#,
            r#"unknown: powers "ambiguous_scale""#,
            r#"disproved: powers "wrong_scale""#,
            r#"proved: powers "binary_symbolic""#,
            r#"proved: powers "binary_limit""#,
            r#"unknown: powers "beyond""#,
            r#"proved: powers "zero""#,
            r#"disproved: powers "bad_scale""#,
        ],
        "{report}"
    );
    assert!(report.contains("e = 1201"), "{report}");
    for exponent in ["-1", "4294967296"] {
        assert!(report.contains(&format!("{exponent} is not a valid exponent")), "{report}");
    }
}

#[test]
fn integer_masks_keep_high_bits_and_reject_false_low_bits() {
    let file = "masks.osl";
    write_program(
        file,
        r#"pure fn runs() -> bool
    ensures result
{
    (-2).bit_and(85) == 84 && (-3).bit_or(5) == -3
        && (-1).bit_xor(18446744073709551615) == -18446744073709551616
        && 0.bit_and(-2) == 0
}
pure fn wrong() -> int
    ensures result == -1
{ (-1).bit_and(255) }
pure fn aligned(n: int, mask: int) -> int
    requires -4 == mask
    ensures result % 4 == 0 && n <= result && result < n + 4
{ (n + 3).bit_and(mask) }
pure fn symbolic(n: int, mask: int) -> int
    ensures result == mask.bit_and(n)
{ n.bit_and(mask) }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: masks "runs""#,
            r#"disproved: masks "wrong""#,
            r#"proved: masks "aligned""#,
            r#"unknown: masks "symbolic""#,
        ],
        "{report}"
    );
}

#[test]
fn signed_shifts_round_down_and_replay_invalid_counts() {
    let file = "shifts.osl";
    write_program(
        file,
        r#"pure fn scale(n: int, bits: int) -> int
    requires bits == 4
    ensures result == n * 16
{ n.shift_left(bits) }
pure fn fixed_shift(bits: int) -> int
    requires bits > 4095 && bits < 4097
    ensures result == 384
{ 1.shift_left(bits) % 1009 }
pure fn large_round_trip(n: int) -> int
    ensures result == n
{ n.shift_left(4096).shift_right(4096) }
pure fn too_large(n: int) -> int
    ensures result == n
{ n.shift_left(4097).shift_right(4097) }
pure fn truncated() -> int
    ensures result == -1
{ (-3).shift_right(1) }
pure fn negative() -> int
    ensures true
{ 1.shift_left(-1) }
pure fn invalid() -> int
    ensures true
{ 1.shift_right(4294967296) }
pure fn boundary(bits: int) -> int
    requires bits >= 0 && bits <= 64
    ensures result < 18446744073709551616
{ 1.shift_left(bits) }
pure fn large(bits: int) -> int
    requires 0 <= bits && bits <= 65
    ensures result < 0
{ (-3).shift_right(bits) }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: shifts "scale""#,
            r#"proved: shifts "fixed_shift""#,
            r#"proved: shifts "large_round_trip""#,
            r#"unknown: shifts "too_large""#,
            r#"disproved: shifts "truncated""#,
            r#"disproved: shifts "negative""#,
            r#"disproved: shifts "invalid""#,
            r#"disproved: shifts "boundary""#,
            r#"unknown: shifts "large""#,
        ],
        "{report}"
    );
    assert!(report.contains("bits = 64"), "{report}");
    for count in ["-1", "4294967296"] {
        assert!(report.contains(&format!("{count} is not a valid number of bits")), "{report}");
    }
}

#[test]
fn paired_division_proves_signed_results_and_replays_zero() {
    let file = "paired_division.osl";
    write_program(
        file,
        r#"pure fn signed(a: int, b: int) -> (int, int)
    requires b != 0
    ensures result == (a.div(b), a % b)
{ a.div_rem(b) }
pure fn negative() -> (int, int)
    ensures result == (-3, -2)
{ 7.div_rem(-3) }
pure fn unchecked(b: int) -> (int, int)
    ensures result.0 == result.0
{ 1.div_rem(b) }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: paired_division "signed""#,
            r#"proved: paired_division "negative""#,
            r#"disproved: paired_division "unchecked""#,
        ],
        "{report}"
    );
    assert!(report.contains("division by zero"), "{report}");
}

#[test]
fn ratio_literals_use_lowest_terms_and_reject_zero_divisors() {
    let file = "ratios.osl";
    write_program(
        file,
        r#"pure fn reduced() -> bool
    ensures result
{
    let third = 2 / 6;
    let tiny = 3 / 340282366920938463463374607431768211457;
    let nested = tiny / (-3 / 2);
    nested.numerator() == -2 && nested.denominator() == tiny.denominator()
        && third.numerator() == 1 && third.denominator() == 3
        && tiny.numerator() == 3 && tiny.denominator() == 340282366920938463463374607431768211457
        && (-7 / 4).numerator() == -7 && (6 / -10).denominator() == 5
        && (-0.125).denominator() == 8 && 0.2.numerator() == 1
}
pure fn wrong() -> int
    ensures result == 10
{ (6 / 10).denominator() }
pure fn invalid() -> int
    ensures result > 0
{ (1 / 0).denominator() }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: ratios "reduced""#,
            r#"disproved: ratios "wrong""#,
            r#"disproved: ratios "invalid""#,
        ],
        "{report}"
    );
    assert!(report.contains("division by zero"), "{report}");
}

#[test]
fn rounding_replays_a_wrong_negative_tie_claim() {
    let file = "rounding_replay.osl";
    write_program(
        file,
        r#"pure fn wrong_tie(value: num)
    requires value == -18014398509481989 / 2
    ensures value.round() == value.round_even()
{}
"#,
    );
    let (report, code) = osso(&["prove", "rounding_replay::wrong_tie", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("disproved: rounding_replay \"wrong_tie\" at "), "{report}");
    assert!(
        report.contains("the contract does not hold: ensures value.round() == value.round_even()"),
        "{report}"
    );
    assert!(report.contains("value = -9007199254740994.5"), "{report}");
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
pure fn no_args() -> int ensures result == 0 { weak(0) }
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
unknown: proved "no_args" at proved.osl:24
  the solver found a possible failure in a call without arguments, but replay did not confirm a failure; a contract that it uses says too little, or `prove` knows a runtime function that it uses only in part
"#,
    );
}

#[test]
fn a_named_proof_replays_its_dependency_without_reporting_other_roots() {
    write_program(
        "indirect.osl",
        "pure fn bad(n: int) -> int ensures result == n { n + 1 }
         pure fn good(n: int) -> int ensures result == n { n }
         pure fn caller(n: int) -> int ensures result == n { bad(n) }
",
    );
    let expected = "unknown: indirect \"caller\" at indirect.osl:3\n  it uses the contract of `bad`: it is disproved\n";
    assert_eq!(osso(&["prove", "indirect::caller", "indirect.osl"]), (expected.into(), 3));
    let (report, code) = osso(&["prove", "--all", "indirect.osl"]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("disproved: indirect \"bad\""), "{report}");
    assert!(report.lines().any(|line| line.starts_with("proved: indirect \"good\"")), "{report}");
    assert!(report.contains(expected), "{report}");
}

#[test]
fn a_large_negative_float_keeps_the_contract_failure_during_reduction() {
    let file = "wide_float.osl";
    write_program(
        file,
        "pure fn wide(x: float) -> bool
    requires x == -9223372036854775808f
    ensures result
{ false }
",
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("the contract does not hold: ensures result"), "{report}");
    assert!(report.contains("x = -9.223372036854776e18"), "{report}");
}

#[test]
fn float_sqrt_and_fma_are_proved_and_false_claims_replay() {
    let file = "float_models.osl";
    write_program(
        file,
        r#"pure fn cancellation() -> float {
    134217729f.fma(134217727f, -18014398509481984f)
}
pure fn laws() -> bool
    ensures result
{
    cancellation() == -1f
        && 1f / (-0f).sqrt() == -1f / 0f
        && (-1f).sqrt().is_nan()
        && 0f.fma(1f / 0f, 1f).is_nan()
}
pure fn unfused() -> float
    ensures result == 0f
{ cancellation() }
"#,
    );
    let (report, code) = osso(&["prove", "float_models::laws", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(verdicts_without_locations(&report), [r#"proved: float_models "laws""#]);
    assert!(
        report.contains("  trusts the models of: float::fma, float::is_nan, float::sqrt"),
        "{report}"
    );

    let (report, code) = osso(&["prove", "float_models::unfused", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(verdicts_without_locations(&report), [r#"disproved: float_models "unfused""#]);
    assert!(report.contains("the contract does not hold: ensures result == 0f"), "{report}");
}

#[test]
fn float_round_f32_is_proved_and_false_finite_claim_replays() {
    let file = "float_round_f32.osl";
    write_program(
        file,
        r#"pure fn laws() -> bool
    ensures result
{
    let positive_infinity = 1f / 0f;
    let negative_infinity = -positive_infinity;
    16777217f.round_f32() == 16777216f
        && 16777219f.round_f32() == 16777220f
        && 1f / 0f.round_f32() == positive_infinity
        && 1f / (-0f).round_f32() == negative_infinity
        && 1f / (-1e-300f).round_f32() == negative_infinity
        && positive_infinity.round_f32() == positive_infinity
        && negative_infinity.round_f32() == negative_infinity
        && (0f / 0f).round_f32().is_nan()
}
pure fn finite_after_rounding() -> float
    ensures result.is_finite()
{ 1e300f.round_f32() }
"#,
    );
    let (report, code) = osso(&["prove", "float_round_f32::laws", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(verdicts_without_locations(&report), [r#"proved: float_round_f32 "laws""#]);
    assert!(report.contains("  trusts the models of: float::is_nan, float::round_f32"), "{report}");

    let (report, code) = osso(&["prove", "float_round_f32::finite_after_rounding", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"disproved: float_round_f32 "finite_after_rounding""#]
    );
    assert!(report.contains("the contract does not hold: ensures result.is_finite()"), "{report}");
}

#[test]
fn exact_numbers_to_float_prove_fixed_rounding_boundaries() {
    let file = "exact_numbers_to_float.osl";
    write_program(
        file,
        r#"pure fn from_int() -> bool
    ensures result
{
    let infinity = 1f / 0f;
    let overflow_tie = 2.pow(1024) - 2.pow(970);
    9007199254740993.to_float() == 9007199254740992f
        && 9007199254740995.to_float() == 9007199254740996f
        && (3 * 3002399751580331).to_float() == 9007199254740992f
        && 1f / 0.to_float() == infinity
        && (overflow_tie - 1).to_float() == 1.7976931348623157e308f
        && overflow_tie.to_float() == infinity
        && (-overflow_tie).to_float() == -infinity
}
pure fn from_num() -> bool
    ensures result
{
    let infinity = 1f / 0f;
    let halfway_scale = 2.pow(53);
    let underflow_scale = 2.pow(1075);
    let underflow_tie = 1 / underflow_scale;
    let overflow_tie = 2.pow(1024) - 2.pow(970);
    (1 + 1 / halfway_scale).to_float() == 1f
        && (1 + 3 / halfway_scale).to_float() == 1.0000000000000004f
        && (125 * 0.01).to_float() == 1.25f
        && ((-3 / 4) * (5 / 8)).to_float() == -0.46875f
        && 1f / 0.0.to_float() == infinity
        && 1f / underflow_tie.to_float() == infinity
        && 1f / (-underflow_tie).to_float() == -infinity
        && (3 / 2.pow(1076)).to_float() == 5e-324f
        && (3 / underflow_scale).to_float() == 1e-323f
        && (overflow_tie - 0.5).to_float() == 1.7976931348623157e308f
        && (overflow_tie + 0.5).to_float() == infinity
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: exact_numbers_to_float "from_int""#,
            r#"proved: exact_numbers_to_float "from_num""#
        ],
        "{report}"
    );
    let trusts: Vec<_> =
        report.lines().filter_map(|line| line.strip_prefix("  trusts the models of: ")).collect();
    assert_eq!(trusts, ["int::pow, int::to_float", "int::pow, num::to_float"], "{report}");
}

#[test]
fn fixed_powers_to_float_prove_within_the_bit_budget() {
    let file = "fixed_powers_to_float.osl";
    write_program(
        file,
        r#"pure fn cents() -> float
    ensures result == 1.25f
{ (125 / 10.pow(2)).to_float() }
pure fn large() -> float
    ensures result == 1e23f
{ 10.pow(23).to_float() }
pure fn negative() -> float
    ensures result == -243f
{ (-3).pow(5).to_float() }
pure fn third() -> float
    ensures result == 0.1111111111111111f
{ (1 / 3).pow(2).to_float() }
pure fn zero_to_zero() -> float
    ensures result == 1f
{ 0.pow(0).to_float() }
pure fn zero_to_five() -> float
    ensures result == 0f
{ 0.pow(5).to_float() }
pure fn plus_one(n: int) -> float
    requires n == 1
    ensures result == 9f
{ 3.pow(n + 1).to_float() }
pure fn direct() -> float
    ensures result == 1e6f
{ 10.pow(2 * 3).to_float() }
pure fn choices(n: int) -> float
    requires n == 1 || n == 2
    ensures result > 0f
{ 3.pow(n + 1).to_float() }
pure fn over_budget() -> bool
    ensures result
{ (2.pow(1024) + 1).pow(4).to_float() == float::infinity() }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: fixed_powers_to_float "cents""#,
            r#"proved: fixed_powers_to_float "large""#,
            r#"proved: fixed_powers_to_float "negative""#,
            r#"proved: fixed_powers_to_float "third""#,
            r#"proved: fixed_powers_to_float "zero_to_zero""#,
            r#"proved: fixed_powers_to_float "zero_to_five""#,
            r#"proved: fixed_powers_to_float "plus_one""#,
            r#"proved: fixed_powers_to_float "direct""#,
            r#"unknown: fixed_powers_to_float "choices""#,
            r#"unknown: fixed_powers_to_float "over_budget""#,
        ],
        "{report}"
    );
}

// Z3 4.16.0 reported no counterexample for the integer round trip.
#[test]
fn symbolic_to_float_disproves_inexact_round_trips_and_leaves_unbounded_inputs_unknown() {
    let file = "symbolic_to_float.osl";
    write_program(
        file,
        r#"pure fn int_endpoint(n: int) -> float
    requires n.abs() <= 9007199254740993
    ensures result.to_num() == Some(n + 0.0)
{ n.to_float() }
pure fn fixed_num(n: num) -> float
    requires n == 9007199254740993.0
    ensures result.to_num() == Some(n)
{ n.to_float() }
pure fn unbounded_int(n: int) -> float
    ensures result == result
{ n.to_float() }
pure fn unbounded_num(n: num) -> float
    ensures result == result
{ n.to_float() }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"disproved: symbolic_to_float "int_endpoint""#,
            r#"disproved: symbolic_to_float "fixed_num""#,
            r#"unknown: symbolic_to_float "unbounded_int""#,
            r#"unknown: symbolic_to_float "unbounded_num""#,
        ],
        "{report}"
    );
    let int_failure = report.lines().skip(1).take_while(|line| line.starts_with(' '));
    assert!(
        int_failure
            .map(str::trim)
            .any(|line| matches!(line, "n = 9007199254740993" | "n = -9007199254740993")),
        "{report}"
    );
}

#[test]
fn float_to_num_proves_presence_exact_values_and_truncation_agreement() {
    let file = "float_to_num.osl";
    write_program(
        file,
        r#"pure fn presence(x: float) -> Option<num>
    ensures result.is_some() == x.is_finite()
{ x.to_num() }
pure fn values() -> bool
    ensures result
{
    let smallest = 1 / 2.pow(1074);
    0.1f.to_num() == Some(3602879701896397 / 36028797018963968)
        && 0f.to_num() == Some(0.0)
        && (-0f).to_num() == Some(0.0)
        && 5e-324f.to_num() == Some(smallest)
        && (0f / 0f).to_num() == None
        && (1f / 0f).to_num() == None
        && (-1f / 0f).to_num() == None
}
pure fn truncation_agrees(x: float) -> bool
    requires x.is_finite()
    ensures result
{ x.to_num().unwrap_or(0).trunc() == x.trunc() }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: float_to_num "presence""#,
            r#"proved: float_to_num "values""#,
            r#"proved: float_to_num "truncation_agrees""#,
        ],
        "{report}"
    );
    let trusts: Vec<_> =
        report.lines().filter_map(|line| line.strip_prefix("  trusts the models of: ")).collect();
    assert_eq!(
        trusts,
        [
            "Option::is_some, float::is_finite, float::to_num",
            "float::to_num, int::pow",
            "Option::unwrap_or, float::ceil, float::floor, float::is_finite, float::to_num, num::ceil, num::floor",
        ],
        "{report}"
    );
}

#[test]
fn finite_float_round_trip_proves_equality_and_replays_negative_zero() {
    let file = "float_round_trip.osl";
    write_program(
        file,
        r#"pure fn exact(x: float) -> float
    requires x.is_finite()
    ensures result == x
{ x.to_num().unwrap_or(0).to_float() }
pure fn fallback(x: float) -> float
    requires !x.is_finite()
    ensures result == 7f
{ x.to_num().unwrap_or(7).to_float() }
pure fn repeated(x: float) -> num
    requires x == 0f
    ensures result == 0
{
    let mut total = 0.0;
    for i in 0..9 {
        total += x.to_num().unwrap_or(i);
    }
    total
}
pure fn reciprocal(x: float) -> float
    requires x.is_finite()
    ensures 1f / result == 1f / x
{
    let converted = x.to_num();
    let payload = converted.unwrap_or(0);
    payload.to_float()
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: float_round_trip "exact""#,
            r#"proved: float_round_trip "fallback""#,
            r#"proved: float_round_trip "repeated""#,
            r#"disproved: float_round_trip "reciprocal""#,
        ],
        "{report}"
    );
    assert!(report.contains("x = -0.0"), "{report}");
}

#[test]
fn shared_float_choices_keep_their_rounded_values() {
    let file = "shared_float.osl";
    let swap = "let left = if b { a } else { c }; let c = if b { c } else { a }; let a = left;\n";
    write_program(
        file,
        &format!(
            r#"pure fn choose(x: float, b: bool) -> float
    requires x.is_finite()
    ensures result == if b {{ x }} else {{ 3f }}
{{
    let a = x.to_num().unwrap_or(0);
    let c = 3.0;
    {}
    a.to_float()
}}
"#,
            swap.repeat(21)
        ),
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(verdicts_without_locations(&report), [r#"proved: shared_float "choose""#]);
}

#[test]
fn early_return_keeps_its_rounded_value_at_the_call_boundary() {
    let file = "early_float.osl";
    write_program(
        file,
        r#"pure fn converted(x: float, flag: bool) -> num {
    if flag {
        return x.to_num().unwrap_or(0);
    }
    3.0
}
pure fn early(x: float, flag: bool) -> float
    requires x.is_finite()
    ensures result == if flag { x } else { 3f }
{ converted(x, flag).to_float() }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(verdicts_without_locations(&report), [r#"proved: early_float "early""#], "{report}");
    assert!(
        report.lines().any(|line| line
            == "  trusts the models of: Option::unwrap_or, float::is_finite, float::to_num, num::to_float"),
        "{report}"
    );
}

#[test]
fn float_integer_rounding_proves_exact_results_and_replays_nonfinite_panics() {
    let file = "float_integer_rounding.osl";
    write_program(
        file,
        r#"pure fn laws() -> bool
    ensures result
{
    let tiny = 5e-324f;
    let big = 340282366920938463463374607431768211456f;
    let integer = 340282366920938463463374607431768211456;
    tiny.floor() == 0 && (-tiny).floor() == -1
        && tiny.ceil() == 1 && (-tiny).ceil() == 0
        && big.floor() == integer && big.ceil() == integer && big.round() == integer
        && 2.5f.round() == 3 && (-2.5f).round() == -3
        && 0.49999999999999994f.round() == 0
}
pure fn round_even_laws() -> bool
    ensures result
{
    let below = 2.4999999999999996f;
    let above = 2.5000000000000004f;
    2.5f.round_even() == 2 && 3.5f.round_even() == 4
        && (-2.5f).round_even() == -2 && (-3.5f).round_even() == -4
        && below.round_even() == 2 && above.round_even() == 3
        && (-below).round_even() == -2 && (-above).round_even() == -3
}
pure fn trunc() -> bool
    ensures result
{
    let tiny = 5e-324f;
    tiny.trunc() == 0 && (-tiny).trunc() == 0
        && 1.75f.trunc() == 1 && (-1.75f).trunc() == -1
}
pure fn nan_floor() -> int ensures true { (0f / 0f).floor() }
pure fn infinite_ceil() -> int ensures true { (1f / 0f).ceil() }
pure fn infinite_round() -> int ensures true { (-1f / 0f).round() }
pure fn nan_round_even() -> int ensures true { (0f / 0f).round_even() }
pure fn positive_infinite_round_even() -> int ensures true { (1f / 0f).round_even() }
pure fn negative_infinite_round_even() -> int ensures true { (-1f / 0f).round_even() }
pure fn infinite_trunc() -> int ensures true { (-1f / 0f).trunc() }
"#,
    );
    for (name, verdict, models) in [
        (
            "laws",
            r#"proved: float_integer_rounding "laws""#,
            "float::ceil, float::floor, float::round",
        ),
        (
            "round_even_laws",
            r#"proved: float_integer_rounding "round_even_laws""#,
            "float::round_even",
        ),
        ("trunc", r#"proved: float_integer_rounding "trunc""#, "float::ceil, float::floor"),
    ] {
        let (report, code) = osso(&["prove", &format!("float_integer_rounding::{name}"), file]);
        assert_eq!(code, 0, "{report}");
        assert_eq!(verdicts_without_locations(&report), [verdict]);
        let trust = report.lines().find_map(|line| line.strip_prefix("  trusts the models of: "));
        assert_eq!(trust, Some(models), "{report}");
    }
    for (name, value) in [
        ("nan_floor", "NaN"),
        ("infinite_ceil", "inf"),
        ("infinite_round", "-inf"),
        ("nan_round_even", "NaN"),
        ("positive_infinite_round_even", "inf"),
        ("negative_infinite_round_even", "-inf"),
        ("infinite_trunc", "-inf"),
    ] {
        let (report, code) = osso(&["prove", &format!("float_integer_rounding::{name}"), file]);
        assert_eq!(code, 1, "{report}");
        assert_eq!(
            verdicts_without_locations(&report),
            [format!(r#"disproved: float_integer_rounding "{name}""#)]
        );
        assert!(report.contains(&format!("{value} has no nearest integer")), "{report}");
    }
}

#[test]
fn scalar_float_zero_comparisons_accept_both_signs_and_reject_nan() {
    let file = "float_zero.osl";
    write_program(
        file,
        r#"pure fn both_signs(x: float) -> bool
    requires x == 0f
    ensures result
{
    0f == -0f && -0f == x && (match x {
        -0f => true,
        _ => false,
    })
}
pure fn not_nan(x: float) -> bool
    requires x.is_nan()
    ensures result
{
    x != -0f && 0f != x && (match x {
        0f => false,
        _ => true,
    })
}
pure fn positive_only(x: float) -> bool
    requires 0f == x
    ensures result
{ 1f / x == 1f / 0f }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: float_zero "both_signs""#,
            r#"proved: float_zero "not_nan""#,
            r#"disproved: float_zero "positive_only""#,
        ],
        "{report}"
    );
    assert!(report.contains("x = -0.0"), "{report}");
}

#[test]
fn compare_and_tuple_relations_follow_sorting_order() {
    let file = "compare_order.osl";
    write_program(
        file,
        r#"struct Rank: Ord {
    value: int,

    pure fn compare(self, other: Rank) -> int { self.value - other.value }
}
pure fn nan_order(nan: float) -> bool
    requires nan.is_nan()
    ensures result
{
    !(0f < nan) && 0f.compare(nan) == -1 && nan.compare(nan) == 0
        && (0f, 1) < (nan, 0) && (nan, 1) > (nan, 0)
}
pure fn zero_order() -> bool
    ensures result
{
    let left = (-0f, 2);
    let right = (0f, 2);
    !(-0f < 0f) && (-0f).compare(0f) == 0
        && left.compare(right) == 0 && left <= right && left >= right
        && left.compare((0f, 3)) == -1 && left < (0f, 3)
}
pure fn generic<T: Ord>(a: T, b: T) -> int { a.compare(b) }
pure fn user_compare() -> int
    ensures result == 5
{
    let high = Rank { value: 8 };
    let low = Rank { value: 3 };
    assert(generic(high, low) == high.compare(low));
    generic(high, low)
}
pure fn wrong_tie(index: int) -> bool
    ensures index != 700000 || result
{ (-0f, index) > (0f, 700000) }
pure fn byte_compare(left: bytes, right: bytes) -> int
    ensures result >= -1 && result <= 1
    ensures (result == 0) == (left == right)
    ensures result == -right.compare(left)
    ensures (result < 0) == (left < right)
{ left.compare(right) }
pure fn signed_byte() ensures true { assert(b"\xff" < b"\x00"); }
fn main() { assert(user_compare() == 5); }
"#,
    );
    let (output, status) = osso(&["run", file]);
    assert_eq!(status, 0, "{output}");
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: compare_order "nan_order""#,
            r#"proved: compare_order "zero_order""#,
            r#"proved: compare_order "user_compare""#,
            r#"disproved: compare_order "wrong_tie""#,
            r#"proved: compare_order "byte_compare""#,
            r#"disproved: compare_order "signed_byte""#,
        ],
        "{report}"
    );
    assert!(
        report.contains("the contract does not hold: ensures index != 700000 || result"),
        "{report}"
    );
    assert!(report.contains("index = 700000"), "{report}");
    assert!(report.contains(r#"assert(b"\xff" < b"\x00")"#), "{report}");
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
fn filter_equality_preserves_order_and_duplicates() {
    let file = "filter_eq.osl";
    write_program(
        file,
        r#"pure fn positive(n: int) -> bool { n > 0 }
pure fn equal_predicates(xs: List<int>) -> List<int>
    ensures result == xs.filter(n => n >= 1)
{ let keep = positive; xs.filter(keep) }
pure fn equal_inputs(xs: List<int>, ys: List<int>, cutoff: int) -> List<int>
    requires xs == ys
    ensures result == ys.filter(n => n > cutoff)
{ xs.filter(n => n > cutoff) }
pure fn different_captures(low: int, high: int) -> List<int>
    requires low == 0 && high == 123456
    ensures result == [0, 123456].filter(n => n > high)
{ [0, 123456].filter(n => n > low) }
pure fn different_counts() -> List<int>
    ensures result == [2].filter(n => n > 0)
{ [2, 2].filter(n => n > 0) }
pure fn different_order() -> List<int>
    ensures result == [1, 2].filter(n => n > 0)
{ [2, 1].filter(n => n > 0) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            "proved: filter_eq \"equal_predicates\"",
            "proved: filter_eq \"equal_inputs\"",
            "disproved: filter_eq \"different_captures\"",
            "disproved: filter_eq \"different_counts\"",
            "disproved: filter_eq \"different_order\"",
        ],
        "{report}"
    );
    assert_eq!(report.matches("\n  the contract does not hold: ensures ").count(), 3, "{report}");
}

#[test]
fn reversed_literal_equality_constrains_all_64_source_items() {
    let file = "reverse_literal.osl";
    let items = (0..64).collect::<Vec<_>>();
    let reversed = items.iter().rev().collect::<Vec<_>>();
    write_program(
        file,
        &format!(
            "pure fn back(xs: List<int>) -> bool requires xs.reversed() == {reversed:?} ensures result {{ xs == {items:?} }}\n"
        ),
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert!(report.contains(r#"proved: reverse_literal "back""#), "{report}");
}

#[test]
fn list_reversal_preserves_length_and_mirrors_order() {
    let file = "list_reversal.osl";
    write_program(
        file,
        r#"pure fn length(xs: List<int>) -> List<int>
    ensures result.len() == xs.len()
{ xs.reversed() }
pure fn mirrored_index(xs: List<int>, i: int) -> List<int>
    requires i >= 0 && i < xs.len()
    ensures result[i] == xs[xs.len() - 1 - i]
{ xs.reversed() }
pure fn double_reversal(xs: List<int>) -> List<int>
    ensures result == xs
{ xs.reversed().reversed() }
pure fn literal_twice() -> bool ensures result {
    let xs = [1, 2];
    xs.reversed().reversed() == xs
}
pure fn same_source(xs: List<int>) -> bool
    ensures xs.reversed() == xs.reversed()
{ true }
pure fn preserves_inequality(xs: List<int>, ys: List<int>) -> bool
    ensures (xs.reversed() != ys.reversed()) == (xs != ys)
{ true }
pure fn unequal_sources_reverse_to_equal(xs: List<int>, ys: List<int>) -> bool
    requires xs != ys
    ensures xs.reversed() == ys.reversed()
{ true }
pure fn same_map_source(xs: List<Map<int, int>>) -> bool
    ensures xs.reversed() == xs.reversed()
{ true }
pure fn snapshot(xs: List<int>) -> List<int>
    requires xs.len() > 0
    ensures result[xs.len() - 1] == xs[0]
{
    let mut original = xs;
    let reversed = original.reversed();
    original[0] = xs[0] + 1;
    reversed
}
pure fn reverse_input(xs: List<int>) -> bool
    requires xs.reversed() == [3, 2, 1]
    ensures result
{ xs == [1, 2, 3] }
pure fn reverse_alias(xs: List<int>, ys: List<int>) -> int
    requires xs.reversed() == ys && ys == [3, 2, 1]
    ensures result == 123
{ xs.fold(0, (acc, item) => acc * 10 + item) }
pure fn reverse_fold(xs: List<int>) -> int
    requires xs.len() == 3
    ensures result == 100 * xs[2] + 10 * xs[1] + xs[0]
{ xs.reversed().fold(0, (acc, item) => acc * 10 + item) }
pure fn literal_fold(xs: List<int>) -> int
    requires xs == [1, 2, 3]
    ensures result == 324
{
    let mut xs;
    xs[0] = 4;
    xs.reversed().fold(0, (acc, item) => acc * 10 + item)
}
pure fn intermediate(xs: List<int>) -> int
    requires xs.len() >= 1 ensures result == 0 || result == 10 {
    let mut work = xs.reversed();
    work[0] = 4;
    let alias = work;
    if alias == [4, 2, 3] {
        work[0] = 5;
        work.fold(0, (acc, item) => acc + item)
    } else { 0 }
}
pure fn fold_without_exact_length(xs: List<int>) -> int
    requires xs.len() >= 3
    ensures true
{ xs.reversed().fold(0, (acc, item) => acc * 10 + item) }
pure fn wrong_orientation(xs: List<int>) -> int
    requires xs.len() == 2
    requires xs[0] == 2 && xs[1] == 3
    ensures result == xs[0]
{ xs.reversed()[0] }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: list_reversal "length""#,
            r#"proved: list_reversal "mirrored_index""#,
            r#"proved: list_reversal "double_reversal""#,
            r#"proved: list_reversal "literal_twice""#,
            r#"proved: list_reversal "same_source""#,
            r#"proved: list_reversal "preserves_inequality""#,
            r#"disproved: list_reversal "unequal_sources_reverse_to_equal""#,
            r#"unknown: list_reversal "same_map_source""#,
            r#"proved: list_reversal "snapshot""#,
            r#"proved: list_reversal "reverse_input""#,
            r#"proved: list_reversal "reverse_alias""#,
            r#"proved: list_reversal "reverse_fold""#,
            r#"proved: list_reversal "literal_fold""#,
            r#"proved: list_reversal "intermediate""#,
            r#"unknown: list_reversal "fold_without_exact_length""#,
            r#"disproved: list_reversal "wrong_orientation""#,
        ],
        "{report}"
    );
    assert!(
        report.contains("the contract does not hold: ensures xs.reversed() == ys.reversed()"),
        "{report}"
    );
    assert!(report.contains("it compares maps, whose equality ignores entry order"), "{report}");
    assert!(report.contains("`prove` needs an exact list length for `List::fold`"), "{report}");
    assert!(report.contains("the contract does not hold: ensures result == xs[0]"), "{report}");
    assert!(report.contains("xs = [2, 3]"), "{report}");
}

#[test]
fn unreachable_traversals_do_not_require_a_count() {
    let file = "dead_traversal.osl";
    write_program(
        file,
        r#"pure fn skip(xs: List<int>, guard: bool) requires guard ensures true {
    if guard { return; }
    for x in xs { assert(x == 0); }
}
pure fn skip_fold(xs: List<int>, guard: bool) requires guard ensures true {
    if guard { return; }
    assert(xs.fold(0, (a,x) => a+x) == 0);
}
pure fn reachable(xs: List<int>, guard: bool) ensures true {
    if guard { return; }
    for x in xs { assert(x == x); }
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: dead_traversal "skip""#,
            r#"proved: dead_traversal "skip_fold""#,
            r#"unknown: dead_traversal "reachable""#,
        ],
        "{report}"
    );
}

#[test]
fn list_loops_use_a_snapshot_and_stop_on_return() {
    let file = "list_loops.osl";
    write_program(
        file,
        r#"pure fn snapshot(xs: List<int>) -> int
    requires xs.len() == 3
    ensures result == xs[0] + xs[1] + xs[2]
{
    let mut source = xs;
    let mut sum = 0;
    for x in source { source[2] = 0; sum += x; }
    sum
}
pure fn first(n: int) -> int
    ensures result == n
{
    for (i, x) in [(0, n), (1, 0)] { assert(i == 0); return x; }
    0
}
pure fn wrong(n: int) -> int
    ensures result == n
{ let mut s = 0; for x in [n, 1] { s += x; } s }
pure fn unbounded(xs: List<int>)
    requires xs.len() > 2
{ for x in xs { assert(x == x); } }
pure fn budget(xs: List<int>)
    requires xs.len() == 65
{ for _ in xs {} }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: list_loops "snapshot""#,
            r#"proved: list_loops "first""#,
            r#"disproved: list_loops "wrong""#,
            r#"unknown: list_loops "unbounded""#,
            r#"unknown: list_loops "budget""#,
        ],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: ensures result == n"), "{report}");
    assert!(report.contains("needs an exact length for `for`"), "{report}");
    assert!(report.contains("more than 64 steps"), "{report}");
}

#[test]
fn loop_views_use_source_counts_at_creation() {
    let file = "views.osl";
    write_program(
        file,
        r#"pure fn pairs(xs: List<int>) -> int
    requires xs.len() == 3
    ensures result == xs[0] + xs[1] + 1
{
    let mut sum = 0;
    for (i, x) in [0, 1].zip(xs) { sum += i + x; }
    sum
}
pure fn indices(n: int) -> int
    ensures result == n + 1
{ let mut s = 0; for (i, x) in [n, 0].enumerate() { s += i + x; } s }
pure fn octets(data: bytes) -> int
    requires 2 == data.len()
    ensures result == data[1]
{ let mut s = 0; for (i, b) in data.enumerate() { s += i * b; } s }
pure fn text(t: str) -> int
    requires t.char_count() == 1
    ensures result == 3
{ let mut s = 0; for _ in "éa".chars() { s += 1; } for _ in t.chars() { s += 1; } s }
pure fn partial(xs: List<int>)
    ensures true
{ for _ in xs.zip([1]) {} }
fn main() {}
"#,
    );
    let (report, _) = osso(&["prove", "--all", file]);
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: views "pairs""#,
            r#"proved: views "indices""#,
            r#"proved: views "octets""#,
            r#"proved: views "text""#,
            r#"unknown: views "partial""#,
        ],
        "{report}"
    );
}

#[test]
fn converted_text_loops_use_utf8_byte_counts() {
    let file = "utf8_count.osl";
    write_program(
        file,
        r#"pure fn mixed() -> int ensures result == 65 + 195 + 169 + 255 {
    let text = "é";
    let mut sum = 0;
    for b in b"A" + text.to_bytes() + b"\xff" { sum += b; }
    sum
}
pure fn sized(text: str) -> int requires text.byte_len() == 3 ensures result == 3 {
    let mut count = 0;
    for _ in text.to_bytes() { count += 1; }
    count
}
pure fn wrong() -> int ensures result == 1 {
    let mut count = 0;
    for _ in "猫".to_bytes() { count += 1; }
    count
}
pure fn unsized(text: str) requires text.char_count() == 1 ensures true {
    for _ in text.to_bytes() {}
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: utf8_count "mixed""#,
            r#"proved: utf8_count "sized""#,
            r#"disproved: utf8_count "wrong""#,
            r#"unknown: utf8_count "unsized""#
        ],
        "{report}"
    );
}

#[test]
fn byte_loops_read_unsigned_snapshots() {
    let file = "octets.osl";
    write_program(
        file,
        r#"pure fn pair(data: bytes) -> int
    requires data.len() == 2
    ensures result == data[0] * 256 + data[1]
{
    let mut src = data;
    let mut s = 0;
    for b in src { src[1] = 0; s = s * 256 + b; }
    s
}
pure fn high() -> int
    ensures result == 255
{ let mut s = 0; for b in b"\xff" { s += b; } s }
pure fn empty() -> int
    ensures result == 1
{ for _ in b"" { return 0; } 1 }
pure fn empty_input(data: bytes) -> int requires data == b"" ensures result == 1
{ for _ in data { return 0; } 1 }
pure fn wrong() -> int
    ensures result == 1
{ let mut s = 0; for b in b"\x01\x02" { s = b; } s }
pure fn dynamic(data: bytes)
    ensures true
{ for _ in data {} }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: octets "pair""#,
            r#"proved: octets "high""#,
            r#"proved: octets "empty""#,
            r#"proved: octets "empty_input""#,
            r#"disproved: octets "wrong""#,
            r#"unknown: octets "dynamic""#,
        ],
        "{report}"
    );
}

#[test]
fn assumed_conjunctions_expose_bounds_without_assuming_disjunctions() {
    let file = "bounds.osl";
    write_program(
        file,
        r#"pure fn sum(lo: int, hi: int) -> int
    requires lo == -6 && hi == -2
    ensures result == -18
{ let mut s = 0; for i in lo..hi { s += i; } s }
pure fn related(n: int, mask: int, a: int, b: int) -> int
    requires a == mask && a == b && b == mask && -4 == b
    ensures result % 4 == 0 && result <= n && result > n - 4
{ n.bit_and(mask) }
pure fn cycle(n: int, a: int, b: int) -> int
    requires a == b && b == a
    ensures result == n.bit_and(b)
{ n.bit_and(a) }
pure fn length() -> int
    ensures result >= 0 && result == 3
{ 3 }
pure fn count() -> int
    ensures result == 3
{ let mut n = 0; for _ in 0..length() { n += 1; } n }
pure fn guarded(n: int) -> int
    requires n != 0 && 12.div(n) == 3
    ensures result == 3
{ 12.div(n) }
pure fn unreachable_power(flag: bool, e: int) -> int
    requires flag && (!flag && e >= 0 && e < 4 && 2.pow(e) == 4)
    ensures false
{ e }
pure fn panic_at_zero(n: int) -> int
    requires n == 0 && 12.div(n) == 3
    ensures true
{ n }
pure fn choice(n: int) -> int
    requires (n == 1 || n == 2) && n > 0
    ensures result == 1
{ n }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: bounds "sum""#,
            r#"proved: bounds "related""#,
            r#"unknown: bounds "cycle""#,
            r#"proved: bounds "length""#,
            r#"proved: bounds "count""#,
            r#"proved: bounds "guarded""#,
            r#"unknown: bounds "unreachable_power""#,
            r#"disproved: bounds "panic_at_zero""#,
            r#"disproved: bounds "choice""#,
        ],
        "{report}"
    );
    assert!(report.contains("no input meets `requires`"), "{report}");
    assert!(report.contains("division by zero"), "{report}");
    assert!(report.contains("n = 2"), "{report}");
}

#[test]
fn range_loops_use_exact_endpoints_in_order() {
    let file = "ranges.osl";
    write_program(
        file,
        r#"pure fn digits() -> int
    ensures result == -210
{ let mut s = 0; for i in -2..=0 { s = s * 10 + i; } s }
pure fn empty() -> int
    ensures result == 0
{ for _ in 3..3 { return 1; } for _ in 4..=1 { return 2; } 0 }
pure fn sum(xs: List<int>) -> int
    requires xs.len() == 2
    ensures result == xs[0] + xs[1]
{ let mut s = 0; for i in 0..xs.len() { s += xs[i]; } s }
pure fn wide() -> int
    ensures result == 1
{
    let mut s = 0;
    for i in 170141183460469231731687303715884105728..=170141183460469231731687303715884105729 { s += i; }
    for i in -170141183460469231731687303715884105728..=-170141183460469231731687303715884105728 { s += 2 * i; }
    s
}
pure fn off_by_one() -> int
    ensures result == 3
{ let mut n = 0; for _ in 0..=3 { n += 1; } n }
pure fn budget()
    ensures true
{ for _ in 0..64 {} for _ in [1] {} }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: ranges "digits""#,
            r#"proved: ranges "empty""#,
            r#"proved: ranges "sum""#,
            r#"proved: ranges "wide""#,
            r#"disproved: ranges "off_by_one""#,
            r#"unknown: ranges "budget""#,
        ],
        "{report}"
    );
    assert!(report.contains("more than 64 steps"), "{report}");
}

#[test]
fn sequence_length_witnesses_do_not_constrain_the_items() {
    let file = "lengths.osl";
    write_program(
        file,
        r#"pure fn ints(a: List<int>) -> int
    requires a.len() == 64
    ensures result == 64
{ a.len() }
pure fn octets(a: bytes) -> int
    requires 64 == a.len()
    ensures result == 64
{ a.len() }
pure fn not_zero(a: List<int>) -> int
    requires a.len() == 1
    ensures result == 0
{ a[0] }
pure fn not_nul(a: bytes) -> int
    requires 1 == a.len()
    ensures result == 0
{ a[0] }
pure fn impossible(a: bytes)
    requires a.len() == 2
    requires a.len() == 3
    ensures true
{}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: lengths "ints""#,
            r#"proved: lengths "octets""#,
            r#"disproved: lengths "not_zero""#,
            r#"disproved: lengths "not_nul""#,
            r#"unknown: lengths "impossible""#,
        ],
        "{report}"
    );
    assert!(report.contains("no input meets `requires`"), "{report}");
}

#[test]
fn indexed_loop_bounds_use_known_lengths_but_reads_use_the_current_value() {
    let file = "indexed.osl";
    write_program(
        file,
        r#"pure fn sum() -> int
    ensures result == 6
{ let a = [1, 2, 3]; let mut s = 0; for i in 0..a.len() { s += a[i]; } s }
pure fn bytes_sum() -> int
    ensures result == 195
{ let a = b"ab"; let mut s = 0; for i in 0..a.len() { s += a[i]; } s }
pure fn middle(a: List<int>) -> int
    requires a.len() == 3
    ensures result == a[1]
{ let mut s = 0; for i in 1..a.len() - 1 { s += a[i]; } s }
pure fn update(data: bytes) -> bytes
    requires data.len() == 2
    ensures result == b"\x00\x01"
{ let mut d = data; for i in 0..d.len() { d[i] = i; } d }
pure fn bad_write() -> int
    ensures result == 0
{ let mut d = b"ab"; for i in 0..d.len() { d = b"a"; d[i] = 0; } 0 }
pure fn shortened() -> int
    ensures result == 0
{ let mut a = [1, 2]; for i in 0..a.len() { a = [1]; assert(a[i] > 0); } 0 }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: indexed "sum""#,
            r#"proved: indexed "bytes_sum""#,
            r#"proved: indexed "middle""#,
            r#"proved: indexed "update""#,
            r#"disproved: indexed "bad_write""#,
            r#"disproved: indexed "shortened""#,
        ],
        "{report}"
    );
    assert!(report.contains("the index 1 is outside a list of length 1"), "{report}");
}

#[test]
fn repeated_writes_keep_the_prior_window_and_intermediate_alias() {
    let file = "repeated.osl";
    let writes = "    data[0] = 47;\n".repeat(64);
    write_program(
        file,
        &format!(
            r#"pure fn paint(input: bytes, hi: int) -> (bytes, bytes)
    requires 1 < hi && hi < input.len()
    ensures result.0[0] == 3 && result.1[0] == 47
    ensures result.1[hi] == input[hi] && result.1[1] == 99
{{
    let mut data = input;
    for i in 1..hi {{ data[i] = 99; }}
    data[0] = 3;
    let snapshot = data;
{writes}    (snapshot, data)
}}
fn main() {{}}
"#
        ),
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(verdicts_without_locations(&report), [r#"proved: repeated "paint""#], "{report}");
}

#[test]
fn symbolic_byte_writes_keep_only_uniform_values() {
    let file = "paint.osl";
    write_program(
        file,
        r#"pure fn paint(input: bytes, first: int, last: int, value: int, at: int) -> bytes
    requires first >= 0 && last < input.len() && value >= 0 && value <= 255
    requires 0 <= at && at < input.len()
    ensures result[at] == if first <= at && at <= last { value } else { input[at] }
{
    let mut data = input;
    for i in first..=last { data[i] = value; }
    data
}
pure fn constant(input: bytes) -> bytes
    requires input.len() > 0
    ensures result[0] == 17
{
    let mut data = input;
    for i in 0..input.len() { data[i] = 17; }
    data
}
pure fn varies(input: bytes) -> bytes
    requires input.len() > 1
    ensures result[0] == result[1]
{
    let mut data = input;
    for i in 0..input.len() { data[i] = i.bit_and(255); }
    data
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: paint "paint""#, r#"proved: paint "constant""#, r#"disproved: paint "varies""#,],
        "{report}"
    );
}

#[test]
fn symbolic_byte_updates_check_an_arbitrary_iteration() {
    let file = "symbolic_byte_updates.osl";
    write_program(
        file,
        r#"pure fn sub(input: bytes, row: int, step: int, row_size: int) -> bytes
    requires row >= 0 && step >= 1 && row + row_size <= input.len()
    ensures result.len() == input.len()
{
    let mut data = input;
    for at in row + step..row + row_size {
        data[at] = (data[at] + data[at - step]).bit_and(255);
    }
    data
}
pure fn average(input: bytes, row: int, step: int, row_size: int, y: int) -> bytes
    requires row >= 0 && step >= 1 && row + row_size <= input.len()
    requires y <= 0 || row > row_size
    ensures result.len() == input.len()
{
    let mut data = input;
    let above = row - row_size - 1;
    for index in 0..row_size {
        let left = if index >= step { data[row + index - step] } else { 0 };
        let up = if y > 0 { data[above + index] } else { 0 };
        let mean = (left + up).shift_right(1);
        data[row + index] = (data[row + index] + mean).bit_and(255);
    }
    data
}
pure fn empty(input: bytes, lo: int, hi: int) -> bytes
    requires lo >= hi
    ensures result == input
{
    let mut data = input;
    for i in lo..hi { data[i] = 0; }
    for i in lo..=hi - 1 { data[i] = 1; }
    data
}
pure fn single(input: bytes, i: int) -> bytes
    requires i == input.len()
    ensures result == input
{
    let mut data = input;
    for j in i..=i { data[j] = 0; }
    data
}
pure fn outside(input: bytes, start: int, end: int) -> bytes
    requires start > 0 && start <= end && end < input.len()
    ensures result[start - 1] == input[start - 1] && result[end] == input[end]
{
    let mut data = input;
    for i in start..end { data[0 + i + 0 - 0] = 17; }
    data
}
pure fn negative(input: bytes) -> bytes
    requires input.len() > 1
    ensures result.len() == input.len()
{
    let mut data = input;
    for i in 1..input.len() { data[0 - i] = 17; }
    data
}
pure fn extra_write(input: bytes)
    requires input.len() >= 2
    requires input[0] == 0
    ensures true
{
    let mut data = input;
    for i in 1..input.len() {
        let byte = { data[0] = 1; 17 };
        data[i] = byte;
    }
    let n = 1.div(1 - data[0]);
}
pure fn temporary(input: bytes)
    ensures true
{
    for at in 0..input.len() {
        let mut copy = input;
        copy[at] = 0;
    }
}
pure fn inclusive(input: bytes, row: int, step: int, row_size: int) -> bytes
    requires row >= 0 && step >= 1 && row + row_size <= input.len()
    ensures result.len() == input.len()
{
    let mut data = input;
    for at in row + step..=row + row_size {
        data[at] = (data[at] + data[at - step]).bit_and(255);
    }
    data
}
pure fn wrong_length(input: bytes) -> bytes
    requires input.len() >= 2
    ensures result.len() == input.len() + 1
{
    let mut data = input;
    for at in 0..input.len() {
        data[at] = 0;
    }
    data
}
pure fn invalid_byte(input: bytes) -> bytes
    requires input.len() >= 2
    ensures result.len() == input.len()
{
    let mut data = input;
    for at in 0..input.len() {
        data[at] = 255 + at;
    }
    data
}
pure fn changes_scalar(input: bytes) -> bytes
    ensures result.len() == input.len()
{
    let mut data = input;
    let mut value = 0;
    for at in 0..input.len() {
        data[at] = { value = 1 - value; value };
    }
    data
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: symbolic_byte_updates "sub""#,
            r#"proved: symbolic_byte_updates "average""#,
            r#"proved: symbolic_byte_updates "empty""#,
            r#"disproved: symbolic_byte_updates "single""#,
            r#"proved: symbolic_byte_updates "outside""#,
            r#"disproved: symbolic_byte_updates "negative""#,
            r#"disproved: symbolic_byte_updates "extra_write""#,
            r#"unknown: symbolic_byte_updates "temporary""#,
            r#"disproved: symbolic_byte_updates "inclusive""#,
            r#"disproved: symbolic_byte_updates "wrong_length""#,
            r#"disproved: symbolic_byte_updates "invalid_byte""#,
            r#"unknown: symbolic_byte_updates "changes_scalar""#,
        ],
        "{report}"
    );
    for reason in [
        "is outside bytes of length",
        "the contract does not hold: ensures result.len() == input.len() + 1",
        "256 is not a byte",
        "a symbolic byte loop must preserve its length and other outer variables",
    ] {
        assert!(report.contains(reason), "missing {reason:?}: {report}");
    }
}

#[test]
fn tuple_bounds_drive_utf8_continuation_loops() {
    let file = "scalars.osl";
    write_program(
        file,
        r#"use std::utf8::{decode, Decoded};
pure fn pair() -> Decoded
    ensures result == Decoded::Scalar(233, 2)
{ decode(b"\xc3\xa9") }
pure fn missing() -> Decoded
    ensures result == Decoded::Incomplete
{ decode(b"\xe2\x82") }
pure fn four() -> Decoded
    ensures result == Decoded::Scalar(128512, 4)
{ decode(b"\xf0\x9f\x98\x80") }
pure fn invalid() -> Decoded
    ensures result == Decoded::Incomplete
{ decode(b"\xed\xa0\x80") }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: scalars "pair""#,
            r#"proved: scalars "missing""#,
            r#"proved: scalars "four""#,
            r#"disproved: scalars "invalid""#,
        ],
        "{report}"
    );
}

#[test]
fn counted_loop_methods_preserve_order_and_inclusion() {
    let file = "counted.osl";
    write_program(
        file,
        r#"pure fn reverse() -> int
    ensures result == 32121
{
    let mut s = 0;
    for i in (1..4).reversed() { s = s * 10 + i; }
    for i in (1..=2).reversed() { s = s * 10 + i; }
    for _ in (3..1).reversed() { return 0; }
    s
}
pure fn steps() -> int
    ensures result == 13513
{
    let mut s = 0;
    for i in (1..=5).step_by(2) { s = s * 10 + i; }
    for i in (1..5).step_by(2) { s = s * 10 + i; }
    s
}
pure fn wrong() -> int
    ensures result == 1
{ for i in (1..4).reversed() { return i; } 0 }
pure fn dynamic(step: int)
    requires step > 0
{ for _ in (1..4).step_by(step) {} }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: counted "reverse""#,
            r#"proved: counted "steps""#,
            r#"disproved: counted "wrong""#,
            r#"unknown: counted "dynamic""#,
        ],
        "{report}"
    );
}

#[test]
fn reverse_byte_search_distinguishes_overlapping_binary_matches() {
    let file = "binary_search.osl";
    write_program(
        file,
        r#"pure fn last() -> bool
    ensures result
{
    b"\xff\0\xff\0\xff".rfind(b"\xff\0\xff") == Some(2)
        && b"\0".rfind(b"\0\0") == None
}
pure fn wrong() -> Option<int>
    ensures result == Some(0)
{ b"\xff\0\xff\0\xff".rfind(b"\xff\0\xff") }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: binary_search "last""#, r#"disproved: binary_search "wrong""#,],
        "{report}"
    );
}

#[test]
fn quoted_csv_fields_reach_the_end_of_the_row() {
    let file = "quoted.osl";
    write_program(
        file,
        r#"use std::csv;
pure fn one() -> bool
    ensures result
{ csv::parse("\"\"").ok().is_some() }
pure fn comma() -> bool
    ensures result
{
    match csv::parse("\"a,b\",c") {
        Ok(rows) => rows.len() == 1 && rows[0].fields == ["a,b", "c"],
        Err(_) => false,
    }
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: quoted "one""#, r#"proved: quoted "comma""#],
        "{report}"
    );
}

#[test]
fn loop_results_follow_the_break_that_exits_each_path() {
    let file = "repeat.osl";
    write_program(
        file,
        r#"pure fn choose(stop: int) -> int
    requires stop >= 0 && stop <= 5
    ensures result == stop + 7
{
    let mut i = 0;
    loop {
        if i == stop { break i + 7; }
        i += 1;
    }
}
pure fn nested(skip: bool) -> int
    ensures result == if skip { 21 } else { 11 }
{
    let mut i = 0;
    loop {
        i += 1;
        if i == 1 && skip { continue; }
        let k = loop { break i * 10; };
        break k + 1;
    }
}
pure fn wrong(x: bool) -> int
    ensures result == 1
{ loop { if x { break 2; } break 1; } }
pure fn over() -> int
    ensures result == 64
{
    let mut i = 0;
    loop { if i == 64 { break i; } i += 1; }
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: repeat "choose""#,
            r#"proved: repeat "nested""#,
            r#"disproved: repeat "wrong""#,
            r#"unknown: repeat "over""#,
        ],
        "{report}"
    );
    assert!(report.contains("more than 64 steps"), "{report}");
    assert!(report.contains("x = true"), "{report}");
}

#[test]
fn while_proofs_need_every_reachable_path_to_finish() {
    let file = "guards.osl";
    write_program(
        file,
        r#"pure fn count(n: int) -> int
    requires n >= 0 && n <= 4
    ensures result == n
{
    let mut i = 0;
    while i < n { i += 1; }
    i
}
pure fn take(v: Option<int>) -> int
    ensures result == v.unwrap_or(0)
{
    let mut next = v;
    let mut n = 0;
    while let Some(x) = next { next = None; n += x; continue; }
    n
}
pure fn wrong(stop: bool) -> int
    ensures result == 0
{
    let mut n = 0;
    while stop { n = 1; break; }
    n
}
pure fn unfinished(again: bool) -> int
    ensures result == 1
{ let mut i = 0; while again && i < 65 { i += 1; } 1 }
pure fn limit() -> int
    ensures result == 64
{ let mut i = 0; while i < 64 { i += 1; } i }
pure fn over() -> int
    ensures result == 65
{ let mut i = 0; while i < 65 { i += 1; } i }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: guards "count""#,
            r#"proved: guards "take""#,
            r#"disproved: guards "wrong""#,
            r#"unknown: guards "unfinished""#,
            r#"proved: guards "limit""#,
            r#"unknown: guards "over""#,
        ],
        "{report}"
    );
    assert_eq!(report.matches("more than 64 steps").count(), 2, "{report}");
    assert!(report.contains("stop = true"), "{report}");
}

#[test]
fn loop_exits_keep_writes_and_target_the_innermost_body() {
    let file = "exits.osl";
    write_program(
        file,
        r#"pure fn nested() -> int
    ensures result == 33
{
    let mut n = 0;
    for _ in 0..3 {
        for i in [1, 2, 3] {
            n += 1;
            if i == 1 { continue; }
            n += 9;
            break;
        }
    }
    n
}
pure fn selected(v: Option<int>) -> int
    ensures result == v.unwrap_or(0) + 2
{
    let mut s = 0;
    for x in [v, Some(2)] {
        let Some(n) = x else { continue; };
        s += n;
    }
    s
}
pure fn wrong(v: Option<int>) -> int
    ensures result == 0
{
    let mut n = 0;
    for x in [v] {
        let Some(_) = x else { n = 1; break; };
        n = 0;
    }
    n
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: exits "nested""#, r#"proved: exits "selected""#, r#"disproved: exits "wrong""#,],
        "{report}"
    );
    assert!(report.contains("v = None"), "{report}");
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
pure fn first_pair(a: List<int>) requires a.len() == 3 ensures true {
    assert(a.enumerate().find(p => p.0 == 0 || a[3] == 0) == Some((0, a[0])));
}
pure fn second_pair(a: List<int>) requires a.len() == 3 ensures true {
    assert(a.enumerate().position(p => if p.0 < 2 { p.0 == 1 } else { a[3] == 0 }) == Some(1));
}
pure fn local(a: List<int>) requires a.len() == 3 ensures true {
    assert(a.enumerate().find(p => p.0 < 3 || a[3] == 0).is_some());
}
pure fn reached(a: List<int>) requires a.len() == 3 ensures true {
    assert(a.enumerate().find(p => p.0 == 1 || a[3] == 0).is_some());
}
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
        "proved: visits \"first_pair\" at visits.osl:29",
        "proved: visits \"second_pair\" at visits.osl:32",
        "proved: visits \"local\" at visits.osl:35",
        "disproved: visits \"reached\" at visits.osl:38",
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
  `prove` needs known integer endpoints for a range loop
unknown: unknown "counted" at unknown.osl:9
  `count` is recursive; give it an `ensures`
unknown: unknown "change" at unknown.osl:23
  it changes a part of a value with `match mut` or `= mut`
unknown: unknown "One::one" at unknown.osl:13
  it is a method of a trait, for every type that implements it
unknown: unknown "call" at unknown.osl:17
  it has a parameter that is not plain data, such as a function, a trait value or a union of errors
unknown: unknown "show" at unknown.osl:20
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
