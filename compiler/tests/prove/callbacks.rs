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
fn literal_list_folds_prove_contracts_with_binary_callbacks() {
    let file = "literal_list_folds.osl";
    write_program(
        file,
        r#"pure fn singleton(n: int) -> List<int>
    ensures result.fold(0, (a, b) => a + b) == n
{ [n] }
pure fn local_literal(n: int) -> int
    ensures result == n + 7
{
    let items = [n, 2];
    items.fold(5, (acc, item) => acc + item)
}
pure fn append_digit(acc: int, digit: int) -> int { acc * 10 + digit }
pure fn left_to_right() -> int
    ensures result == 423
{ [2, 3].fold(4, append_digit) }
pure fn captured_offset(shift: int) -> int
    ensures result == 12 + 2 * shift
{
    let offset = shift;
    let add_shifted = (acc: int, item: int) => acc + item + offset;
    [2, 3].fold(7, add_shifted)
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: literal_list_folds "singleton""#,
            r#"proved: literal_list_folds "local_literal""#,
            r#"proved: literal_list_folds "left_to_right""#,
            r#"proved: literal_list_folds "captured_offset""#,
        ],
        "{report}"
    );
}

#[test]
fn empty_literal_list_fold_returns_start_without_calling_the_callback() {
    let file = "empty_literal_fold.osl";
    write_program(
        file,
        r#"pure fn skip_callback(start: int) -> int
    ensures result == start
{
    let empty: List<int> = [];
    empty.fold(start, (_, _) => panic("empty fold called its callback"))
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: empty_literal_fold "skip_callback""#],
        "{report}"
    );
}

#[test]
fn literal_list_fold_replays_a_panic_in_the_second_callback() {
    let file = "fold_accumulator_panic.osl";
    // Generated inputs cannot reach the seed that makes the second callback panic.
    write_program(
        file,
        r#"pure fn panic_after_first_item(seed: int) -> int
    ensures true
{
    [2, 3].fold(seed, (acc, item) => {
        if item == 3 && acc == 700003 { panic("fold reached the failing accumulator"); }
        acc + item
    })
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"disproved: fold_accumulator_panic "panic_after_first_item""#],
        "{report}"
    );
    assert!(report.contains("fold reached the failing accumulator"), "{report}");
    assert!(report.contains("seed = 700001"), "{report}");
}

#[test]
fn literal_list_fold_replays_a_wrong_order_counterexample() {
    let file = "fold_wrong_order.osl";
    // The false order claim applies only at a seed that generated inputs cannot reach.
    write_program(
        file,
        r#"pure fn reversed_digits(seed: int) -> int
    ensures seed != 700001 || result == (seed * 10 + 3) * 10 + 2
{ [2, 3].fold(seed, (acc, digit) => acc * 10 + digit) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"disproved: fold_wrong_order "reversed_digits""#],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: ensures seed != 700001"), "{report}");
    assert!(report.contains("seed = 700001"), "{report}");
}

#[test]
fn map_and_concat_carry_counts_but_filter_does_not() {
    let file = "transforms.osl";
    write_program(
        file,
        r#"pure fn mapped(a: List<int>) -> int
    requires a.len() == 2
    ensures result == a[0] + a[1] + 2
{ a.map(x => x + 1).fold(0, (s,x) => s + x) }
pure fn merged(a: List<int>) -> int
    requires a.len() == 1
    ensures result == a[0] + 3
{ (a + [1,2]).fold(0, (s,x) => s + x) }
pure fn octets(a: bytes) -> int
    requires a.len() == 1
    ensures result == 256 * a[0] + 255
{ let mut s = 0; for b in a + b"\xff" { s = s * 256 + b; } s }
pure fn filtered(n: int) -> int
    ensures true
{ [1,n].filter(x => x > 0).fold(0, (s,x) => s + x) }
fn main() {}
"#,
    );
    let (report, _) = osso(&["prove", "--all", file]);
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: transforms "mapped""#,
            r#"proved: transforms "merged""#,
            r#"proved: transforms "octets""#,
            r#"unknown: transforms "filtered""#,
        ],
        "{report}"
    );
}

#[test]
fn enumerate_filter_preserves_the_remaining_pairs_and_indices() {
    let file = "filter.osl";
    write_program(
        file,
        r#"pure fn keep(items: List<int>, at: int, i: int)
    ensures true
{
    let result_rows = items.enumerate().filter(pair => pair.0 != at);
    let remove = 0 <= at && at < items.len();
    assert(result_rows.len() == items.len() - if remove { 1 } else { 0 });
    if 0 <= i && i < result_rows.len() {
        let original = if remove && i >= at { i + 1 } else { i };
        assert(result_rows[i] == (original, items[original]));
    }
}

pure fn optional(items: bytes, start: Option<int>)
    ensures true
{
    if let Some(index) = start && 0 <= index && index < items.len() {
        let rows = items.enumerate().filter(pair => index != pair.0);
        assert(rows.len() == items.len() - 1);
        if index < rows.len() {
            assert(rows.get(index) == Some((index + 1, items[index + 1])));
        }
    }
}

pure fn stale(x: int)
    ensures true
{
    let rows = [x, x].enumerate().filter(pair => pair.0 != 0);
    assert(rows[0].0 == 0);
}

pure fn modified(x: int)
    ensures true
{
    let mut rows = [x, x].enumerate();
    rows[1] = (0, x);
    assert(rows.filter(pair => pair.0 != 0).len() == 1);
}

pure fn dependent()
    ensures true
{
    let rows = [0, 1].enumerate().filter(pair => pair.0 != pair.1);
    assert(rows.len() == 1);
}

pure fn again()
    ensures true
{
    let rows = [0, 1].enumerate().filter(pair => pair.0 != 0);
    assert(rows.filter(pair => pair.0 != 0).len() == 0);
}

fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: filter "keep""#,
            r#"proved: filter "optional""#,
            r#"disproved: filter "stale""#,
            r#"disproved: filter "modified""#,
            r#"disproved: filter "dependent""#,
            r#"disproved: filter "again""#,
        ],
        "{report}"
    );
}

#[test]
fn enumerate_filter_loops_need_one_remaining_count() {
    let file = "remaining.osl";
    write_program(
        file,
        r#"pure fn all_but(items: List<int>, at: int) -> int
    requires items.len() == 3
    requires 0 <= at && at < items.len()
    ensures result == 3 - at
{
    let mut total = 0;
    for pair in items.enumerate().filter(p => p.0 != at) { total += pair.0; }
    total
}
pure fn duplicate(x: int) -> int
    ensures result == 2 * x
{ [x,x,x].enumerate().filter(p => p.0 != 1).fold(0, (s,p) => s + p.1) }
pure fn outside(x: int) -> int
    ensures result == 3 * x
{ [x,x,x].enumerate().filter(p => p.0 != -1).fold(0, (s,p) => s + p.1) }
pure fn byte_miss(a: bytes, k: int) -> int
    requires a.len() == 2
    requires k >= 2
    ensures result == 10 * a[0] + 1 + a[1]
{ a.enumerate().filter(p => p.0 != k).fold(0, (s,p) => 10 * s + p.0 + p.1) }
pure fn varying(at: int) -> int
    ensures result == 2 || result == 3
{ [1,1,1].enumerate().filter(p => p.0 != at).fold(0, (s,p) => s + p.1) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: remaining "all_but""#,
            r#"proved: remaining "duplicate""#,
            r#"proved: remaining "outside""#,
            r#"proved: remaining "byte_miss""#,
            r#"unknown: remaining "varying""#,
        ],
        "{report}"
    );
}

#[test]
fn list_search_reads_the_source_at_the_matching_position() {
    let file = "matches.osl";
    write_program(
        file,
        r#"pure fn choose(items: List<int>, target: int) ensures true {
    let rows = items.enumerate();
    if let Some((at, value)) = rows.find(p => p.1 == target) {
        assert(items[at] == value);
        assert(rows.filter(p => p.0 != at).len() == items.len() - 1);
    }
}
pure fn after(items: List<int>, skip: int, target: int) ensures true {
    let rows = items.enumerate().filter(p => p.0 != skip);
    if let Some((at, value)) = rows.find(p => p.1 == target) {
        assert(at != skip && items[at] == value);
    }
}
pure fn selected(items: bytes, target: int) ensures true {
    if let Some((at, value)) = items.enumerate().filter(p => p.1 == target).first() {
        assert(items[at] == value);
    }
}
pure fn zipped(items: List<int>, names: List<str>, target: int) ensures true {
    if let Some(i) = items.zip(names).position(p => p.0 == target) {
        assert(i < names.len() && items[i] == target);
    }
}
pure fn zip_hit() ensures true {
    let rows = [5, 7, 7].zip([10, 20]);
    assert(rows.find(p => p.0 == 7) == Some((7, 20)));
    assert(rows.position(p => p.0 == 7) == Some(1));
}
pure fn present(items: List<int>, at: int) requires 0 <= at && at < items.len() ensures true {
    let rows = items.enumerate();
    assert(rows.find(p => at == p.0) == Some((at, items[at])));
}
pure fn first(items: List<int>, names: List<str>)
    requires !items.is_empty() && !names.is_empty()
    ensures true
{ assert(items.zip(names).position(p => names[0] == p.1) == Some(0)); }
pure fn numbered(items: List<str>, x: str) requires items.contains(x) ensures true {
    assert(items.enumerate().position(p => p.1 == x).is_some());
}
pure fn nested(x: int, y: int) requires x != y ensures true {
    let pairs = [x,y].enumerate();
    assert(pairs.enumerate().position(p => p.1 == (0,x)) == Some(0));
    assert([1,2].zip(pairs).position(p => p.1 == (1,y)) == Some(1));
    assert([x,y].reversed().enumerate().position(p => p.1 == y) == Some(0));
    assert("éλ".chars().enumerate().position(p => p.1 == "λ") == Some(1));
}
pure fn truncated(x: int) ensures true {
    assert([x, x+1].zip([0]).find(p => p.0 == x+1) == None);
}
pure fn branch(a: List<int>, b: List<int>) ensures true {
    let rows = a.zip(b);
    if rows.len() == 2 {
        assert(rows.position(p => p.0 == a[1]) == Some(if a[0] == a[1] { 0 } else { 1 }));
    } else if rows.is_empty() {
        assert(rows.find(p => true) == None);
    }
}
pure fn miss() ensures true {
    assert([42].enumerate().find(p => p.1 == 0).is_some());
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: matches "choose""#,
            r#"proved: matches "after""#,
            r#"proved: matches "selected""#,
            r#"proved: matches "zipped""#,
            r#"proved: matches "zip_hit""#,
            r#"proved: matches "present""#,
            r#"proved: matches "first""#,
            r#"proved: matches "numbered""#,
            r#"proved: matches "nested""#,
            r#"proved: matches "truncated""#,
            r#"proved: matches "branch""#,
            r#"disproved: matches "miss""#,
        ],
        "{report}"
    );
}

