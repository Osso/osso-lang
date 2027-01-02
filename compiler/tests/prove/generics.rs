use super::{osso, osso_with_timeout, verdicts_without_locations, write_program};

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
    let (report, code) = osso_with_timeout(&["prove", "bounded_growth", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"unknown: generic_growth "bounded_growth""#],
        "{report}"
    );
    assert!(report.contains("it needs more than 16 specializations of `grow`"), "{report}");
}

#[test]
fn direct_mut_self_calls_keep_writes_on_early_return_and_disprove_stale_reads() {
    let file = "mut_self_return.osl";
    write_program(
        file,
        r#"struct Counter {
    value: int,

    pure fn step(mut self, stop: bool) -> int {
        self.value += 2;
        if stop { return self.value + 1; }
        self.value += 4;
        self.value + 1
    }
}
pure fn stepped(seed: int, stop: bool) -> (int, int)
    ensures result == if stop { (seed + 3, seed + 2) } else { (seed + 7, seed + 6) }
{
    let mut counter = Counter { value: seed };
    let returned = counter.step(stop);
    (returned, counter.value)
}
pure fn stale() ensures true {
    let mut counter = Counter { value: 10 };
    counter.step(true);
    assert(counter.value == 10);
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: mut_self_return "stepped""#, r#"disproved: mut_self_return "stale""#],
        "{report}"
    );
    assert!(report.contains("the assertion is false: assert(counter.value == 10)"), "{report}");
}

#[test]
fn direct_mut_self_calls_write_back_nested_fields_without_changing_aliases() {
    let file = "mut_self_fields.osl";
    write_program(
        file,
        r#"struct Counter {
    value: int,

    pure fn bump(mut self) -> int {
        self.value += 1;
        self.value
    }
}
struct Pair {
    counter: Counter,
    tag: int,

    pure fn bump(mut self) -> int {
        self.counter.bump()
    }
}
struct Frame { pair: Pair, spare: int }
pure fn nested(seed: int) ensures true {
    let mut frame = Frame { pair: Pair { counter: Counter { value: seed }, tag: 3 }, spare: 4 };
    let before = frame;
    let returned = frame.pair.bump();
    assert(returned == seed + 1);
    assert(frame.pair.counter.value == seed + 1);
    assert(frame.pair.tag == 3 && frame.spare == 4);
    assert(before.pair.counter.value == seed);
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "nested", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: mut_self_fields "nested""#],
        "{report}"
    );
}

#[test]
fn direct_mut_self_calls_bind_defaults_and_named_args_on_indexed_receivers() {
    let file = "mut_self_items.osl";
    write_program(
        file,
        r#"struct Counter {
    value: int,

    pure fn adjust(mut self, added: int, removed: int = 3) {
        self.value += added - removed;
    }
}
pure fn list_item(seed: int) ensures true {
    let mut items = [Counter { value: 8 }, Counter { value: seed }];
    let before = items;
    items[1].adjust(5);
    assert(items[1].value == seed + 2);
    assert(items[0].value == 8);
    assert(before[1].value == seed);
}
pure fn map_item(seed: int) ensures true {
    let mut items = [1: Counter { value: seed }, 2: Counter { value: 8 }];
    let before = items;
    items[1].adjust(removed: 4, added: 9);
    assert(items[1].value == seed + 5);
    assert(items[2].value == 8);
    assert(before[1].value == seed);
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: mut_self_items "list_item""#, r#"proved: mut_self_items "map_item""#],
        "{report}"
    );
}

#[test]
fn direct_mut_arguments_write_back_distinct_roots_on_each_return() {
    let file = "mut_args_return.osl";
    write_program(
        file,
        r#"pure fn update(mut first: int, mut second: int, stop: bool) -> int {
    first += 2;
    second += first;
    if stop { return first + second; }
    first += 4;
    second += 1;
    first + second
}
pure fn updated(stop: bool) -> (int, int, int)
    ensures result == if stop { (20, 5, 15) } else { (25, 9, 16) }
{
    let mut first = 3;
    let mut second = 10;
    let returned = update(mut first, mut second, stop);
    (returned, first, second)
}
pure fn stale() ensures true {
    let mut first = 3;
    let mut second = 10;
    update(mut first, mut second, true);
    assert(second == 10);
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: mut_args_return "updated""#, r#"disproved: mut_args_return "stale""#],
        "{report}"
    );
    assert!(report.contains("the assertion is false: assert(second == 10)"), "{report}");
}

