//! Loops with an unknown number of rounds: `prove` finds the facts that every round keeps.

use super::{osso, verdicts_without_locations, write_program};

#[test]
fn facts_that_every_round_keeps_prove_lengths_and_bounds() {
    let file = "any_rounds.osl";
    write_program(
        file,
        r#"pure fn indent(text: str) -> int ensures result >= 0 && result <= text.byte_len()
{
    let mut at = 0;
    while at < text.byte_len() && text.byte_at(at) == Some(32) { at += 1; }
    at
}
pure fn doubled(items: List<int>) -> List<int> ensures result.len() == items.len()
{ let mut out = []; for item in items { out.push(item * 2); } out }
pure fn positive(items: List<int>) -> List<int> ensures result.len() <= items.len()
{ let mut out = []; for item in items { if item > 0 { out.push(item); } } out }
pure fn to_bytes(number: int, size: int) -> bytes requires size >= 0 ensures result.len() == size
{
    let mut out = b"\0".repeat(size);
    let mut rest = number;
    for at in 0..size { out[size - 1 - at] = rest % 256; rest = rest.shift_right(8); }
    out
}
pure fn count(size: int) -> int requires size >= 0 ensures result == size
{ let mut n = 0; for _ in 0..size { n += 1; } n }
pure fn long() -> int ensures result == 1000 { let mut n = 0; for _ in 0..1000 { n += 1; } n }
pure fn from_end(size: int) -> int requires size >= 0 ensures result == 0
{ let mut n = size; while n > 0 { n -= 1; } n }
pure fn grid(size: int) -> int requires size >= 0 ensures result >= 0
{ let mut n = 0; for _ in 0..size { for _ in 0..size { n += 1; } } n }
pure fn in_step(size: int) -> int ensures result >= 0
{ let mut n = 0; for at in 0..size { assert(n == at); n += 1; } n }
pure fn first_zero(items: List<int>) -> int ensures result == -1 || items[result] == 0
{ for at in 0..items.len() { if items[at] == 0 { return at; } } -1 }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    // Only `indent` and `from_end` use `while`. A `for` always ends.
    assert_eq!(report.matches("assumes: every loop ends").count(), 2, "{report}");
}

#[test]
fn a_false_claim_about_a_loop_is_never_proved() {
    let file = "wrong_rounds.osl";
    write_program(
        file,
        r#"pure fn wrong_count(size: int) -> int ensures result == size
{ let mut n = 0; for _ in 0..size { n += 1; } n }
pure fn wrong_length(items: List<int>) -> List<int> ensures result.len() == items.len()
{ let mut out = []; for item in items { if item != 5 { out.push(item); } } out }
pure fn wrong_last(size: int) -> int requires size >= 0 ensures result < 70
{ let mut n = 0; while n < size { n += 1; } n }
pure fn wrong_index(items: List<int>) -> int ensures result >= 0
{ let mut n = 0; for at in 0..items.len() { if items[at + 1] == 0 { n += 1; } } n }
pure fn wrong_late(size: int) -> int ensures result == 0
{ let mut n = 0; for at in 0..size { if at == 80 { n = 1; } } n }
pure fn wrong_swap(size: int) -> int ensures result <= 2
{ let mut a = 1; let mut b = 2; let mut c = 3; for _ in 0..size { let old = a; a = b; b = c; c = old; } a }
pure fn wrong_break(size: int) -> int requires size > 200 ensures result == size
{ let mut n = 0; while n < size { n += 1; if n == 100 { break; } } n }
pure fn wrong_step(size: int) -> int requires size >= 0 ensures result == size
{ let mut n = 0; while n < size { n += 2; } n }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    // Which example the solver finds first decides between `disproved` and `unknown`.
    let verdicts = verdicts_without_locations(&report);
    assert_eq!(verdicts.len(), 8, "{report}");
    assert!(!verdicts.iter().any(|verdict| verdict.starts_with("proved")), "{report}");
}

#[test]
fn a_caller_repeats_the_assumption_that_a_loop_ends() {
    let file = "endless_rounds.osl";
    write_program(
        file,
        r#"pure fn forever(n: int) -> int
    ensures result == 1
{
    let mut i = n;
    while i >= n { i += 1; }
    1
}
pure fn caller(n: int) -> int
    ensures result == 1
{ forever(n) }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report.matches("assumes: every loop ends").count(), 2, "{report}");
}

#[test]
fn numbers_in_a_loop_limit_what_it_changes() {
    let file = "number_rounds.osl";
    write_program(
        file,
        r#"pure fn limit() -> int ensures result == 65
{ let mut i = 0; while i < 65 { i += 1; } i }
pure fn toggle(size: int) -> int ensures result == 0 || result == 1
{ let mut value = 0; for _ in 0..size { value = 1 - value; } value }
pure fn clamp(items: List<int>) -> int ensures result <= 100
{ let mut best = 0; for item in items { if item > best && item <= 100 { best = item; } } best }
pure fn chunk(data: bytes) -> int ensures result <= 255 && result >= 0
{ let mut last = 0; for b in data { last = b; } last }
pure fn stop(size: int) -> int ensures result <= 100
{ let mut n = 0; while n < size { n += 1; if n == 100 { break; } } n }
pure fn down(start: int) -> int requires start >= 10 ensures result == 10
{ let mut n = start; while n > 10 { n -= 1; } n }
pure fn wrong(start: int) -> int requires start >= 10 ensures result == 10
{ let mut n = start; while n > 10 { n -= 3; } n }
pure fn wrong_toggle(size: int) -> int ensures result == 0
{ let mut value = 0; for _ in 0..size { value = 1 - value; } value }
fn main() {}
"#,
    );
    let (report, _) = osso(&["prove", "--all", file]);
    let verdicts = verdicts_without_locations(&report);
    let (wrong, right): (Vec<&str>, Vec<&str>) =
        verdicts.iter().map(|verdict| &**verdict).partition(|verdict| verdict.contains("wrong"));
    assert_eq!((right.len(), wrong.len()), (6, 2), "{report}");
    assert!(right.iter().all(|verdict| verdict.starts_with("proved")), "{report}");
    assert!(!wrong.iter().any(|verdict| verdict.starts_with("proved")), "{report}");
}
