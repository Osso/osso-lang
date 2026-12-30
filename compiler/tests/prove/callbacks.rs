use super::{osso, verdicts_without_locations, write_program};

#[test]
fn named_callbacks_use_their_own_parameters() {
    let file = "named.osl";
    write_program(
        file,
        r#"pure fn positive(n: int) -> bool { n > 0 }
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
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: named "choose""#,
            r#"proved: named "any""#,
            r#"disproved: named "wrong""#,
            r#"proved: named "checked""#,
            r#"unknown: named "partial""#,
        ],
        "{report}"
    );
    assert!(report.contains("needed to evaluate the callback"), "{report}");
}

#[test]
fn local_named_callbacks_resolve_by_scope() {
    let file = "local_named_callbacks.osl";
    write_program(
        file,
        r#"pure fn positive(n: int) -> bool { n > 0 }
pure fn negative(n: int) -> bool { n < 0 }
pure fn scoped(xs: List<int>, use_positive: bool) -> bool
    ensures result == if use_positive { xs.all(n => n > 0) } else { xs.all(n => n < 0) }
{
    if use_positive {
        let f = positive;
        xs.all(f)
    } else {
        let f = negative;
        xs.all(f)
    }
}
pure fn present(x: Option<int>) -> bool
    ensures result == x.is_some_and(n => n > 0)
{ let f = positive; x.is_some_and(f) }
pure fn wrong(x: Option<int>) -> bool
    ensures x != Some(123456) || result
{ let f = negative; x.is_some_and(f) }
pure fn assigned(xs: List<int>) -> bool
    ensures result == xs.all(n => n < 0)
{ let mut f = positive; f = negative; xs.all(f) }
pure fn alias(x: Option<int>) -> bool
    ensures result == x.is_some_and(n => n > 0)
{ let f = positive; let callback = f; x.is_some_and(callback) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: local_named_callbacks "scoped""#,
            r#"proved: local_named_callbacks "present""#,
            r#"disproved: local_named_callbacks "wrong""#,
            r#"unknown: local_named_callbacks "assigned""#,
            r#"unknown: local_named_callbacks "alias""#,
        ],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: ensures"), "{report}");
    assert!(report.contains("x = Some(123456)"), "{report}");
}

#[test]
fn stored_closure_callbacks_use_their_definition_scope() {
    let file = "stored_closure_callbacks.osl";
    write_program(
        file,
        r#"pure fn saved(xs: List<int>, k: int) -> bool
    ensures result == xs.all(n => n > k)
{
    let mut cutoff = k;
    let above = (n: int) => n > cutoff;
    cutoff += 1;
    xs.all(above)
}
pure fn no_capture(xs: List<int>) -> bool
    ensures result == xs.any(n => n > 0)
{ let positive = (n: int) => n > 0; xs.any(positive) }
pure fn shadowed(x: Option<int>, shift: int) -> Option<int>
    ensures result == x.map(n => n + shift + shift + 1)
{
    let add = (n: int) => n + shift;
    let shift = shift + 1;
    let shifted = x.map(add);
    let add = (n: int) => n + shift;
    shifted.map(add)
}
pure fn wrong_after_change(x: Option<int>, k: int) -> bool
    requires x == Some(700001) && k == 700000
    ensures result == x.is_some_and(n => n > k + 1)
{
    let mut cutoff = k;
    let above = (n: int) => n > cutoff;
    cutoff += 1;
    x.is_some_and(above)
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: stored_closure_callbacks "saved""#,
            r#"proved: stored_closure_callbacks "no_capture""#,
            r#"proved: stored_closure_callbacks "shadowed""#,
            r#"disproved: stored_closure_callbacks "wrong_after_change""#,
        ],
        "{report}"
    );
    assert!(
        report.contains(
            "the contract does not hold: ensures result == x.is_some_and(n => n > k + 1)"
        ),
        "{report}"
    );
    assert!(report.contains("x = Some(700001)"), "{report}");
}

#[test]
fn direct_closure_calls_restore_the_caller_and_replay_failures() {
    let file = "direct_closure_calls.osl";
    write_program(
        file,
        r#"struct Failed {}
pure fn read(n: int) -> int ! Failed { if n < 0 { Err(Failed {}) } else { Ok(n) } }
pure fn restored(seed: int) -> (int, int)
    ensures result == (seed - 1, seed + 2)
{
    let mut offset = seed;
    let calculate = (left: int, right: int) => offset + left - right;
    offset += 1;
    let value = calculate({
        let before = offset;
        offset += 1;
        before
    }, offset);
    (value, offset)
}
pure fn early_return(n: int) -> int
    ensures result == if n < 0 { 1 } else { n + 1 }
{
    let clamp = (value: int) => {
        if value < 0 { return 0; }
        value
    };
    clamp(n) + 1
}
pure fn fallible(n: int) -> bool
    ensures result == (n >= 0)
{
    let twice = (value: int) => read(value)? * 2;
    twice(n).is_ok()
}
pure fn wrong_snapshot(n: int) -> int
    requires n == 700001
    ensures result == n + 1
{
    let mut saved = n;
    let add_saved = (value: int) => value + saved;
    saved += 1;
    add_saved(0)
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: direct_closure_calls "restored""#,
            r#"proved: direct_closure_calls "early_return""#,
            r#"proved: direct_closure_calls "fallible""#,
            r#"disproved: direct_closure_calls "wrong_snapshot""#,
        ],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: ensures result == n + 1"), "{report}");
    assert!(report.contains("n = 700001"), "{report}");
}

#[test]
fn direct_named_calls_use_their_own_parameters_and_types() {
    let file = "direct_named_calls.osl";
    write_program(
        file,
        r#"pure fn subtract(left: int, right: int) -> int { left - right }
pure fn identity<T>(value: T) -> T { value }
pure fn difference(first: int, second: int) -> int
    ensures result == first - second
{
    let difference = subtract;
    difference(first, second)
}
pure fn specialized(n: int) -> int
    ensures result == n
{
    let copy: fn(int) -> int = identity;
    copy(n)
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: direct_named_calls "difference""#,
            r#"proved: direct_named_calls "specialized""#
        ],
        "{report}"
    );
}

#[test]
fn a_local_function_call_checks_the_named_contract() {
    let file = "bound_contract.osl";
    write_program(
        file,
        r#"pure fn inc(n: int) -> int
    requires n > 0
    ensures result == n + 1
{ n + 1 }
pure fn good(n: int) -> int
    requires n > 0
    ensures result > n
{ let step = inc; step(n) }
pure fn bad() -> int
    ensures result == 1
{ let step = inc; step(0) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: bound_contract "inc""#,
            r#"proved: bound_contract "good""#,
            r#"disproved: bound_contract "bad""#,
        ],
        "{report}"
    );
    assert!(report.contains("with the contracts of: inc"), "{report}");
    assert!(report.contains("the contract does not hold: requires n > 0"), "{report}");
}

#[test]
fn mutable_and_aliased_closure_bindings_are_unknown() {
    let file = "unsupported_closure_calls.osl";
    write_program(
        file,
        r#"pure fn mutable(xs: List<int>) -> bool
    ensures result == xs.any(n => n > 0)
{ let mut positive = (n: int) => n > 0; xs.any(positive) }
pure fn mutable_direct(n: int) -> int
    ensures result == n + 2
{
    let mut next = (value: int) => value + 1;
    next = (value: int) => value + 2;
    next(n)
}
pure fn alias_direct(n: int) -> int
    ensures result == n + 1
{
    let next = (value: int) => value + 1;
    let alias = next;
    alias(n)
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"unknown: unsupported_closure_calls "mutable""#,
            r#"unknown: unsupported_closure_calls "mutable_direct""#,
            r#"unknown: unsupported_closure_calls "alias_direct""#,
        ],
        "{report}"
    );
}
