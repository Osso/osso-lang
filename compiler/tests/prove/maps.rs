use super::{osso, osso_with_timeout, verdicts_without_locations, write_program};

#[test]
fn skipped_list_writes_do_not_exclude_set_count_counterexamples() {
    let file = "set_count_guard.osl";
    for (parameters, setup, observe) in [
        (", xs: List<int>", "", "other.len() >= 0"),
        ("", "let xs = [1, 1];", "xs.all(x => other.len() >= 0)"),
    ] {
        let precondition =
            if parameters.is_empty() { "" } else { "&& xs.len() == 2 && xs[0] == 1 && xs[1] == 1" };
        write_program(
            file,
            &format!(
                r#"pure fn guard(i: int, other: Set<int>{parameters}) requires i >= 0 {precondition} ensures true {{
    {setup}
    let mut old = Set::from(xs);
    old.insert(2);
    if i < 2 {{
        let mut copy = xs;
        copy[i] = 2;
        let mut updated = Set::from(copy);
        updated.insert(3);
    }}
    assert({observe});
    assert(i != 2);
}}
"#
            ),
        );
        let (report, code) = osso(&["prove", "--all", file]);
        assert_eq!(code, 1, "{report}");
        assert!(report.contains("assert(i != 2)"), "{report}");
        assert!(report.contains("i = 2"), "{report}");
    }
}

#[test]
fn set_counts_follow_callbacks_equal_sets_and_conditional_inserts() {
    let file = "set_counts.osl";
    write_program(
        file,
        r#"pure fn duplicate(xs: List<int>) ensures true {
    assert(xs.all(x => Set::from([x, x]).len() == 1));
}
pure fn same(a: Set<int>, b: Set<int>) requires a == b ensures a.len() == b.len() {}
pure fn branch(p: bool, xs: List<int>) ensures true {
    let mut a = Set::from([1]);
    if p { a.insert(2); } else { a.insert(3); }
    assert(xs.all(x => a.len() == 2));
    assert(a.len() == 2);
}
pure fn each(xs: List<Set<int>>) ensures true {
    assert(xs.all(x => x.len() >= 0 && (x.len() == 0) == x.is_empty()));
}
pure fn seed(xs: List<int>, p: bool) requires xs.len() == 1 && xs[0] == 9 ensures true {
    let mut a = Set::from(xs);
    if p { a.insert(2); } else { a.insert(3); }
    assert(a.len() == 2);
}
pure fn wrong(p: bool) ensures true {
    let mut a = Set::from([1]);
    if p { a.insert(1); } else { a.insert(2); }
    assert(a.len() == 2);
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: set_counts "duplicate""#,
            r#"proved: set_counts "same""#,
            r#"proved: set_counts "branch""#,
            r#"proved: set_counts "each""#,
            r#"proved: set_counts "seed""#,
            r#"disproved: set_counts "wrong""#,
        ],
        "{report}"
    );
}

#[test]
fn set_membership_uses_the_input_rows_not_their_count() {
    let file = "known_rows.osl";
    write_program(
        file,
        r#"pure fn lookup(rows: List<List<int>>, row: List<int>) ensures true {
    let known = Set::from(rows);
    assert(known.has(row) == rows.contains(row));
    assert(known.has(row) == rows.any(candidate => candidate == row));
    assert(!known.has(row) == rows.all(candidate => row != candidate));
    assert(known.is_empty() == rows.is_empty());
    assert(Set::from([row, row]).has(row));
}
pure fn empty(known: Set<int>, x: int) requires known.is_empty() ensures true {
    assert(!known.has(x));
}
pure fn absent(known: Set<int>) requires known.has(7) ensures true {
    assert(!known.has(7));
}
pure fn same(x: int, y: int) ensures true {
    let mut known = Set::from([x, y, x]);
    let old = known;
    known.insert(y);
    assert(known == old);
    assert(known == Set::from([y, x]));
    assert((known == Set::from([x])) == (x == y));
}
pure fn duplicates(x: int) ensures true {
    assert(Set::from([x, x]) != Set::from([x]));
}
pure fn nested(items: List<Set<int>>) ensures true { assert(items == items); }
pure fn count(x: int, y: int) ensures true {
    let mut known = Set::from([x,x]);
    known.insert(x);
    assert(known.len() == 1);
    known.insert(y);
    assert(known.len() == (if x == y { 1 } else { 2 }));
    assert(Set::from([x,y,x]).len() == (if x == y { 1 } else { 2 }));
}
pure fn flags(input: Set<bool>, flag: bool) ensures true {
    let mut updated = input;
    let fresh = updated.insert(flag);
    assert(updated.len() <= 2);
    assert(updated.len() == input.len() + (if fresh { 1 } else { 0 }));
}
pure fn wrong(x: int, y: int) ensures true { assert(Set::from([x,y]).len() == 2); }
pure fn unbounded(input: Set<int>, key: int) ensures true {
    assert(input.len() >= 0);
    assert((input.len() == 0) == input.is_empty());
    let mut next = input;
    let fresh = next.insert(key);
    next.insert(key);
    assert(next.len() == input.len() + (if fresh { 1 } else { 0 }));
}
pure fn bound(xs: List<int>) ensures true { assert(Set::from(xs).len() <= xs.len()); }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: known_rows "lookup""#,
            r#"proved: known_rows "empty""#,
            r#"disproved: known_rows "absent""#,
            r#"proved: known_rows "same""#,
            r#"disproved: known_rows "duplicates""#,
            r#"unknown: known_rows "nested""#,
            r#"proved: known_rows "count""#,
            r#"proved: known_rows "flags""#,
            r#"disproved: known_rows "wrong""#,
            r#"proved: known_rows "unbounded""#,
            r#"proved: known_rows "bound""#,
        ],
        "{report}"
    );
}

#[test]
fn extra_set_items_change_equality_only_for_new_members() {
    let file = "set_append.osl";
    write_program(
        file,
        r#"pure fn appended(rows: List<List<int>>, row: List<int>) ensures true {
    let old = Set::from(rows);
    let mut known = old;
    if !known.has(row) { known.insert(row); }
    assert(known == Set::from(rows + [row]));
    assert((Set::from([row] + rows) == old) == old.has(row));
}
pure fn matching(a: Set<int>, b: Set<int>, key: int) requires a == b ensures true {
    assert(a.has(key) == b.has(key));
}
pure fn changed(n: int) ensures true {
    let xs = [n];
    assert(Set::from(xs) == Set::from(xs + [n, n + 1]));
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: set_append "appended""#,
            r#"proved: set_append "matching""#,
            r#"disproved: set_append "changed""#
        ],
        "{report}"
    );
}

#[test]
fn set_insertion_reports_new_members_and_preserves_the_snapshot() {
    let file = "insert_rows.osl";
    write_program(
        file,
        r#"pure fn add(rows: List<List<int>>, row: List<int>, key: List<int>) ensures true {
    let mut known = Set::from(rows);
    let mut next = rows;
    if !known.has(row) {
        known.insert(row);
        next.push(row);
    }
    assert(known.has(key) == next.contains(key));
}
pure fn flag(set: Set<int>, x: int, y: int) ensures true {
    let mut next = set;
    let fresh = next.insert(x);
    assert(fresh == !set.has(x));
    assert(next.has(x) && !next.is_empty());
    assert(next.has(y) == (x == y || set.has(y)));
    assert(!next.insert(x));
}
pure fn twice(sets: List<Set<int>>, i: int, j: int, x: int, y: int)
    requires 0 <= i && i < sets.len() && 0 <= j && j < sets.len()
    ensures true
{
    let mut next = sets;
    next[i].insert(x);
    next[j].insert(x);
    assert(next[i].has(y) == (sets[i].has(y) || x == y));
}
pure fn either(s: Set<int>, flag: bool, x: int, y: int) ensures true {
    let mut t = s;
    t.insert(x);
    if flag { t.insert(x); }
    assert(t.has(y) == (s.has(y) || x == y));
}
pure fn duplicate(x: int) ensures true {
    let mut known = Set::from([x]);
    assert(known.insert(x));
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: insert_rows "add""#,
            r#"proved: insert_rows "flag""#,
            r#"proved: insert_rows "twice""#,
            r#"proved: insert_rows "either""#,
            r#"disproved: insert_rows "duplicate""#,
        ],
        "{report}"
    );
}

#[test]
fn set_removal_reports_old_members_and_preserves_the_snapshot() {
    let file = "set_remove.osl";
    write_program(
        file,
        r#"pure fn flag(input: Set<int>, x: int, y: int) ensures true {
    let mut next = input;
    let removed = next.remove(x);
    assert(removed == input.has(x));
    assert(!next.has(x));
    assert(next.has(y) == (x != y && input.has(y)));
    assert(!next.remove(x));
}
pure fn duplicate(x: int) ensures true {
    let mut known = Set::from([x, x]);
    let old = known;
    let removed = known.remove(x);
    assert(removed);
    assert(known.is_empty());
    assert(known.len() == 0);
    assert(old.has(x) && old.len() == 1);
    let fresh = known.insert(x);
    assert(fresh);
    assert(known.has(x) && known.len() == 1);
}
pure fn wrong_membership(x: int) -> bool
    ensures x != 700000 || result
{
    let mut known = Set::from([x]);
    known.remove(x);
    known.has(x)
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: set_remove "flag""#,
            r#"proved: set_remove "duplicate""#,
            r#"disproved: set_remove "wrong_membership""#,
        ],
        "{report}"
    );
    assert!(
        report.contains("the contract does not hold: ensures x != 700000 || result"),
        "{report}"
    );
    assert!(report.contains("x = 700000"), "{report}");
}