#[test]
fn searches_keep_surviving_view_items_after_an_indexed_write() {
    let file = "survivors.osl";
    write_program(
        file,
        r#"pure fn letters() ensures true {
    let mut v = "éλé".chars();
    v[0] = "ø";
    assert(v.position(c => c == "é") == Some(2));
    assert(v.find(c => c == "é") == Some("é"));
}
pure fn reverse() ensures true {
    let mut v = [3,4,3].reversed();
    v[0] = 7;
    assert(v.position(c => c == 3) == Some(2));
    assert(v.find(c => c == 3) == Some(3));
}
pure fn numbered() ensures true {
    let mut v = [1,2,3].enumerate();
    v[0] = (4,7);
    assert(v.position(c => c == (2,3)) == Some(2));
    assert(v.find(c => c == (2,3)) == Some((2,3)));
}
pure fn stale() ensures true {
    let mut v = "éλé".chars();
    v[0] = "ø";
    assert(v.position(c => c == "é") == Some(0));
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: survivors "letters""#,
            r#"proved: survivors "reverse""#,
            r#"proved: survivors "numbered""#,
            r#"disproved: survivors "stale""#,
        ],
        "{report}"
    );
}

#[test]
fn all_and_any_observe_pairs_until_the_first_decisive_item() {
    let file = "truth.osl";
    write_program(
        file,
        r#"pure fn byte_all(a: bytes) requires a.len() == 1 ensures true {
    assert(a.enumerate().all(p => p.0 < 1));
}
pure fn zipped_any(x: int) ensures true {
    assert([x,x+1].zip([3,4]).any(p => p.0 == x+1 && p.1 == 4));
}
pure fn indexed(items: List<int>, at: int) requires 0 <= at && at < items.len() ensures true {
    assert(items.enumerate().any(p => p.0 == at));
}
pure fn no_hit(items: List<int>, at: int) requires at >= items.len() ensures true {
    assert(items.enumerate().all(p => p.0 != at));
}
pure fn early(a: List<int>) requires a.len() == 3 ensures true {
    assert(!a.enumerate().all(p => p.0 != 0 && a[3] == 0));
}
pure fn unbounded(a: List<int>, data: bytes) ensures true {
    assert(a.enumerate().all(p => 0 <= p.0 && p.0 < a.len()));
    assert(a.enumerate().all(p => p.1 == a[p.0]));
    assert(data.enumerate().all(p => p.1 >= 0 && p.1 < 256));
    assert(!a.zip(a).any(p => p.0 != p.1));
}
pure fn nested(a: List<int>, b: List<int>, d: bytes)
    requires !a.is_empty() && !b.is_empty() && a[0] == b[0]
    requires d.len() > 0 && d[0] == 211
    ensures true
{
    assert(a.enumerate().enumerate().all(p => p.0 == p.1.0));
    assert(a.zip(b).enumerate().any(p => p.1.0 == p.1.1));
    assert(d.enumerate().enumerate().any(p => p.0 + p.1.1 == 211));
    assert(a.enumerate().zip(b).any(p => p.0.0 == 0 && p.0.1 == a[0]));
}
pure fn wrong(x: int) ensures true {
    assert([x,x+1].enumerate().all(p => p.1 == x));
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: truth "byte_all""#,
            r#"proved: truth "zipped_any""#,
            r#"proved: truth "indexed""#,
            r#"proved: truth "no_hit""#,
            r#"proved: truth "early""#,
            r#"proved: truth "unbounded""#,
            r#"proved: truth "nested""#,
            r#"disproved: truth "wrong""#,
        ],
        "{report}"
    );
}

