use std::process::Command;

use super::{osso, verdicts_without_locations, write_program};

#[test]
fn concrete_callers_prove_identity_without_proving_its_generic_declaration() {
    let file = "generic_identity.osl";
    write_program(
        file,
        r#"pure fn identity<T>(x: T) -> T
    ensures result == x
{ x }
pure fn through_local(n: int) -> int
    ensures result == n
{ let copy: fn(int) -> int = identity; copy(n) }
pure fn at_two_types(n: int, flag: bool) -> (int, bool)
    ensures result == (n, flag)
{ (identity(n), identity(flag)) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: generic_identity "through_local""#,
            r#"proved: generic_identity "at_two_types""#,
            r#"unknown: generic_identity "identity""#,
        ],
        "{report}"
    );
    let dependencies: Vec<_> =
        report.lines().filter_map(|line| line.strip_prefix("  with the contracts of: ")).collect();
    assert_eq!(dependencies, ["identity", "identity"], "{report}");
    assert!(report.contains("  it has type parameters"), "{report}");
}

#[test]
fn a_false_generic_contract_blocks_a_caller_even_when_its_arguments_work() {
    let file = "generic_false_contract.osl";
    write_program(
        file,
        r#"pure fn bad<T>(a: T, b: T) -> T
    ensures result == b
{ a }
pure fn selected(n: int) -> int
    ensures result == n
{ bad(n, n) }
pure fn rejected(n: int) -> int
    requires n == 7
    ensures result == n
{ bad(n, n + 1) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "selected", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"unknown: generic_false_contract "selected""#],
        "{report}"
    );
    assert!(report.contains("it uses the contract of `bad`:"), "{report}");

    let (report, code) = osso(&["prove", "rejected", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"disproved: generic_false_contract "rejected""#],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: ensures result == b"), "{report}");
    assert!(report.contains("n = 7"), "{report}");
}

#[test]
fn replay_disproves_a_concrete_caller_that_violates_generic_requires() {
    let file = "generic_requires.osl";
    write_program(
        file,
        r#"pure fn checked<T>(value: T, allowed: bool) -> T
    requires allowed
    ensures result == value
{ value }
pure fn caller(n: int, allowed: bool) -> int
    ensures result == n
{ let check: fn(int, bool) -> int = checked; check(n, allowed) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "caller", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"disproved: generic_requires "caller""#],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: requires allowed"), "{report}");
    assert!(report.contains("allowed = false"), "{report}");
}

#[test]
fn integer_reflexivity_does_not_prove_float_reflexivity() {
    let file = "generic_equality.osl";
    write_program(
        file,
        r#"pure fn equal<T>(x: T) -> bool
    ensures result
{ x == x }
pure fn mixed(n: int, f: float) -> bool
    ensures result
{ equal(f) && equal(n) }
pure fn integer(n: int) -> bool
    ensures result
{ equal(n) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"unknown: generic_equality "mixed""#,
            r#"proved: generic_equality "integer""#,
            r#"unknown: generic_equality "equal""#,
        ],
        "{report}"
    );
    assert!(
        report.contains("it uses the contract of `equal`: the solver found a possible failure"),
        "{report}"
    );
}

#[test]
fn recursive_specialization_can_settle_on_a_fixed_type() {
    let file = "generic_fixed.osl";
    write_program(
        file,
        r#"pure fn step<T>(x: T, n: int) -> int
    requires n >= 0
    ensures result == 0
{ if n == 0 { 0 } else { step(1, n - 1) } }
pure fn integer(n: int) -> int
    requires n >= 0
    ensures result == 0
{ step(3, n) }
pure fn boolean(n: int) -> int
    requires n >= 0
    ensures result == 0
{ step(true, n) }
fn main() {}
"#,
    );
    for name in ["integer", "boolean"] {
        let (report, code) = osso(&["prove", name, file]);
        assert_eq!(code, 0, "{report}");
    }
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: generic_fixed "integer""#,
            r#"proved: generic_fixed "boolean""#,
            r#"unknown: generic_fixed "step""#,
        ],
        "{report}"
    );
}

#[test]
fn contract_type_parts_count_the_whole_tuple() {
    let file = "generic_parts.osl";
    let tuple = |count| vec!["n"; count].join(", ");
    write_program(
        file,
        &format!(
            r#"pure fn one<T>(x: T) -> int
    ensures result == 1
{{ 1 }}
pure fn fits(n: int) -> int
    ensures result == 1
{{ one(({})) }}
pure fn exceeds(n: int) -> int
    ensures result == 1
{{ one(({})) }}
fn main() {{}}
"#,
            tuple(31),
            tuple(32)
        ),
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: generic_parts "fits""#,
            r#"unknown: generic_parts "exceeds""#,
            r#"unknown: generic_parts "one""#,
        ],
        "{report}"
    );
    assert!(report.contains("the type arguments of `one` exceed 32 type parts"), "{report}");
}

#[test]
fn branching_specializations_return_unknown() {
    let file = "generic_growth.osl";
    // The precondition makes the recursive branch unreachable for valid inputs.
    write_program(
        file,
        r#"pure fn grow<T>(value: T, expand: bool) -> int
    requires !expand
    ensures result == 0
{ if expand { grow([value], false) + grow(Some(value), false) } else { 0 } }
pure fn bounded_growth(n: int) -> int
    ensures result == 0
{ grow(n, false) }
fn main() {}
"#,
    );
    let output = Command::new("timeout")
        .args([
            "--kill-after=1s",
            "15s",
            env!("CARGO_BIN_EXE_osso"),
            "prove",
            "bounded_growth",
            file,
        ])
        .current_dir(env!("CARGO_TARGET_TMPDIR"))
        .output()
        .unwrap();
    let report = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
    assert_eq!(output.status.code(), Some(3), "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"unknown: generic_growth "bounded_growth""#],
        "{report}"
    );
    assert!(report.contains("it needs more than 16 specializations of `grow`"), "{report}");
}