#[test]
fn conditional_snapshot_reads_distinguish_the_selected_items() {
    let file = "chosen_values.osl";
    write_program(
        file,
        r#"pure fn choose(donor: Set<Option<bool>>, flag: bool) requires donor.len() == 2 ensures true {
    let xs = if flag { donor.values() } else { [None, None] };
    if flag { assert(xs[0] != xs[1]); }
}
pure fn two(a: Set<int>, b: Set<int>, flag: bool) requires a.len() == 2 && b.len() == 2 ensures true {
    let xs = if flag { a.values() } else { b.values() };
    assert(xs[0] != xs[1]);
}
pure fn maps(a: Map<int, int>, b: Map<int, int>, flag: bool)
    requires a.len() >= 2 && b.len() >= 2 ensures true {
    let keys = if flag { a.keys() } else { b.keys() };
    assert(keys[0] != keys[1]);
    let mut rows = if flag { a.entries() } else { b.entries() };
    rows.push(rows[0]);
    assert(rows[0].0 != rows[1].0);
    assert(rows[0] == rows[rows.len() - 1]);
}
pure fn guarded(a: Map<int, int>, flag: bool) requires a.len() == 2 ensures true {
    let rows = if flag { a.entries() } else { [(0, 0), (0, 0)] };
    assert((rows[0].0 != rows[1].0) == flag);
}
pure fn appended(a: Map<int, int>, b: Map<int, int>, flag: bool, add: bool)
    requires a.len() >= 2 && b.len() >= 2 ensures true {
    let mut left = a.entries();
    left.push(left[0]);
    let mut rows = if flag { left } else { b.entries() };
    if add { rows.push(rows[0]); }
    assert(rows[0].0 != rows[1].0);
}
pure fn nested(a: Set<int>, b: Set<int>, first: bool, second: bool)
    requires a.len() == 2 && b.len() == 2 ensures true {
    let xs = if first { a.values() } else { b.values() };
    let mut ys = if second { xs } else { a.values() };
    ys.push(0);
    assert(ys[0] != ys[1]);
}
pure fn before(a: Set<int>, b: Set<int>, flag: bool) requires a.len() == 2 && b.len() == 2 ensures true {
    let mut left = a.values();
    let mut right = b.values();
    left.push(0);
    right.push(1);
    let xs = if flag { left } else { right };
    assert(xs[0] != xs[1]);
}
pure fn changed(a: Set<Option<bool>>, flag: bool) requires a.len() == 2 ensures true {
    let mut left = a.values();
    left[1] = left[0];
    let xs = if flag { left } else { a.values() };
    assert(xs[0] != xs[1]);
}
pure fn opposite(donor: Set<Option<bool>>, flag: bool) requires donor.len() == 2 ensures true {
    let xs = if flag { donor.values() } else { [None, None] };
    assert(xs[0] != xs[1]);
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: chosen_values "choose""#,
            r#"proved: chosen_values "two""#,
            r#"proved: chosen_values "maps""#,
            r#"proved: chosen_values "guarded""#,
            r#"proved: chosen_values "appended""#,
            r#"proved: chosen_values "nested""#,
            r#"proved: chosen_values "before""#,
            r#"disproved: chosen_values "changed""#,
            r#"disproved: chosen_values "opposite""#,
        ],
        "{report}"
    );
    assert!(report.contains("flag = true"), "{report}");
    assert!(report.contains("flag = false"), "{report}");
}

#[test]
fn callback_reads_share_position_facts_across_edited_choices() {
    let file = "shared_positions.osl";
    let mut program = String::from(
        "pure fn read(s: Set<int>, xs: List<int>, n: int) -> bool requires s.len() == 2 ensures result {\n    let x0 = if n < 0 { s.values() } else { [3, 4] };\n",
    );
    for i in 0..18 {
        program.push_str(&format!(
            "    let mut a{i} = x{i};\n    a{i}.push(0);\n    let mut b{i} = x{i};\n    b{i}.push(1);\n    let x{} = if n == {i} {{ a{i} }} else {{ b{i} }};\n",
            i + 1
        ));
    }
    program.push_str(
        "    xs.all(i => {\n        if i == 0 { return x18[i] == x18[0]; }\n        true\n    })\n}\n",
    );
    write_program(file, &program);
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert!(report.contains(r#"proved: shared_positions "read""#), "{report}");
}

#[test]
fn conditional_whole_list_comparisons_require_distinct_keys_on_both_branches() {
    let file = "conditional_whole_lists.osl";
    write_program(
        file,
        r#"pure fn values_or_keys(input: Set<int>, map: Map<int, int>, flag: bool) -> bool
    ensures result
{
    let selected = if flag { input.values() } else { map.keys() };
    selected != [1, 1]
}
pure fn entries(left: Map<int, int>, right: Map<int, int>, flag: bool) -> bool
    ensures result
{
    let selected = if flag { left.entries() } else { right.entries() };
    selected != [(1, 2), (1, 3)]
}
pure fn nested(a: Set<int>, b: Set<int>, c: Set<int>, first: bool, second: bool) -> bool
    ensures result
{
    let inner = if first { a.values() } else { b.values() };
    let selected = if second { inner } else { c.values() };
    selected != [1, 1]
}
pure fn reassigned(left: Map<int, int>, right: Map<int, int>, flag: bool, xs: List<int>) -> bool
    requires left.len() == 2 && right.len() == 2 && xs.len() >= 2 && xs[0] == xs[1]
    ensures result
{
    let mut keys = left.keys();
    if flag { keys = right.keys(); }
    keys != xs
}
pure fn pairs(a: Map<int, int>, b: Set<(int, int)>, flag: bool) -> bool
    requires a.is_empty() && b.values() == [(1, 2), (1, 3)]
    ensures result
{
    let selected = if flag { a.entries() } else { b.values() };
    selected != [(1, 2), (1, 3)]
}
pure fn ordinary(input: Set<int>, flag: bool) -> bool
    ensures result
{
    let selected = if flag { input.values() } else { [1, 1] };
    selected != [1, 1]
}
pure fn mutated(input: Set<int>, flag: bool) -> bool
    requires input.values() == [1, 2]
    ensures result
{
    let values = input.values();
    let mut copy = values;
    copy[1] = copy[0];
    let selected = if flag { values } else { copy };
    selected != [1, 1]
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: conditional_whole_lists "values_or_keys""#,
            r#"proved: conditional_whole_lists "entries""#,
            r#"proved: conditional_whole_lists "nested""#,
            r#"proved: conditional_whole_lists "reassigned""#,
            r#"disproved: conditional_whole_lists "pairs""#,
            r#"disproved: conditional_whole_lists "ordinary""#,
            r#"disproved: conditional_whole_lists "mutated""#,
        ],
        "{report}"
    );
}

#[test]
fn conditional_overwrite_uses_snapshot_membership_only_when_selected() {
    let file = "conditional_values.osl";
    write_program(
        file,
        r#"pure fn conditional(donor: Set<str>, key: str, flag: bool, old: str, extra: str)
    requires donor.len() == 1 ensures true
{
    let mut xs = [old];
    if flag { xs.overwrite(0, donor.values()); }
    xs.push(extra);
    assert(xs.contains(key) == ((if flag { donor.has(key) } else { key == old }) || key == extra));
}
pure fn skipped(donor: Set<str>, flag: bool)
    requires donor.len() == 1 && donor.has("new") ensures true
{
    let mut xs = ["old"];
    if flag { xs.overwrite(0, donor.values()); }
    xs.push("extra");
    assert(xs.contains("new"));
}
pure fn singleton(donor: Set<str>, x: str, y: str)
    requires donor.len() == 1 && donor.has(x) && donor.has(y) ensures true
{
    assert(x == y);
}
pure fn duplicates(rows: List<int>) requires rows == [1, 1] ensures true {
    assert(Set::from(rows).len() == 2);
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: conditional_values "conditional""#,
            r#"disproved: conditional_values "skipped""#,
            r#"proved: conditional_values "singleton""#,
            r#"disproved: conditional_values "duplicates""#
        ],
        "{report}"
    );
    assert!(report.contains("flag = false"), "{report}");
}

#[test]
fn membership_uses_overwrite_donors_and_nested_list_filters() {
    let file = "member_sources.osl";
    write_program(
        file,
        r#"pure fn copy(donor: Set<bool>) requires donor.has(true) && !donor.has(false) ensures true {
    let mut xs = [false] + [false];
    xs.overwrite(0, donor.values());
    xs.push(false);
    assert(xs.contains(true));
}
pure fn nested(xs: List<int>, ys: List<int>, key: int) ensures true {
    let keep = xs.filter(x => x >= 0).filter(x => x < 10);
    assert((keep + ys).contains(key) == ((xs.contains(key) && key >= 0 && key < 10) || ys.contains(key)));
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: member_sources "copy""#, r#"proved: member_sources "nested""#],
        "{report}"
    );
}

#[test]
fn conditional_reversal_tracks_membership_of_the_selected_list() {
    let file = "chosen_reverse.osl";
    write_program(
        file,
        r#"pure fn choose(xs: List<int>, ys: List<int>, x: int, flag: bool) -> bool
    ensures result == (if flag { xs.contains(x) } else { ys.contains(x) })
{ (if flag { xs.reversed() } else { ys.reversed() }).contains(x) }
pure fn joined(xs: List<int>, x: int, flag: bool) -> bool
    ensures result == (xs.contains(x) || x == 2)
{
    let r = if flag { xs.reversed() } else { xs };
    (r + [2]).contains(x)
}
pure fn inside(xs: List<int>, flag: bool) -> bool
    ensures result == (flag && xs.contains(7))
{ (if flag { xs.reversed() + [2] } else { [3] }).contains(7) }
pure fn sliced(xs: List<int>, flag: bool) -> bool
    ensures result == (flag && xs.contains(7))
{ (if flag { xs.reversed().slice(0..) + [2] } else { [3] }).contains(7) }
pure fn partial(xs: List<int>) -> bool requires xs == [7, 2] ensures result
{ xs.reversed().slice(0..1).contains(7) }
pure fn wrong(xs: List<int>, x: int, flag: bool) -> bool
    requires xs.contains(x) && x != 2
    ensures result
{ (if flag { xs.reversed() } else { [2] }).contains(x) }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: chosen_reverse "choose""#,
            r#"proved: chosen_reverse "joined""#,
            r#"proved: chosen_reverse "inside""#,
            r#"proved: chosen_reverse "sliced""#,
            r#"disproved: chosen_reverse "partial""#,
            r#"disproved: chosen_reverse "wrong""#,
        ],
        "{report}"
    );
    assert!(report.contains("flag = false"), "{report}");
}

#[test]
fn reversal_preserves_members_and_distinct_counts_until_an_edit() {
    let file = "reversed_members.osl";
    write_program(
        file,
        r#"pure fn add(xs: List<int>, x: int) ensures true {
    assert((xs.reversed() + [2]).contains(x) == (xs.contains(x) || x == 2));
    let rows = (xs + xs).reversed();
    assert(rows.contains(x) == xs.contains(x));
    let mut s = Set::from(rows);
    let n = s.len();
    assert(n == Set::from(xs).len());
    let fresh = s.insert(x);
    assert(s.len() == n + (if fresh { 1 } else { 0 }));
}
pure fn doubled(xs: List<int>, ys: List<int>, x: int) requires xs == ys ensures true {
    let mut s = Set::from(xs + xs);
    let n = s.len();
    let fresh = s.insert(x);
    assert(s.len() == n + (if fresh { 1 } else { 0 }));
    let mut t = Set::from(xs + ys);
    let present = t.remove(x);
    assert(t.len() == n - (if present { 1 } else { 0 }));
}
pure fn keys(m: Map<int, int>) -> int ensures result == m.len() {
    Set::from(m.keys().reversed()).len()
}
pure fn nested(m: Map<int, int>) -> bool requires m.len() == 2 ensures result {
    let rows = m.entries().reversed();
    let n = Set::from(rows).len();
    n != 2 || ![rows].contains([(7, 8), (7, 8)])
}
pure fn edited(xs: List<int>) -> int requires xs == [1, 2] ensures result == 2 {
    let mut r = xs.reversed();
    r[1] = 2;
    Set::from(r).len()
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: reversed_members "add""#,
            r#"proved: reversed_members "doubled""#,
            r#"proved: reversed_members "keys""#,
            r#"proved: reversed_members "nested""#,
            r#"disproved: reversed_members "edited""#,
        ],
        "{report}"
    );
}