#[test]
fn excluding_a_wildcard_protects_slot_reads() {
    let file = "slots.osl";
    write_program(
        file,
        r#"enum Input { Constant(int), Slot(int) }
pure fn no_slot(xs: List<Input>, i: int)
    requires !xs.contains(Input::Slot(-1)) && 0 <= i && i < xs.len()
    ensures true
{
    assert(xs[i] != Input::Slot(-1));
}
pure fn resolve(xs: List<Input>, slots: List<int>) -> List<int>
    requires xs.all(input => match input {
        Input::Constant(_) => true,
        Input::Slot(i) => i >= -1 && i < slots.len(),
    })
    requires !xs.contains(Input::Slot(-1))
    ensures result.len() == xs.len()
{
    xs.map(input => match input { Input::Constant(x) => x, Input::Slot(i) => slots[i] })
}
pure fn wrong(xs: List<Input>) requires !xs.contains(Input::Slot(-1)) ensures true {
    assert(!xs.contains(Input::Slot(0)));
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: slots "no_slot""#, r#"proved: slots "resolve""#, r#"disproved: slots "wrong""#,],
        "{report}"
    );
}

#[test]
fn nested_enumerations_bind_the_current_row_and_column() {
    let file = "rows.osl";
    write_program(
        file,
        r#"pure fn match_same(inputs: List<int>) ensures true {
    assert([inputs].any(row => inputs.enumerate().all(((column, input)) => input == -1 || input == row[column])));
}
pure fn all_same(rows: List<List<int>>) ensures true {
    assert(rows.all(row => row.enumerate().all(((i,x)) => x == row[i])));
}
pure fn no_hit(x: int) requires x != -1 ensures true {
    assert(![[x+1]].any(row => [x].enumerate().all(((column, input)) => input == -1 || input == row[column])));
}
pure fn different(x: int) ensures true {
    assert([[x], [x+1]].all(row => row.enumerate().any(((i,v)) => i == 0 && v == x)));
}
pure fn short(x: int) ensures true {
    assert([[x]].any(row => [x,x].enumerate().all(((i,v)) => row[i] == v)));
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: rows "match_same""#,
            r#"proved: rows "all_same""#,
            r#"proved: rows "no_hit""#,
            r#"disproved: rows "different""#,
            r#"disproved: rows "short""#,
        ],
        "{report}"
    );
}