#[test]
fn direct_mut_self_and_mut_arguments_write_back_named_indexed_places() {
    let file = "mut_args_method.osl";
    write_program(
        file,
        r#"struct Counter {
    value: int,

    pure fn add(mut self, mut listed: int, mut mapped: int) {
        self.value += listed;
        listed += mapped;
        mapped += self.value;
    }
}
pure fn adjusted() ensures true {
    let mut counter = Counter { value: 2 };
    let mut list = [3, 5];
    let mut map = [4: 7, 9: 11];
    counter.add(mapped: mut map[4], listed: mut list[1]);
    assert(counter.value == 7);
    assert(list == [3, 12]);
    assert(map[4] == 14 && map[9] == 11);
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "adjusted", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: mut_args_method "adjusted""#],
        "{report}"
    );
}

#[test]
fn direct_mut_arguments_with_the_same_root_stay_unknown() {
    let file = "mut_args_same_root.osl";
    write_program(
        file,
        r#"pure fn read_after_write(mut left: int, mut right: int) -> int {
    left = 7;
    right += 1;
    right
}
pure fn two_fields() -> int
    ensures result == 5
{
    let mut numbers = (2, 4);
    read_after_write(mut numbers.0, mut numbers.1)
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "two_fields", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"unknown: mut_args_same_root "two_fields""#],
        "{report}"
    );
    assert!(report.contains("two mutable arguments have the same base variable"), "{report}");
}

const CHANGED_BY_CONTRACT: &str = r#"struct Counter {
    count: int,
    limit: int,

    pure fn add(mut self, by: int) -> int
        requires by >= 0 && self.count + by <= self.limit
        ensures self.count <= self.limit && result == self.count
    { self.count += by; self.count }
    pure fn reset(mut self) ensures self.count == 0
    { self.count = 0; }
    pure fn wrong_growth(mut self, by: int) ensures self.count > by
    { self.count += by; }
}
pure fn order(mut a: int, mut b: int) ensures a <= b
{ if a > b { let old = a; a = b; b = old; } }
pure fn push(mut items: List<int>, item: int) ensures items.len() > 0
{ items.push(item); }
pure fn uses(start: int) -> int requires start >= 0 ensures result == 0
{ let mut c = Counter { count: start, limit: start + 5 }; c.add(3); assert(c.count <= c.limit); c.reset(); c.count }
pure fn ordered(x: int, y: int) -> bool ensures result
{ let mut pair = [x, y]; let mut high = y; order(mut pair[0], mut high); pair[0] <= high && pair[1] == y }
pure fn old_copy(items: List<int>) -> int ensures result == items.len()
{ let mut more = items; push(mut more, 1); items.len() }
pure fn wrong_old_value(start: int) -> int ensures result == start
{ let mut c = Counter { count: start, limit: start }; c.reset(); c.count }
pure fn wrong_call(start: int) -> int ensures result >= start
{ let mut c = Counter { count: start, limit: start + 2 }; c.add(3) }
fn main() {}
"#;

#[test]
fn a_contract_speaks_about_the_last_value_of_a_mut_parameter() {
    let file = "changed_by_contract.osl";
    write_program(file, CHANGED_BY_CONTRACT);
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    let verdicts = verdicts_without_locations(&report);
    assert_eq!(verdicts.len(), 10, "{report}");
    for verdict in &verdicts {
        let expected = if verdict.contains("wrong") { "disproved" } else { "proved" };
        assert!(verdict.starts_with(expected), "{verdict}\n{report}");
    }
    assert!(report.contains("self = Counter { count: "), "the value before the call: {report}");
}

#[test]
fn generated_inputs_check_contracts_with_mut_parameters() {
    let file = "generated_mut.osl";
    write_program(file, CHANGED_BY_CONTRACT);
    let (report, code) = osso(&["test", file]);
    assert_eq!(code, 1, "{report}");
    for name in ["Counter::wrong_growth", "wrong_old_value", "wrong_call"] {
        assert!(report.contains(&format!("\"contract of {name}\"")), "{report}");
    }
    assert!(report.contains("7 passed, 3 failed"), "{report}");
}