#[test]
fn union_counts_allow_overlap_and_repeated_rows() {
    let file = "union_counts.osl";
    write_program(
        file,
        r#"pure fn union(a: Set<int>, b: Set<int>) -> int
    ensures result >= a.len() && result >= b.len()
    ensures result <= a.len() + b.len()
{
    Set::from(a.values() + b.values()).len()
}
pure fn rows(xs: List<int>, ys: List<int>) -> int
    ensures result >= Set::from(xs).len() && result >= Set::from(ys).len()
    ensures result <= Set::from(xs).len() + Set::from(ys).len()
{
    Set::from(xs + ys).len()
}
pure fn twice(xs: List<int>) -> int ensures result == Set::from(xs).len() {
    Set::from(xs + xs).len()
}
pure fn equal(xs: List<int>, ys: List<int>) -> int requires xs == ys ensures result == Set::from(xs).len() {
    Set::from(xs + ys).len()
}
pure fn disjoint(xs: List<int>, ys: List<int>) -> int
    requires xs == [1] && [2] == ys ensures result == 2
{ Set::from(xs + ys).len() }
pure fn zipped(xs: List<int>, ys: List<int>) -> int
    requires xs == [1] && ys == [2] ensures result == 2
{
    let pairs = xs.zip(xs) + ys.zip(ys);
    let rows = pairs.reversed();
    assert(Set::from(rows).len() == 2);
    assert([rows].contains([(2, 2), (1, 1)]));
    let nested = (pairs.reversed() + ys.zip(ys)).reversed();
    assert(Set::from(nested).len() == 2);
    assert([nested].contains([(2, 2), (1, 1), (2, 2)]));
    Set::from(pairs).len()
}
pure fn repeated_pairs(xs: List<int>) -> int
    requires xs == [7, 7, 8] ensures result == 2
{ Set::from(xs.zip(xs)).len() }
pure fn edited_pairs(xs: List<int>) requires xs == [7, 7, 8] ensures true {
    let mut rows = xs.zip(xs).reversed();
    assert(Set::from(rows).len() == 2);
    assert(![rows].contains([(7, 7), (7, 7), (8, 8)]));
    rows[0] = (7, 7);
    assert(Set::from(rows).len() == 1);
    assert(Set::from(xs.enumerate()).len() == 3);
}
pure fn doubled(xs: List<int>, ys: List<int>) -> int
    requires xs + xs == ys ensures result == Set::from(xs).len() && result == Set::from(ys).len()
{ Set::from((xs + xs) + ys).len() }
pure fn triple(xs: List<int>, ys: List<int>, zs: List<int>) -> int
    ensures result >= Set::from(xs).len()
    ensures result <= Set::from(xs).len() + Set::from(ys).len() + Set::from(zs).len()
{
    Set::from(xs + ys + zs).len()
}
pure fn overlap(a: Set<int>, b: Set<int>) -> int ensures result == a.len() + b.len() {
    Set::from(a.values() + b.values()).len()
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: union_counts "union""#,
            r#"proved: union_counts "rows""#,
            r#"proved: union_counts "twice""#,
            r#"proved: union_counts "equal""#,
            r#"proved: union_counts "disjoint""#,
            r#"proved: union_counts "zipped""#,
            r#"proved: union_counts "repeated_pairs""#,
            r#"proved: union_counts "edited_pairs""#,
            r#"proved: union_counts "doubled""#,
            r#"proved: union_counts "triple""#,
            r#"disproved: union_counts "overlap""#,
        ],
        "{report}"
    );
}

#[test]
fn intersection_bounds_require_distinct_rows_and_positive_membership() {
    let file = "intersection.osl";
    write_program(
        file,
        r#"pure fn common(a: Set<int>, b: Set<int>) -> int
    ensures result <= a.len() && result <= b.len()
{
    Set::from(a.values().filter(x => b.has(x))).len()
}
pure fn matches(a: Set<int>, b: List<int>) -> int
    ensures result <= b.len() && result <= Set::from(b).len()
{
    a.values().filter(x => b.contains(x)).len()
}
pure fn outside(a: Set<int>, b: Set<int>) -> int
    requires !a.is_empty() && b.is_empty() ensures result <= b.len()
{
    a.values().filter(x => !b.has(x)).len()
}
pure fn repeats(a: List<int>, b: Set<int>) -> int
    requires a == [1,1] && b.len() == 1 && b.has(1) ensures result <= b.len()
{
    a.filter(x => b.has(x)).len()
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: intersection "common""#,
            r#"proved: intersection "matches""#,
            r#"disproved: intersection "outside""#,
            r#"disproved: intersection "repeats""#,
        ],
        "{report}"
    );
}