#[test]
fn slice_counts_follow_checked_bounds_and_clipping() {
    let file = "parts.osl";
    write_program(
        file,
        r#"pure fn pair(a: List<int>) -> int
    requires a.len() >= 3
    ensures result == a[1] + a[2]
{ a.slice(1..=2).fold(0, (s,x) => s + x) }
pure fn tail(a: bytes) -> int
    requires a.len() == 3
    ensures result == a[1] + a[2]
{ let mut s = 0; for b in a.slice(1..) { s += b; } s }
pure fn middle(a: List<int>) -> int
    requires a.len() == 3
    ensures result == a[1]
{ a.take(2).skip(1).fold(0, (s,x) => s + x) }
pure fn clipped() -> int
    ensures result == 1
{ [1].take(170141183460469231731687303715884105728).skip(-1).fold(0, (s,x) => s + x) }
pure fn negative() -> int
    ensures result == 0
{ [1, 2].take(-1).fold(0, (s,x) => s + x) }
pure fn invalid() -> int
    ensures result == 1
{ [1].slice(0..2).fold(0, (s,x) => s + x) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: parts "pair""#,
            r#"proved: parts "tail""#,
            r#"proved: parts "middle""#,
            r#"proved: parts "clipped""#,
            r#"proved: parts "negative""#,
            r#"disproved: parts "invalid""#,
        ],
        "{report}"
    );
}