#[test]
fn set_membership_survives_filtered_and_shared_concatenations() {
    let file = "nested_sets.osl";
    let mut program = String::from(
        r#"pure fn either(a: Set<int>, b: Set<int>, c: Set<int>, key: int) -> Set<int>
    ensures result.has(key) == ((a.has(key) && b.has(key)) || c.has(key))
{
    Set::from(a.values().filter(x => b.has(x)) + c.values())
}
pure fn captured(a: Set<int>, b: Set<int>, c: Set<int>, key: int) ensures true {
    let union = Set::from(b.values() + c.values());
    let included = Set::from(a.values().filter(x => union.has(x)));
    let excluded = Set::from(a.values().filter(x => !union.has(x)));
    assert(included.has(key) == (a.has(key) && (b.has(key) || c.has(key))));
    assert(excluded.has(key) == (a.has(key) && !b.has(key) && !c.has(key)));
}
pure fn appended(a: Set<int>, b: Set<int>, key: int, x: int) ensures true {
    let mut union = a.values() + b.values();
    union.push(x);
    assert(union.contains(key) == (a.has(key) || b.has(key) || key == x));
    let mut overlap = a.values().filter(y => b.has(y));
    overlap.push(x);
    assert(overlap.contains(key) == ((a.has(key) && b.has(key)) || key == x));
}
pure fn shared(a: Set<int>, key: int) ensures true {
    let x0 = a.values();
"#,
    );
    for i in 0..16 {
        program.push_str(&format!("    let x{} = x{i} + x{i};\n", i + 1));
    }
    program.push_str("    assert(Set::from(x16).has(key) == a.has(key));\n    assert(Set::from(x16).len() == a.len());\n}\n");
    write_program(file, &program);
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: nested_sets "either""#,
            r#"proved: nested_sets "captured""#,
            r#"proved: nested_sets "appended""#,
            r#"proved: nested_sets "shared""#
        ],
        "{report}"
    );
}

#[test]
fn literal_set_snapshots_keep_first_insertion_order_through_list_edits() {
    let file = "set_order.osl";
    write_program(
        file,
        r#"pure fn ordered() ensures true {
    let input = [3, 01, 3, 2, 1];
    let mut values = Set::from(input).values();
    let rebuilt = Set::from(values).values();
    assert(rebuilt[0] == 3 && rebuilt[1] == 1 && rebuilt[2] == 2);
    assert(values == [3, 1, 2]);
    assert(input.len() == 5);
    values.overwrite(0, [4]);
    assert(Set::from(values).len() == 3);
    assert(values.pop() == Some(2));
    assert(Set::from(values).len() == 2);
    assert(Set::from(["b", "a", "b"]).values() == ["b", "a"]);
}
pure fn wrong() ensures true {
    let values = Set::from([3, 1, 3]).values();
    assert(values[0] == 1);
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: set_order "ordered""#, r#"disproved: set_order "wrong""#],
        "{report}"
    );
    assert!(report.contains("values = [3, 1]"), "{report}");
}

#[test]
fn set_values_snapshots_are_independent() {
    let file = "set_values.osl";
    write_program(
        file,
        r#"pure fn snapshot(input: Set<int>, removed: int, key: int)
    requires input.has(removed)
    ensures true
{
    let mut set = input;
    let before = set.values();
    assert(before.len() == set.len());
    assert(before.contains(key) == set.has(key));

    set.remove(removed);
    let after = set.values();
    assert(after.len() == set.len());
    assert(after.contains(key) == set.has(key));
    assert(before.len() == input.len());
    assert(before.contains(key) == input.has(key));
}
pure fn whole(input: Set<int>, key: int) -> bool
    ensures result
{ input.values() != [key, key] }
pure fn copied(input: Set<int>) -> bool
    requires input.values() == [1, 2]
    ensures result
{
    let mut values = input.values();
    values[1] = values[0];
    values != [1, 1]
}
pure fn edit(input: Set<int>, i: int, j: int, key: int)
    requires 0 <= i && i < input.len() && 0 <= j && j < input.len() && i != j
    ensures true
{
    let values = input.values();
    assert(values[i] != values[j]);
    let mut copy = values;
    copy.push(key);
    assert(Set::from(copy).has(values[i]));
}
pure fn append() ensures true {
    let mut values = Set::from([1, 2]).values();
    values.push(3);
    assert(Set::from(values).has(2));
}
pure fn wrong_after_write(x: int) requires x == 700000 ensures true {
    let set = Set::from([x, x]);
    let mut list = set.values();
    list[0] = x + 1;
    assert(set.has(x + 1));
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: set_values "snapshot""#,
            r#"proved: set_values "whole""#,
            r#"disproved: set_values "copied""#,
            r#"proved: set_values "edit""#,
            r#"proved: set_values "append""#,
            r#"disproved: set_values "wrong_after_write""#
        ],
        "{report}"
    );
    assert!(report.contains("assert(set.has(x + 1))"), "{report}");
    assert!(report.contains("x = 700000"), "{report}");
}

#[test]
fn overwritten_struct_fields_keep_set_snapshots() {
    let file = "bucket.osl";
    write_program(
        file,
        r#"struct Bucket { slots: List<Set<int>> }
pure fn nested(base: Set<int>, i: int, j: int)
    requires !base.has(8) && 0 <= i && i < 2 && 0 <= j && j < 2
    ensures true
{
    let mut rows = [Bucket { slots: [base, base, base] }];
    rows[0].slots[i].insert(7);
    rows[0].slots[2] = Set::from([8]);
    assert(!rows[0].slots[j].has(8));
}
pure fn stale(x: int) ensures true {
    let mut bucket = Bucket { slots: [Set::from([x])] };
    bucket.slots[0] = Set::from([]);
    assert(bucket.slots[0].has(x));
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: bucket "nested""#, r#"disproved: bucket "stale""#,],
        "{report}"
    );
}

#[test]
fn projected_row_keys_follow_the_captured_values() {
    let file = "row_keys.osl";
    write_program(
        file,
        r#"pure fn lookup(rows: List<List<int>>, source: List<int>, shift: int) -> bool
    ensures result == rows.contains(source.map(y => y + shift))
{
    Set::from(rows).has(source.map(x => x + shift))
}
pure fn by_column(rows: List<List<int>>, xs: List<int>, d: int) -> bool
    ensures result == rows.any(row => row.len() == xs.len()
        && xs.enumerate().all(((i, x)) => x + d == row[i]))
{
    Set::from(rows).has(xs.map(x => x + d))
}
pure fn shorter(x: int) ensures true {
    assert(Set::from([[x,x]]).has([x].map(y => y)));
}
pure fn branches(rows: List<List<int>>, xs: List<int>, d: int, flag: bool) ensures true {
    let set = Set::from(rows);
    let key = if flag { xs.map(x => x + d) } else { xs.map(x => x - d) };
    if flag {
        assert(set.has(key) == rows.contains(xs.map(y => y + d)));
    }
}
pure fn changed(x: int) ensures true {
    let source = [x];
    let mut shift = 1;
    let first = source.map(x => x + shift);
    shift = 2;
    assert(first == source.map(y => y + shift));
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: row_keys "lookup""#,
            r#"proved: row_keys "by_column""#,
            r#"disproved: row_keys "shorter""#,
            r#"proved: row_keys "branches""#,
            r#"disproved: row_keys "changed""#,
        ],
        "{report}"
    );
}

#[test]
fn nested_map_updates_retain_the_first_projected_bucket() {
    let file = "two_rows.osl";
    write_program(
        file,
        r#"pure fn append(mut indexes: Map<List<int>, Map<List<int>, List<int>>>, columns: List<int>, row: List<int>, number: int) {
    let key = columns.map(i => row[i]);
    if !indexes[columns].has(key) { indexes[columns][key] = []; }
    indexes[columns][key].push(number);
}
pure fn both(a: List<int>, b: List<int>, columns: List<int>)
    requires columns.all(i => i >= 0 && i < a.len() && i < b.len())
    ensures true
{
    let mut indexes: Map<List<int>, Map<List<int>, List<int>>> = [columns: [:]];
    append(mut indexes, columns, a, 0);
    append(mut indexes, columns, b, 1);
    let first = columns.map(i => a[i]);
    let second = columns.map(i => b[i]);
    assert(indexes[columns][first].first() == Some(0));
    assert(indexes[columns][second].last() == Some(1));
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(verdicts_without_locations(&report), [r#"proved: two_rows "both""#]);
}

#[test]
fn projected_map_keys_select_the_updated_bucket() {
    let file = "index_rows.osl";
    write_program(
        file,
        r#"pure fn note(indexes: Map<List<int>, Map<List<int>, List<int>>>, columns: List<int>, row: List<int>, number: int) -> Map<List<int>, Map<List<int>, List<int>>>
    requires indexes.has(columns)
    requires columns.all(i => i >= 0 && i < row.len())
    ensures result[columns][columns.map(i => row[i])].last() == Some(number)
{
    let mut next = indexes;
    let key = columns.map(column => row[column]);
    if !next[columns].has(key) { next[columns][key] = []; }
    next[columns][key].push(number);
    next
}
pure fn changed(xs: List<int>, value: int) requires !xs.is_empty() ensures true {
    let key = xs.map(x => 0);
    let mut updated = xs;
    updated[0] = updated[0] + 1;
    let projected = updated.map(x => 0);
    let mut m = [key: value];
    assert(m.has(projected));
    assert(m.get(projected) == Some(value));
    m.insert(projected, 3);
    assert(m.len() == 1 && m[key] == 3);
    m.remove(projected);
    assert(m.is_empty());
}
pure fn longer(x: int) ensures true {
    let index = [[x].map(i => 0): 1];
    assert(index.has([x,x].map(i => 0)));
}
pure fn wrong(x: int) ensures true {
    let columns = [x];
    let index = [columns.map(i => i): 1];
    assert(index.has(columns.map(i => i + 1)));
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: index_rows "note""#,
            r#"proved: index_rows "changed""#,
            r#"disproved: index_rows "longer""#,
            r#"disproved: index_rows "wrong""#,
        ],
        "{report}"
    );
}

#[test]
fn grouping_a_row_changes_only_its_key() {
    let file = "map_group_rows.osl";
    write_program(
        file,
        r#"pure fn group_row(input: Map<str, List<int>>, key: str, other: str, row: int) -> Map<str, List<int>>
    ensures other == key || input.get(other) == result.get(other)
    ensures result[key].last() == Some(row)
{
    let mut groups = input;
    if !groups.has(key) { groups.insert(key, []); }
    groups[key].push(row);
    groups
}

pure fn wrong_preservation(input: Map<str, List<int>>, key: str, other: str) -> Map<str, List<int>>
    requires input.len() == 0
    requires key == "group" && other == key
    ensures input.get(other) == result.get(other)
{
    let mut groups = input;
    groups.insert(key, []);
    groups[key].push(7);
    groups
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: map_group_rows "group_row""#,
            r#"disproved: map_group_rows "wrong_preservation""#
        ],
        "{report}"
    );
    assert!(
        report
            .contains("the contract does not hold: ensures input.get(other) == result.get(other)"),
        "{report}"
    );
}

#[test]
fn hidden_runtime_values_are_not_singleton_keys() {
    let file = "opaque_keys.osl";
    write_program(
        file,
        r#"use std::hash::Hasher;
struct Key { object: Hasher }
pure fn count(m: Map<Hasher, int>) -> int ensures result <= 1 { m.len() }
pure fn nested(m: Map<Key, int>) -> int ensures result <= 1 { m.len() }
fn main() {
    let left = Hasher::sha256();
    let right = Hasher::sha256();
    print(Map::from([(left, 1), (right, 2)]).len());
    print(Map::from([(Key { object: left }, 1), (Key { object: right }, 2)]).len());
}
"#,
    );
    let (output, code) = osso(&["run", file]);
    assert_eq!((output.as_str(), code), ("2\n2\n", 0));
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"unknown: opaque_keys "count""#, r#"unknown: opaque_keys "nested""#,]
    );
}

#[test]
fn finite_keys_bound_map_and_set_sizes() {
    let file = "finite_keys.osl";
    write_program(
        file,
        r#"enum Flag { None, Value(bool) }
pure fn flags(m: Map<bool, int>) -> int ensures result <= 2 { m.len() }
pure fn pairs(m: Map<(Flag, Flag), str>) -> int ensures result <= 9 { m.len() }
pure fn impossible(m: Map<bool, int>) requires m.len() == 3 ensures false {}
pure fn wrong(m: Map<bool, int>) -> int ensures result <= 1 { m.len() }
pure fn repeats(xs: List<bool>) -> int ensures result <= 2 { xs.len() }
pure fn options(s: Set<Option<bool>>) -> int ensures result <= 3 { s.len() }
pure fn bits(s: Set<(bool, bool)>) -> int ensures result <= 4 { s.len() }
pure fn too_small(s: Set<Option<bool>>) -> int ensures result < 3 { s.len() }
pure fn nibble(s: Set<(bool, bool, bool, bool)>) -> int ensures result < 16 { s.len() }
pure fn formed(rows: List<Option<bool>>) -> int ensures result <= 3 { Set::from(rows).len() }
pure fn each(groups: List<List<Option<bool>>>) ensures true {
    assert(groups.all(rows => Set::from(rows).len() <= 3));
}
pure fn repeated(rows: List<Option<bool>>) requires rows.len() > 3 ensures true {
    assert(rows.len() <= Set::from(rows).len());
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("no input meets `requires`"), "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: finite_keys "flags""#,
            r#"proved: finite_keys "pairs""#,
            r#"unknown: finite_keys "impossible""#,
            r#"disproved: finite_keys "wrong""#,
            r#"disproved: finite_keys "repeats""#,
            r#"proved: finite_keys "options""#,
            r#"proved: finite_keys "bits""#,
            r#"disproved: finite_keys "too_small""#,
            r#"disproved: finite_keys "nibble""#,
            r#"proved: finite_keys "formed""#,
            r#"proved: finite_keys "each""#,
            r#"disproved: finite_keys "repeated""#,
        ]
    );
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

pure fn whole_entries(m: Map<int, int>) -> bool
    requires m.len() == 2
    ensures result
{ m.entries() != [(1, 2), (1, 3)] }

pure fn count_from_map(m: Map<int, int>, keys: List<int>) -> bool
    requires m.len() == 2 && keys.len() >= 2 && keys[0] == keys[1]
    ensures result
{ m.keys() != keys }

pure fn count_from_snapshot(m: Map<int, int>, keys: List<int>) -> bool
    requires keys.len() >= 2 && keys[0] == keys[1]
    ensures result
{
    let snapshot = m.keys();
    if snapshot.len() == 2 { keys != snapshot } else { true }
}

pure fn changed_keys(m: Map<int, int>) -> bool
    requires m.entries() == [(1, 2), (2, 3)]
    ensures result
{
    let mut keys = m.keys();
    keys[1] = keys[0];
    keys != [1, 1]
}

pure fn whole_keys(m: Map<int, int>, key: int) -> bool
    ensures result
{ [key, key] != m.keys() }

pure fn impossible(m: Map<int, int>) -> bool
    requires m.entries() == [(1, 2), (1, 3)]
    ensures result
{ true }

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
        r#"proved: map_key_uniqueness "whole_entries" at "#,
        r#"proved: map_key_uniqueness "whole_keys" at "#,
        r#"proved: map_key_uniqueness "count_from_map" at "#,
        r#"proved: map_key_uniqueness "count_from_snapshot" at "#,
        r#"disproved: map_key_uniqueness "changed_keys" at "#,
        r#"unknown: map_key_uniqueness "impossible" at "#,
        r#"disproved: map_key_uniqueness "repeated_values" at "#,
        r#"disproved: map_key_uniqueness "repeated_pairs" at "#,
    ] {
        assert!(report.lines().any(|line| line.starts_with(verdict)), "{report}");
    }
}

#[test]
fn set_counts_preserve_map_key_and_entry_snapshot_lengths() {
    let file = "map_snapshot_counts.osl";
    write_program(
        file,
        r#"pure fn keys_count(m: Map<int, int>) -> int
    ensures result == m.len()
{ Set::from(m.keys()).len() }

pure fn entries_count(m: Map<int, int>) -> int
    ensures result == m.len()
{ Set::from(m.entries()).len() }

pure fn nested(m: Map<int, int>) -> bool requires m.len() == 2 ensures result {
    let rows = m.entries();
    let n = Set::from(rows).len();
    n != 2 || ![rows].contains([(7, 8), (7, 8)])
}

pure fn chosen_keys_count(m: Map<int, int>, n: Map<int, int>, flag: bool) -> int
    ensures result == (if flag { m.len() } else { n.len() })
{ Set::from(if flag { m.keys() } else { n.keys() }).len() }

pure fn duplicate_values() -> int ensures result == 2 {
    Set::from([1: 7, 2: 7].values()).len()
}

pure fn duplicate_key_write() -> int ensures result == 2 {
    let mut keys = [1: 10, 2: 20].keys();
    keys[1] = 1;
    Set::from(keys).len()
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: map_snapshot_counts "keys_count""#,
            r#"proved: map_snapshot_counts "entries_count""#,
            r#"proved: map_snapshot_counts "nested""#,
            r#"proved: map_snapshot_counts "chosen_keys_count""#,
            r#"disproved: map_snapshot_counts "duplicate_values""#,
            r#"disproved: map_snapshot_counts "duplicate_key_write""#,
        ],
        "{report}"
    );
}

#[test]
fn whole_entry_comparisons_check_up_to_64_keys() {
    let file = "whole_entries.osl";
    let mut source = String::new();
    for n in [64, 65] {
        let rows = (0..n).map(|i| format!("({}, {i})", i % (n - 1))).collect::<Vec<_>>();
        source.push_str(&format!(
            "pure fn at{n}(m: Map<int, int>) -> bool ensures result {{ m.entries() != [{}] }}\n",
            rows.join(", ")
        ));
    }
    write_program(file, &source);
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: whole_entries "at64""#, r#"unknown: whole_entries "at65""#],
        "{report}"
    );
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
        r#"pure fn repeated(pairs: List<(int, int)>) -> int
    requires pairs == [(700000, 1), (700000, 2)]
    ensures result == 2
{ Map::from(pairs).len() }

pure fn distinct(pairs: List<(int, int)>) -> int
    requires pairs == [(700000, 1), (700001, 2)]
    ensures result == 2
{ Map::from(pairs).len() }

pure fn local_pairs(x: int) -> List<int>
    ensures result == [x, 9]
{
    let pairs = [(2, 1), (1, 9), (2, x)];
    Map::from(pairs).values()
}

pure fn reversed_equality(pairs: List<(int, int)>, x: int) -> List<int>
    requires [(2, 1), (1, 9), (2, x)] == pairs
    ensures result == [x, 9]
{ Map::from(pairs).values() }

pure fn stale_pairs_after_write() -> List<int>
    ensures result == [3, 9]
{
    let pairs = [(2, 1), (1, 9), (2, 3)];
    let mut copied = pairs;
    copied[2] = (2, 7);
    Map::from(copied).values()
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"disproved: map_pairs "repeated""#,
            r#"proved: map_pairs "distinct""#,
            r#"proved: map_pairs "local_pairs""#,
            r#"proved: map_pairs "reversed_equality""#,
            r#"disproved: map_pairs "stale_pairs_after_write""#,
        ],
        "{report}"
    );
    assert!(report.contains("pairs = [(700000, 1), (700000, 2)]"), "{report}");
}