#[test]
fn resized_sequences_use_the_new_count_only_on_the_changed_path() {
    let file = "resized.osl";
    write_program(
        file,
        r#"pure fn append(xs: List<int>) -> int
    requires xs.len() == 2
    ensures result == xs[0] + xs[1] + 3
{ let mut a = xs; a.push(3); a.fold(0, (s, x) => s + x) }
pure fn pop(xs: List<int>) -> int
    requires xs.len() == 2
    ensures result == xs[0]
{ let mut a = xs; a.pop(); let mut s = 0; for x in a { s += x; } s }
pure fn empty(xs: List<int>) -> int
    requires xs.len() == 0
    ensures result == 4
{ let mut a = xs; a.pop(); a.push(4); a.fold(0, (s, x) => s + x) }
pure fn octets(a: bytes) -> int
    requires a.len() == 1
    ensures result == a[0] + 255
{ let mut d = a; d.push(255); let mut s = 0; for i in 0..d.len() { s += d[i]; } s }
pure fn branch(take: bool) -> int
    ensures true
{ let mut a = [1]; if take { a.push(2); } a.fold(0, (s, x) => s + x) }
pure fn invalid()
    ensures true
{ let mut d = b""; d.push(256); }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: resized "append""#,
            r#"proved: resized "pop""#,
            r#"proved: resized "empty""#,
            r#"proved: resized "octets""#,
            r#"unknown: resized "branch""#,
            r#"disproved: resized "invalid""#,
        ],
        "{report}"
    );
}

#[test]
fn exact_list_length_requirements_bound_ordered_folds() {
    let file = "exact_list_length_folds.osl";
    write_program(
        file,
        r#"pure fn ordered(xs: List<int>) -> int
    requires xs.len() == 2
    ensures result == xs[0] * 10 + xs[1]
{ xs.fold(0, (acc, item) => acc * 10 + item) }
pure fn reversed_equality(xs: List<int>) -> int
    requires 2 == xs.len()
    ensures result == xs[0] * 10 + xs[1]
{ xs.fold(0, (acc, item) => acc * 10 + item) }
pure fn empty(xs: List<int>) -> int
    requires xs.len() == 0
    ensures result == 1
{ xs.fold(1, (_, _) => panic("empty fold called its callback")) }
pure fn after_write(xs: List<int>) -> int
    requires xs.len() == 2
    ensures result == 20 + xs[1]
{
    let mut items = xs;
    items[0] = 2;
    items.fold(0, (acc, item) => acc * 10 + item)
}
pure fn wrong_order(xs: List<int>) -> int
    requires xs.len() == 2
    requires xs[0] == 2 && xs[1] == 3
    ensures result == 32
{ xs.fold(0, (acc, item) => acc * 10 + item) }
pure fn lower_bound(xs: List<int>) -> int
    requires xs.len() >= 2
    ensures true
{ xs.fold(0, (acc, item) => acc + item) }
pure fn after_push(xs: List<int>) -> int
    requires xs.len() == 2
    ensures result == xs[0] * 10 + xs[1]
{
    let mut items = xs;
    items.push(3);
    items.fold(0, (acc, item) => acc * 10 + item)
}
pure fn contradictory(xs: List<int>) -> int
    requires xs.len() == 2
    requires xs.len() == 0
    ensures true
{ xs.fold(0, (acc, item) => acc + item) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: exact_list_length_folds "ordered""#,
            r#"proved: exact_list_length_folds "reversed_equality""#,
            r#"proved: exact_list_length_folds "empty""#,
            r#"proved: exact_list_length_folds "after_write""#,
            r#"disproved: exact_list_length_folds "wrong_order""#,
            r#"unknown: exact_list_length_folds "lower_bound""#,
            r#"disproved: exact_list_length_folds "after_push""#,
            r#"unknown: exact_list_length_folds "contradictory""#,
        ],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: ensures result == 32"), "{report}");
    assert!(report.contains("xs = [2, 3]"), "{report}");
    assert!(report.contains("no input meets `requires`"), "{report}");
}

#[test]
fn list_extrema_respect_type_length_and_dispatch() {
    let file = "exact_list_extrema.osl";
    write_program(
        file,
        r#"pure fn three(xs: List<int>) -> (Option<int>, Option<int>)
    requires xs.len() == 3
    ensures result == (Some(xs[0].min(xs[1]).min(xs[2])), Some(xs[0].max(xs[1]).max(xs[2])))
{ (xs.min(), xs.max()) }
pure fn empty(xs: List<int>) -> bool
    requires xs.len() == 0
    ensures result
{ xs.min().is_none() && xs.max().is_none() }
pure fn wrong_extrema() -> (Option<int>, Option<int>)
    ensures result == (Some(9), Some(-4))
{
    let xs = [2, -4, 9];
    (xs.min(), xs.max())
}
pure fn arbitrary_min(xs: List<int>, index: int) -> Option<int>
    requires 0 <= index && index < xs.len()
    ensures match result {
        Some(minimum) => minimum <= xs[index] && xs.contains(minimum),
        None => false,
    }
{ xs.min() }
pure fn arbitrary_max(xs: List<int>) -> Option<int>
    ensures result.is_some() == (xs.len() > 0)
    ensures match result {
        Some(maximum) => xs.all(item => item <= maximum),
        None => true,
    }
{ xs.max() }
pure fn arbitrary_min_strict_bound(xs: List<int>) -> Option<int>
    requires xs.len() > 0
    ensures match result {
        Some(minimum) => minimum < xs[0],
        None => false,
    }
{ xs.min() }
pure fn exact_num_extrema() -> (Option<num>, Option<num>)
    ensures result == (Some(0.3333333333333333), Some(1 / 3))
{
    let xs: List<num> = [1 / 3, 0.3333333333333333];
    (xs.min(), xs.max())
}
pure fn float_min() -> float
    ensures 1f / result > 0f
{
    let nan = 0f / 0f;
    assert([nan, 2f, -4f, 9f].min().unwrap_or(0f) == -4f);
    [2f, 0f, -0f].min().unwrap_or(-1f)
}
pure fn float_max() -> float
    ensures 1f / result < 0f
{
    let nan = 0f / 0f;
    assert([2f, -4f, 9f, nan].max().unwrap_or(0f).is_nan());
    [-2f, -0f, 0f].max().unwrap_or(1f)
}
pure fn wrong_float_max(marker: int)
    requires marker == 700001
{
    let nan = 0f / 0f;
    let maximum = [2f, -4f, 9f, nan].max();
    assert(maximum.unwrap_or(0f) == 9f);
}
pure fn text_min() -> Option<str>
    ensures result == Some("a")
{ ["z", "a"].min() }
pure fn sorted_integers(xs: List<int>) -> List<int>
    requires xs.len() == 3
    ensures result[0] <= result[1] && result[1] <= result[2]
{ xs.sorted() }
pure fn sorted_without_duplicate() -> List<int>
    ensures result == [1, 2]
{ [2, 1, 2].sorted() }
pure fn sorted_arbitrary_length(xs: List<int>) -> List<int>
    ensures true
{ xs.sorted() }
pure fn sorted_first_zero() -> float
    ensures result == 0f
    ensures 1f / result > 0f
{ [0f, -0f, -1f].sorted()[1] }
struct Shifted {
    value: int,
    pure fn min(self) -> Option<int> { Some(self.value + 1) }
    pure fn max(self) -> Option<int> { Some(self.value - 1) }
}
pure fn custom(value: int) -> (Option<int>, Option<int>)
    ensures result == (Some(value + 1), Some(value - 1))
{
    let shifted = Shifted { value };
    (shifted.min(), shifted.max())
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: exact_list_extrema "three""#,
            r#"proved: exact_list_extrema "empty""#,
            r#"disproved: exact_list_extrema "wrong_extrema""#,
            r#"proved: exact_list_extrema "arbitrary_min""#,
            r#"proved: exact_list_extrema "arbitrary_max""#,
            r#"disproved: exact_list_extrema "arbitrary_min_strict_bound""#,
            r#"proved: exact_list_extrema "exact_num_extrema""#,
            r#"proved: exact_list_extrema "float_min""#,
            r#"proved: exact_list_extrema "float_max""#,
            r#"disproved: exact_list_extrema "wrong_float_max""#,
            r#"proved: exact_list_extrema "text_min""#,
            r#"proved: exact_list_extrema "sorted_integers""#,
            r#"disproved: exact_list_extrema "sorted_without_duplicate""#,
            r#"unknown: exact_list_extrema "sorted_arbitrary_length""#,
            r#"proved: exact_list_extrema "sorted_first_zero""#,
            r#"proved: exact_list_extrema "custom""#,
        ],
        "{report}"
    );
    assert!(
        report.contains("the assertion is false: assert(maximum.unwrap_or(0f) == 9f)"),
        "{report}"
    );
    assert!(report.contains("marker = 700001"), "{report}");
}

#[test]
fn keyed_list_extrema_prove_only_with_known_lengths() {
    let file = "keyed_list_extrema.osl";
    write_program(
        file,
        r#"pure fn squared(item: int) -> int { item * item }
pure fn first_minimum(xs: List<int>) -> Option<int>
    requires xs.len() == 3
    requires xs[0] == 4 && xs[1] == -2 && xs[2] == 2
    ensures result == Some(-2)
{ xs.min_by(squared) }
pure fn first_maximum(reverse: bool) -> Option<int>
    ensures result == if reverse { Some(1) } else { Some(-3) }
{
    let key = (item: int) => if reverse { -(item * item) } else { item * item };
    [1, -3, 3].max_by(key)
}
pure fn checked_key(entry: (int, bool)) -> int {
    let (item, fail) = entry;
    if fail { panic("key callback reached the second item"); }
    item
}
pure fn empty(xs: List<(int, bool)>) -> bool
    requires xs.len() == 0
    ensures result
{ xs.min_by(checked_key).is_none() && xs.max_by(checked_key).is_none() }
pure fn second_callback(marker: int) -> Option<(int, bool)>
    ensures true
{ [(2, false), (3, marker == 700001)].max_by(checked_key) }
pure fn second_callback_control() -> Option<(int, bool)>
    ensures result == Some((3, false))
{ [(2, false), (3, false)].max_by(checked_key) }
pure fn arbitrary_minimum(xs: List<int>) -> Option<int>
    ensures true
{ xs.min_by(squared) }
pure fn arbitrary_maximum(xs: List<int>) -> Option<int>
    ensures true
{ xs.max_by(squared) }
pure fn stable_sort(reverse: bool) -> List<int>
    ensures result == if reverse { [3, -3, -2, 2] } else { [-2, 2, 3, -3] }
{
    let direction = if reverse { -1 } else { 1 };
    let key = (item: int) => direction * item * item;
    [3, -2, -3, 2].sorted_by(key)
}
pure fn reversed_ties() -> List<int>
    ensures result == [2, -2, -3, 3]
{ [3, -2, -3, 2].sorted_by(squared) }
pure fn sort_second_callback(sort_marker: int) -> List<(int, bool)>
    ensures true
{
    let key = checked_key;
    [(2, false), (3, sort_marker == 700002)].sorted_by(key)
}
pure fn arbitrary_sort(xs: List<int>) -> List<int>
    ensures true
{ xs.sorted_by(squared) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: keyed_list_extrema "first_minimum""#,
            r#"proved: keyed_list_extrema "first_maximum""#,
            r#"proved: keyed_list_extrema "empty""#,
            r#"disproved: keyed_list_extrema "second_callback""#,
            r#"proved: keyed_list_extrema "second_callback_control""#,
            r#"unknown: keyed_list_extrema "arbitrary_minimum""#,
            r#"unknown: keyed_list_extrema "arbitrary_maximum""#,
            r#"proved: keyed_list_extrema "stable_sort""#,
            r#"disproved: keyed_list_extrema "reversed_ties""#,
            r#"disproved: keyed_list_extrema "sort_second_callback""#,
            r#"unknown: keyed_list_extrema "arbitrary_sort""#,
        ],
        "{report}"
    );
    assert!(report.contains("key callback reached the second item"), "{report}");
    assert!(report.contains("marker = 700001"), "{report}");
    assert!(report.contains("sort_marker = 700002"), "{report}");
}

#[test]
fn known_length_lists_order_numeric_tuple_keys() {
    let file = "numeric_tuple_keys.osl";
    write_program(
        file,
        r#"pure fn sorted_float_ties() -> (int, int, int, int)
    ensures result == (1, 2, 0, 3)
{
    let nan = 0f / 0f;
    let sorted = [(nan, 3), (0f, 2), (-0f, 1), (nan, 0)].sorted_by(entry => entry);
    (sorted[0].1, sorted[1].1, sorted[2].1, sorted[3].1)
}
pure fn wrong_tuple_maximum(marker: int)
    requires marker == 700001
{
    let nan = 0f / 0f;
    let maximum = [1, 2].max_by(item => (nan, item));
    assert(maximum == Some(1));
}
pure fn text_tuple_key() -> List<(int, str)>
    ensures result == [(1, "a"), (1, "z")]
{ [(1, "z"), (1, "a")].sorted_by(entry => entry) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: numeric_tuple_keys "sorted_float_ties""#,
            r#"disproved: numeric_tuple_keys "wrong_tuple_maximum""#,
            r#"proved: numeric_tuple_keys "text_tuple_key""#,
        ],
        "{report}"
    );
    assert!(report.contains("the assertion is false: assert(maximum == Some(1))"), "{report}");
    assert!(report.contains("marker = 700001"), "{report}");
}

#[test]
fn text_order_does_not_assume_the_solver_alphabet_is_complete() {
    let file = "text_order.osl";
    write_program(
        file,
        r#"pure fn last(x: str) requires x.char_count() == 1 ensures true {
    assert(x <= "𯿿");
}
pure fn beyond() ensures true { assert("a" < "𰀀"); }
pure fn wrong() ensures true { assert("🙂" < "é"); }
fn main() {}"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"unknown: text_order "last""#,
            r#"unknown: text_order "beyond""#,
            r#"disproved: text_order "wrong""#,
        ],
        "{report}"
    );
}

#[test]
fn dynamic_list_fold_is_unknown_even_with_a_true_postcondition() {
    let file = "dynamic_list_fold.osl";
    write_program(
        file,
        r#"pure fn dynamic_sum(items: List<int>) -> int
    ensures true
{ items.fold(0, (acc, item) => acc + item) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"unknown: dynamic_list_fold "dynamic_sum""#],
        "{report}"
    );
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