#[test]
fn rebuilding_map_entries_with_new_values_preserves_size_and_keys() {
    let file = "map_entry_counts.osl";
    write_program(
        file,
        r#"pure fn counts(starts: Map<int, List<int>>) -> Map<int, int>
    ensures result.len() == starts.len()
    ensures result.keys() == starts.keys()
{ Map::from(starts.entries().map(((document, found)) => (document, found.len()))) }

pure fn constant_key(starts: Map<int, int>) -> Map<int, int>
    requires starts.entries() == [(700000, 1), (700001, 2)]
    ensures result.len() == starts.len()
{ Map::from(starts.entries().map(((_, value)) => (0, value))) }

pure fn duplicate_values_as_keys(starts: Map<int, int>) -> Map<int, int>
    requires starts.entries() == [(700002, 8), (700003, 8)]
    ensures result.len() == starts.len()
{ Map::from(starts.entries().map(((key, value)) => (value, key))) }

pure fn project_tuple_key(starts: Map<(int, int), int>) -> Map<int, int>
    requires starts.entries() == [((700004, 1), 8), ((700004, 2), 9)]
    ensures result.len() == starts.len()
{ Map::from(starts.entries().map(((key, value)) => (key.0, value))) }
"#,
    );
    let (report, code) = osso_with_timeout(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: map_entry_counts "counts""#,
            r#"disproved: map_entry_counts "constant_key""#,
            r#"disproved: map_entry_counts "duplicate_values_as_keys""#,
            r#"disproved: map_entry_counts "project_tuple_key""#,
        ],
        "{report}"
    );
    let failure = "the contract does not hold: ensures result.len() == starts.len()";
    assert_eq!(report.matches(failure).count(), 3, "{report}");
    for witness in [
        "starts = [700000: 1, 700001: 2]",
        "starts = [700002: 8, 700003: 8]",
        "starts = [(700004, 1): 8, (700004, 2): 9]",
    ] {
        assert!(report.contains(witness), "missing {witness}: {report}");
    }
}

#[test]
fn merging_map_entries_prefers_present_local_values() {
    let file = "map_entry_merge.osl";
    write_program(
        file,
        r#"pure fn combine(base: Map<str, bool>, local: Map<str, bool>, key: str) -> Map<str, bool>
    ensures result.get(key) == (if local.has(key) { local.get(key) } else { base.get(key) })
{ Map::from(base.entries() + local.entries()) }

pure fn cancel(base: Map<str, Option<int>>, local: Map<str, Option<int>>, key: str) -> Map<str, Option<int>>
    requires base.get(key) == Some(Some(1))
    requires local.get(key) == Some(None)
    ensures result.get(key) == Some(None)
{ Map::from(base.entries() + local.entries()) }

pure fn wrong_base_precedence(base: Map<str, bool>, local: Map<str, bool>) -> Map<str, bool>
    requires base.entries() == [("am", true)]
    requires local.entries() == [("am", false)]
    ensures result.get("am") == base.get("am")
{ Map::from(base.entries() + local.entries()) }
"#,
    );
    let (report, code) = osso_with_timeout(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: map_entry_merge "combine""#,
            r#"proved: map_entry_merge "cancel""#,
            r#"disproved: map_entry_merge "wrong_base_precedence""#,
        ],
        "{report}"
    );
    assert!(
        report
            .contains(r#"the contract does not hold: ensures result.get("am") == base.get("am")"#),
        "{report}"
    );
    for witness in [r#"base = ["am": true]"#, r#"local = ["am": false]"#] {
        assert!(report.contains(witness), "missing {witness}: {report}");
    }
}

#[test]
fn map_from_pairs_keeps_the_first_key_and_the_last_value() {
    let file = "map_pair_edges.osl";
    write_program(
        file,
        r#"pure fn head(pairs: List<(int, int)>) -> int
    requires pairs.len() > 0
    ensures result == pairs[0].0
{ Map::from(pairs).keys()[0] }

pure fn tail(pairs: List<(int, int)>) -> Option<int>
    requires pairs.len() > 0
    ensures result == Some(pairs[pairs.len() - 1].1)
{ Map::from(pairs).get(pairs[pairs.len() - 1].0) }

pure fn wrong_first_value(pairs: List<(int, int)>) -> Option<int>
    requires pairs.len() == 2 && pairs[0].0 == pairs[1].0 && pairs[0].1 != pairs[1].1
    ensures result == Some(pairs[0].1)
{ Map::from(pairs).get(pairs[0].0) }
"#,
    );
    let (report, code) = osso_with_timeout(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: map_pair_edges "head""#,
            r#"proved: map_pair_edges "tail""#,
            r#"disproved: map_pair_edges "wrong_first_value""#,
        ],
        "{report}"
    );
    assert!(
        report.contains("the contract does not hold: ensures result == Some(pairs[0].1)"),
        "{report}"
    );
    assert!(report.contains("pairs = [("), "{report}");
}

#[test]
fn run_lookup_finds_a_key_and_uses_its_rightmost_value() {
    let file = "runs.osl";
    write_program(
        file,
        r#"pure fn seen(runs: List<(int, int)>, width: int) -> bool
    ensures result == runs.any(run => run.0 == width)
{ Map::from(runs).has(width) }

pure fn rightmost(runs: List<(int, int)>, width: int, i: int) -> Option<int>
    requires 0 <= i && i < runs.len()
    requires runs[i].0 == width
    requires runs.skip(i + 1).all(run => run.0 != width)
    ensures result == Some(runs[i].1)
{ Map::from(runs).get(width) }

pure fn rightmost_nested_suffix(runs: List<(int, int)>, width: int, i: int) -> Option<int>
    requires 0 <= i && i < runs.len()
    requires runs[i].0 == width
    requires runs.slice(i..).skip(1).all(run => run.0 != width)
    ensures result == Some(runs[i].1)
{ Map::from(runs).get(width) }

pure fn nested_suffix_position() -> Option<int>
    ensures result == Some(1)
{ [1, 2, 3, 2].slice(1..).skip(1).position(x => x == 2) }

pure fn wrong_maximum_value(runs: List<(int, int)>) -> Option<int>
    requires runs.len() == 2
    requires runs[0] == (700000, 9)
    requires runs[1] == (700000, 3)
    ensures result == Some(9)
{ Map::from(runs).get(700000) }
"#,
    );
    for name in ["seen", "rightmost", "rightmost_nested_suffix", "nested_suffix_position"] {
        let (report, code) = osso_with_timeout(&["prove", &format!("runs::{name}"), file]);
        assert_eq!(code, 0, "{report}");
        assert_eq!(
            verdicts_without_locations(&report),
            [format!(r#"proved: runs "{name}""#)],
            "{report}"
        );
    }

    let (report, code) = osso_with_timeout(&["prove", "runs::wrong_maximum_value", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"disproved: runs "wrong_maximum_value""#],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: ensures result == Some(9)"), "{report}");
    assert!(report.contains("runs = [(700000, 9), (700000, 3)]"), "{report}");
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
fn exact_map_length_bounds_view_loops() {
    let file = "map_view_loops.osl";
    write_program(
        file,
        r#"pure fn count_keys(input: Map<str, List<int>>) -> int
    requires input.len() == 2
    ensures result == 2
{
    let mut visits = 0;
    for k in input.keys() {
        let _ = input[k];
        visits += 1;
    }
    visits
}

pure fn count_values(input: Map<str, List<int>>) -> int
    requires input.len() == 2
    ensures result == 2
{
    let mut visits = 0;
    for _ in input.values() { visits += 1; }
    visits
}

pure fn wrong_snapshot_count() -> bool
    ensures result
{
    let mut input = ["first": [1], "second": [2]];
    let snapshot = input.keys();
    input.insert("third", [3]);
    let mut visits = 0;
    for _ in snapshot { visits += 1; }
    visits == input.len()
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: map_view_loops "count_keys""#,
            r#"proved: map_view_loops "count_values""#,
            r#"disproved: map_view_loops "wrong_snapshot_count""#,
        ],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: ensures result"), "{report}");
}

#[test]
fn literal_map_lengths_bound_view_folds_and_loops() {
    let file = "map_literal_lengths.osl";
    write_program(
        file,
        r#"pure fn literal_values() -> int
    ensures result == 447
{ [2: 4, 1: 4, 3: 7].values().fold(0, (acc, digit) => acc * 10 + digit) }

pure fn reversed_keys() -> int
    ensures result == 312
{
    let mut digits = 0;
    for key in [2: 4, 1: 4, 3: 7].keys().reversed() {
        digits = digits * 10 + key;
    }
    digits
}

pure fn replaced_values() -> int
    ensures result == 47
{ Map::from([(1, 2), (01, 4), (3, 7)]).values().fold(0, (acc, digit) => acc * 10 + digit) }

pure fn symbolic_visits(k: int) -> int
    ensures result == 2
{
    let mut visits = 0;
    for _ in [1: 2, k: 4].values() { visits += 1; }
    visits
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: map_literal_lengths "literal_values""#,
            r#"proved: map_literal_lengths "reversed_keys""#,
            r#"proved: map_literal_lengths "replaced_values""#,
            r#"disproved: map_literal_lengths "symbolic_visits""#,
        ],
        "{report}"
    );
    assert!(report.contains("k = 1"), "{report}");
}

#[test]
fn map_from_literal_pairs_keeps_first_positions_and_final_values() {
    let file = "map_from_literal_replacements.osl";
    let values = "Map::from([
        (30, 1), (10, 2), (40, 3), (20, 4),
        (30, 5), (10, 6), (40, 7), (20, 8),
        (30, 9), (10, 10), (40, 11), (20, 12),
        (20, 13), (40, 14), (10, 15), (30, 16),
    ]).values()";
    write_program(
        file,
        &format!(
            "pure fn final_values() -> List<int>
    ensures result == [16, 15, 14, 13]
{{ {values} }}

pure fn stale_values() -> List<int>
    ensures result == [1, 2, 3, 4]
{{ {values} }}
"
        ),
    );
    let (report, code) = osso_with_timeout(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: map_from_literal_replacements "final_values""#,
            r#"disproved: map_from_literal_replacements "stale_values""#,
        ],
        "{report}"
    );
    assert!(
        report.contains("the contract does not hold: ensures result == [1, 2, 3, 4]"),
        "{report}"
    );
}

#[test]
fn map_from_concatenated_literal_pair_lists() {
    let file = "map_pair_concat.osl";
    write_program(
        file,
        r#"pure fn reordered() -> bool
    ensures result
{
    Map::from([(1, 11), (2, 22)] + [(1, 0), (3, 33)]) == Map::from([(3, 33), (2, 22), (1, 0)])
}

pure fn shared_lists(x: int, y: int, z: int) -> Map<int, int>
    ensures result.entries() == [(2, x), (1, y), (3, z)]
    ensures result.len() == 3
{
    let a = [(2, x), (1, y)];
    let b = [(3, z), (1, z)];
    Map::from(a + b + a)
}

pure fn wrong_count() -> int
    ensures result == 2
{ Map::from([(1, 11)] + [(1, 0)]).len() }
"#,
    );
    let (report, code) = osso_with_timeout(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: map_pair_concat "reordered""#,
            r#"proved: map_pair_concat "shared_lists""#,
            r#"disproved: map_pair_concat "wrong_count""#,
        ],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: ensures result == 2"), "{report}");
}

#[test]
fn shared_pair_lists_retain_counts_without_expanding_every_occurrence() {
    let file = "shared_pairs.osl";
    let mut source =
        String::from("pure fn shared(x: int) ensures true {\n    let a0 = [(1,x),(2,2)];\n");
    for i in 0..18 {
        source.push_str(&format!("    let a{} = a{i} + [(2,{i})] + a{i};\n", i + 1));
    }
    source.push_str("    assert(a18.len() == 786431);\n    assert(Map::from(a18).entries() == [(1,x),(2,2)]);\n}\n");
    write_program(file, &source);
    let (report, code) = osso_with_timeout(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(verdicts_without_locations(&report), [r#"proved: shared_pairs "shared""#]);
}

#[test]
fn fresh_map_views_use_updated_rows_in_insertion_order() {
    let file = "map_updated_views.osl";
    write_program(
        file,
        r#"pure fn fold_after_insert() -> int
    ensures result == 934
{
    let mut rows = ["a": 7, "b": 3];
    rows.insert("a", 9);
    rows.insert("c", 4);
    rows.values().fold(0, (acc, digit) => acc * 10 + digit)
}

pure fn iterate_after_remove() -> int
    ensures result == 34
{
    let mut rows = ["a": 9, "b": 3, "c": 4];
    let _ = rows.remove("a");
    let mut digits = 0;
    for digit in rows.values() { digits = digits * 10 + digit; }
    digits
}

pure fn visit_after_either_insert(first: bool) -> int
    ensures result == 2
{
    let mut rows = ["a": 7];
    if first { rows.insert("b", 3); } else { rows.insert("c", 4); }
    let mut visits = 0;
    for _ in rows.keys() { visits += 1; }
    visits
}

pure fn visit_after_conditional_insert(add_row: bool) -> int
    ensures result >= 0
{
    let mut rows = ["a": 7];
    if add_row { rows.insert("b", 3); }
    let mut visits = 0;
    for _ in rows.values() { visits += 1; }
    visits
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: map_updated_views "fold_after_insert""#,
            r#"proved: map_updated_views "iterate_after_remove""#,
            r#"proved: map_updated_views "visit_after_either_insert""#,
            r#"unknown: map_updated_views "visit_after_conditional_insert""#,
        ],
        "{report}"
    );
    assert!(report.contains("needs an exact length for `for`"), "{report}");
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
fn removing_a_key_preserves_other_lookups_but_can_shift_positions() {
    let file = "map_remove_lookups.osl";
    write_program(
        file,
        r#"pure fn remove_key(input: Map<str, List<int>>, key: str, other: str) -> Map<str, List<int>>
    requires key != other
    ensures result.get(other) == input.get(other)
{
    let mut out = input;
    let _ = out.remove(key);
    out
}

pure fn maybe_remove_then_insert(input: Map<str, List<int>>, key: str, other: str, should_remove: bool) -> Map<str, List<int>>
    requires key != other
    ensures result.get(other) == input.get(other)
{
    let mut out = input;
    if should_remove { let _ = out.remove(key); }
    out.insert(key, [4]);
    out
}

pure fn trim(input: Map<int, int>, key: int) -> Map<int, int>
    requires key < 0
    ensures input.get(key) == result.get(key)
{
    let mut out = input;
    out.remove(0);
    out.remove(1);
    out.remove(2);
    out.remove(3);
    out
}

pure fn wrong_survivor_position() -> bool
    ensures result
{
    let input = ["first": [1], "survivor": [2], "last": [3]];
    let survivor = input.keys()[1];
    let mut out = input;
    let _ = out.remove("first");
    out.get(survivor) != input.get(survivor) || out.keys()[1] == survivor
}
"#,
    );
    let (report, code) = osso_with_timeout(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: map_remove_lookups "remove_key""#,
            r#"proved: map_remove_lookups "maybe_remove_then_insert""#,
            r#"proved: map_remove_lookups "trim""#,
            r#"disproved: map_remove_lookups "wrong_survivor_position""#,
        ],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: ensures result"), "{report}");
}

#[test]
fn map_keys_after_branching_removals_keep_survivors_in_order() {
    let file = "map_branch_removals.osl";
    write_program(
        file,
        r#"pure fn branches(a: bool, b: bool) -> List<int>
    ensures result == (if a { if b { [30, 40] } else { [20, 40] } } else { if b { [10, 30] } else { [10, 20] } })
{
    let mut m = [10: 1, 20: 2, 30: 3, 40: 4];
    if a { m.remove(10); } else { m.remove(40); }
    if b { m.remove(20); } else { m.remove(30); }
    m.keys()
}

pure fn wrong_survivor_order() -> List<int>
    ensures result == [30, 20]
{
    let mut m = Map::from([(10, 1), (20, 2), (30, 3)]);
    m.remove(10);
    m.keys()
}
"#,
    );
    let (report, code) = osso_with_timeout(&["prove", "branches", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"proved: map_branch_removals "branches""#],
        "{report}"
    );

    let (report, code) = osso_with_timeout(&["prove", "wrong_survivor_order", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [r#"disproved: map_branch_removals "wrong_survivor_order""#],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: ensures result == [30, 20]"), "{report}");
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
fn direct_map_comparisons_ignore_order_but_keep_key_value_pairs() {
    let file = "map_equal.osl";
    write_program(
        file,
        r#"pure fn same_maps(left: Map<int, str>, right: Map<int, str>) -> bool
    ensures result == (right == left)
{ left == right }
pure fn reordered(x: int, y: int) ensures true {
    let a = [1: x, 2: y];
    let b = [2: y, 1: x];
    assert(a == b);
    assert(a.entries() != b.entries());
    assert(a != [1: x, 3: y]);
    assert((a == [2: x, 1: y]) == (x == y));
}
pure fn wrong(x: int) ensures true {
    assert([1: x, 2: x] != [2: x, 1: x]);
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        verdicts_without_locations(&report),
        [
            r#"proved: map_equal "same_maps""#,
            r#"proved: map_equal "reordered""#,
            r#"disproved: map_equal "wrong""#
        ],
        "{report}"
    );
}

#[test]
fn nested_map_comparisons_are_unknown() {
    let file = "map_unknown.osl";
    let source = r#"
pure fn same_map_lists(left: List<Map<int, str>>, right: List<Map<int, str>>) -> bool
    ensures result == (right == left)
{ left == right }
pure fn same_optional_maps(left: Option<Map<int, str>>, right: Option<Map<int, str>>) -> bool
    ensures result == (right == left)
{ left == right }
pure fn map_values(m: Map<int, Map<int, str>>) -> bool ensures result { m == m }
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
        ("map_values", order),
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
fn distinct_views_keep_their_source_order() {
    let file = "distinct_order.osl";
    write_program(
        file,
        r#"
pure fn repeated_key(xs: List<int>) -> bool
    requires xs.len() >= 2 && xs[0] == xs[1]
    ensures result
{ Map::from(xs.map(x => (x, 1))).keys() != xs }
pure fn reversed_pair(a: int, b: int) -> bool
    requires a != b
    ensures result
{ Set::from([a, b].reversed()).values() == [b, a] }
pure fn rebuilt(xs: List<int>) -> bool
    ensures result
{ let s = Set::from(xs).values(); Set::from(s).values() == s }
pure fn rebuilt_in_reverse(xs: List<int>) -> bool
    ensures result
{ let s = Set::from(xs).values(); Set::from(s.reversed()).values() == s.reversed() }
pure fn skipped_snapshot(s: Set<int>, c: bool) -> bool
    ensures result
{ let a = if c { s.values() } else { [] }; !c || a == s.values() }
pure fn inserted(xs: List<int>, k: int) -> bool
    requires !Set::from(xs).has(k)
    ensures result
{ let mut s = Set::from(xs); let old = s.values(); s.insert(k); old != s.values() }
pure fn size_after_remove(a: int, b: int) -> int
    requires a != b
    ensures result == 3
{ let mut s = Set::from([a, a, b]); s.remove(a); s.len() + Set::from([a, b]).len() }
pure fn inserted_twice(s: Set<int>, k: int) -> bool
    requires s.has(k)
    ensures result
{ let mut t = s; t.insert(k); t.values() == s.values() }
pure fn repeated_items(a: int, b: int, c: int) -> bool
    requires a != b && b != c && a != c
    ensures result
{ Set::from([c, b, b, a, c]).values() == [c, b, a] }
pure fn wrong_repeated(a: int, b: int) -> bool
    requires a != b
    ensures result
{ Set::from([a, b, a]).values() == [b, a] }
pure fn wrong_insert(s: Set<int>, k: int) -> bool
    ensures result
{ let mut t = s; t.insert(k); t.values() == s.values() }
pure fn wrong_keys(xs: List<int>) -> bool
    requires xs.len() >= 2
    ensures result
{ Map::from(xs.map(x => (x, 1))).keys() != xs }
pure fn wrong_duplicates(a: int, b: int) -> bool
    ensures result
{ Set::from([a, b]).values() == [a, b] }
pure fn wrong_order(a: int, b: int) -> bool
    requires a != b
    ensures result
{ Set::from([a, b]).values() == Set::from([b, a]).values() }
pure fn wrong_snapshot(s: Set<int>, c: bool) -> bool
    ensures result
{ let a = if c { s.values() } else { [] }; a == s.values() }
pure fn wrong_reversal(xs: List<int>, c: bool) -> bool
    ensures result
{ let a = if c { xs.reversed() } else { [] }; a == xs.reversed() }
pure fn wrong_size(a: int, b: int) -> int
    requires a != b
    ensures result == 5
{ let mut s = Set::from([a, a, b]); s.remove(a); s.len() + Set::from([a, b]).len() }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    let proved = [
        "repeated_key",
        "reversed_pair",
        "rebuilt",
        "rebuilt_in_reverse",
        "skipped_snapshot",
        "inserted",
        "size_after_remove",
        "inserted_twice",
        "repeated_items",
    ]
    .map(|name| format!("proved: distinct_order \"{name}\""));
    let disproved = [
        "wrong_repeated",
        "wrong_insert",
        "wrong_keys",
        "wrong_duplicates",
        "wrong_order",
        "wrong_snapshot",
        "wrong_reversal",
        "wrong_size",
    ]
    .map(|name| format!("disproved: distinct_order \"{name}\""));
    assert_eq!(
        verdicts_without_locations(&report),
        [&proved[..], &disproved[..]].concat(),
        "{report}"
    );
}

#[test]
fn removing_a_set_item_keeps_the_order_of_the_others() {
    let file = "set_remove_order.osl";
    write_program(
        file,
        r#"
pure fn first(a: int, b: int) -> bool
    requires a != b
    ensures result
{ let mut s = Set::from([a, b]); s.remove(a); s.values() == [b] }
pure fn middle(a: int, b: int, c: int) -> bool
    requires a != b && b != c && a != c
    ensures result
{ let mut s = Set::from([a, b, c]); s.remove(b); s.values() == [a, c] }
pure fn absent(xs: List<int>, k: int) -> bool
    requires !xs.contains(k)
    ensures result
{ let mut s = Set::from(xs); let old = s.values(); s.remove(k); s.values() == old }
pure fn parameter(s: Set<int>, k: int) -> bool
    requires s.len() >= 2 && s.values()[0] == k
    ensures result
{ let mut t = s; let second = s.values()[1]; t.remove(k); t.values()[0] == second }
pure fn inserted_again(a: int, b: int) -> bool
    requires a != b
    ensures result
{ let mut s = Set::from([a, b]); s.remove(a); s.insert(a); s.values() == [b, a] }
pure fn two_removed(a: int, b: int, c: int) -> bool
    requires a != b && b != c && a != c
    ensures result
{ let mut s = Set::from([a, b, c]); s.remove(a); s.remove(c); s.values() == [b] }
pure fn text(a: str, b: str) -> bool
    requires a != b
    ensures result
{ let mut s = Set::from([a, b]); s.remove(a); s.values() == [b] }
pure fn wrong_order(a: int, b: int, c: int) -> bool
    requires a != b && b != c && a != c
    ensures result
{ let mut s = Set::from([a, b, c]); s.remove(b); s.values() == [c, a] }
pure fn wrong_equal(a: int, b: int) -> bool
    ensures result
{ let mut s = Set::from([a, b]); s.remove(a); s.values() == [b] }
pure fn wrong_duplicate(a: int, b: int) -> bool
    requires a != b
    ensures result
{ let mut s = Set::from([a, a, b]); s.remove(a); s.values() == [a, b] }
pure fn wrong_again(a: int, b: int) -> bool
    requires a != b
    ensures result
{ let mut s = Set::from([a, b]); s.remove(a); s.insert(a); s.values() == [a, b] }
pure fn wrong_branch(a: int, b: int, c: bool) -> bool
    requires a != b
    ensures result
{ let mut s = Set::from([a, b]); if c { s.remove(a); } s.values() == [b] }
pure fn wrong_absent(xs: List<int>, k: int) -> bool
    ensures result
{ let mut s = Set::from(xs); let old = s.values(); s.remove(k); s.values() == old }
pure fn wrong_parameter(s: Set<int>, k: int) -> bool
    requires s.len() >= 2 && s.values()[0] == k
    ensures result
{ let mut t = s; let first = s.values()[0]; t.remove(k); t.values()[0] == first }
pure fn wrong_collision(a: int, b: int) -> bool
    requires a != b
    ensures result
{ let mut s = Set::from([a, a, b]); s.remove(a); s.values() == Set::from([a, b]).values() }
pure fn wrong_skip(xs: List<int>, k: int, c: bool) -> bool
    requires xs.contains(k)
    ensures result
{ let mut s = Set::from(xs); let mut v = s.values(); if c { s.remove(k); v = s.values(); } v == s.values() && v.contains(k) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    let proved =
        ["first", "middle", "absent", "parameter", "inserted_again", "two_removed", "text"]
            .map(|name| format!("proved: set_remove_order \"{name}\""));
    let disproved = [
        "wrong_order",
        "wrong_equal",
        "wrong_duplicate",
        "wrong_again",
        "wrong_branch",
        "wrong_absent",
        "wrong_parameter",
        "wrong_collision",
        "wrong_skip",
    ]
    .map(|name| format!("disproved: set_remove_order \"{name}\""));
    assert_eq!(
        verdicts_without_locations(&report),
        [&proved[..], &disproved[..]].concat(),
        "{report}"
    );
}
