use std::fmt::Write;

use super::{osso, write_program};

#[test]
fn literal_utf8_counts_match_bytes_not_scalars() {
    let file = "utf8_matches.osl";
    write_program(
        file,
        r#"pure fn counts() ensures true {
    let data = "éé猫é".to_bytes();
    let part = "é".to_bytes();
    assert(data.count(part) == 3);
    assert(data.count(b"\xa9") == 3);
    assert(data.count(b"\xc3\xa9\xc3\xa9") == 1);
    assert(data.count("".to_bytes()) == 10);
    assert(b"\xc3\xa9\xff\xc3\xa9".count(part) == 2);
    assert(data.split(part).len() == 4);
}
pure fn stale() ensures true {
    let mut data = "éé".to_bytes();
    let before = data;
    data[0] = 0;
    assert(before.count(b"\xc3") == 2);
    assert(data.count(b"\xc3") == 2);
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [r#"proved: utf8_matches "counts""#, r#"disproved: utf8_matches "stale""#],
        "{report}"
    );
    assert!(
        report.contains(r#"the assertion is false: assert(data.count(b"\xc3") == 2)"#),
        "{report}"
    );
}

#[test]
fn text_counterexample_preserves_error_like_literal() {
    let file = "error_like_literal.osl";
    write_program(file, r#"pure fn f(x: str) -> bool ensures result { x != "(error here)" }"#);
    let (report, code) = osso(&["prove", "f", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [r#"disproved: error_like_literal "f""#],
        "{report}"
    );
    assert!(report.lines().any(|line| line.trim() == r#"x = "(error here)""#), "{report}");
}

#[test]
fn literal_utf8_offsets_match_unicode_scalars() {
    let file = "literal_utf8.osl";
    write_program(
        file,
        r#"pure fn boundaries(s: str, i: int) -> bool
    requires s == "aé😀"
    ensures result == (i == 0 || i == 1 || i == 3 || i == 7)
{ s.is_char_boundary(i) }

pure fn offsets(s: str, i: int) -> Option<int>
    requires s == "aé😀"
    ensures result == match i {
        0 => Some(0),
        1 => Some(1),
        2 => Some(3),
        3 => Some(7),
        _ => None,
    }
{ s.byte_offset_from_char(i) }

pure fn utf8_bytes(s: str, i: int) -> Option<int>
    requires s == "aé😀"
    ensures result == match i {
        0 => Some(97),
        1 => Some(195),
        2 => Some(169),
        3 => Some(240),
        4 => Some(159),
        5 => Some(152),
        6 => Some(128),
        _ => None,
    }
{ s.byte_at(i) }

pure fn ascii_bytes(s: str, i: int) -> Option<int>
    requires s == "A\0z"
    ensures result == match i {
        0 => Some(65),
        1 => Some(0),
        2 => Some(122),
        _ => None,
    }
{ s.byte_at(i) }

pure fn middle(s: str) -> str
    requires s == "aé😀"
    ensures result == "é"
{ s.slice(1..=2) }

pure fn wrong(s: str) -> bool
    requires s == "aé😀"
    ensures result
{ s.is_char_boundary(5) }

pure fn collections(n: int) -> bool
    ensures result
{
    let data = "é".to_bytes();
    let list = [n];
    let map = Map::from([(n, 1)]);
    data.len() == 2 && list[0] == n && map.len() == 1
}

pure fn wrong_continuation_byte(s: str) -> Option<int>
    requires s == "aé😀"
    ensures result == None
{ s.byte_at(2) }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [
            r#"proved: literal_utf8 "boundaries""#,
            r#"proved: literal_utf8 "offsets""#,
            r#"proved: literal_utf8 "utf8_bytes""#,
            r#"proved: literal_utf8 "ascii_bytes""#,
            r#"proved: literal_utf8 "middle""#,
            r#"disproved: literal_utf8 "wrong""#,
            r#"proved: literal_utf8 "collections""#,
            r#"disproved: literal_utf8 "wrong_continuation_byte""#,
        ],
        "{report}"
    );
}

#[test]
fn char_at_counts_combining_marks_separately() {
    let file = "scalar_index.osl";
    write_program(
        file,
        r#"pure fn scalar(s: str) -> Option<str>
    requires s == "é😃"
    ensures result == Some("́")
{ s.char_at(1) }

pure fn mistaken_grapheme(s: str) -> Option<str>
    requires s == "é😃"
    ensures result == Some("😃")
{ s.char_at(1) }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [r#"proved: scalar_index "scalar""#, r#"disproved: scalar_index "mistaken_grapheme""#,],
        "{report}"
    );
    assert!(report.contains(r#"s = "é😃""#), "{report}");
}

#[test]
fn text_chars_replays_a_wrong_byte_index_claim() {
    let file = "text_chars_replay.osl";
    // The emoji starts at byte offset 2, but its scalar index is 1.
    write_program(
        file,
        r#"pure fn wrong_byte_index(text: str) -> Option<str>
    requires text == "é😀!"
    ensures result == Some("😀")
{
    text.chars().get(2)
}
"#,
    );
    let (report, code) = osso(&["prove", "wrong_byte_index", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("disproved: text_chars_replay \"wrong_byte_index\" at "), "{report}");
    assert!(
        report.contains(r#"the contract does not hold: ensures result == Some("😀")"#),
        "{report}"
    );
    assert!(report.contains(r#"text = "é😀!""#), "{report}");
}

#[test]
fn stored_text_chars_prove_unicode_prefix_and_suffix() {
    let file = "text_chars_parts.osl";
    write_program(
        file,
        r#"pure fn prefix(text: str) -> str
    requires text == "é😃!"
    ensures result == "é"
{
    let chars = text.chars();
    chars.take(2).join("")
}

pure fn suffix(text: str) -> List<str>
    requires text == "é😃!"
    ensures result.join("") == "😃!"
    ensures result.get(0) == Some("😃")
{
    let chars = text.chars();
    chars.skip(2)
}

pure fn wrong_prefix(text: str) -> str
    requires text == "é😃!"
    ensures result == "e😃"
{
    let chars = text.chars();
    chars.take(2).join("")
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [
            r#"proved: text_chars_parts "prefix""#,
            r#"proved: text_chars_parts "suffix""#,
            r#"disproved: text_chars_parts "wrong_prefix""#,
        ],
        "{report}"
    );
    assert!(report.contains(r#"the contract does not hold: ensures result == "e😃""#), "{report}");
    assert!(report.contains(r#"text = "é😃!""#), "{report}");
}

#[test]
fn chained_character_suffixes_keep_their_source() {
    let file = "character_suffixes.osl";
    let steps = ".skip(n)".repeat(10);
    write_program(
        file,
        &format!(
            r#"pure fn suffix(text: str, n: int) -> str
    requires n == 0
    ensures result == text
{{ text.chars(){steps}.join("") }}
"#
        ),
    );
    let (report, code) = osso(&["prove", "suffix", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [r#"proved: character_suffixes "suffix""#]
    );
}

#[test]
fn direct_text_chars_slices_use_scalar_bounds() {
    let file = "text_chars_slice.osl";
    write_program(
        file,
        r#"pure fn inclusive_reads(text: str) -> (str, Option<str>)
    requires text == "é😃!"
    ensures result == ("́", Some("😃"))
{
    let part = text.chars().slice(1..=2);
    (part[0], part.get(1))
}

pure fn omitted_start(text: str) -> str
    requires text == "é😃!"
    ensures result == "é"
{ text.chars().slice(..2).join("") }

pure fn omitted_end(text: str) -> str
    requires text == "é😃!"
    ensures result == "😃!"
{ text.chars().slice(2..).join("") }

pure fn outside(text: str) -> List<str>
    requires text == "é😃!"
    ensures true
{ text.chars().slice(..=4) }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [
            r#"proved: text_chars_slice "inclusive_reads""#,
            r#"proved: text_chars_slice "omitted_start""#,
            r#"proved: text_chars_slice "omitted_end""#,
            r#"disproved: text_chars_slice "outside""#,
        ],
        "{report}"
    );
    assert!(report.contains("the range 0..5 is outside a length of 4"), "{report}");
    assert!(report.contains(r#"text = "é😃!""#), "{report}");
}

#[test]
fn conditional_character_lists_keep_scalar_reads_and_replay_replacements() {
    let file = "conditional_chars.osl";
    write_program(
        file,
        r#"pure fn selected(a: str, b: str, use_prefix: bool) -> Option<str>
    requires a == "é🎯" && b == "x😃!"
    ensures result == (if use_prefix { Some("é") } else { Some("😃") })
{
    let chars = if use_prefix { a.chars().take(1) } else { b.chars().skip(1) };
    chars.get(0)
}

pure fn changed(a: str, b: str, replace: bool) -> str
    requires a == "é🎯" && b == "xx"
    requires replace
    ensures result == "é"
{
    let mut chars = a.chars();
    if replace { chars[0] = b; }
    chars.take(1).join("")
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [r#"proved: conditional_chars "selected""#, r#"disproved: conditional_chars "changed""#],
        "{report}"
    );
    assert!(report.contains(r#"the contract does not hold: ensures result == "é""#), "{report}");
    assert!(report.contains("replace = true"), "{report}");
}

#[test]
fn literal_offset_limit_counts_bytes_not_characters() {
    let file = "literal_limit.osl";
    let text = format!("é{}", "a".repeat(254));
    write_program(
        file,
        &format!(
            r#"pure fn fits(s: str) -> Option<int>
    requires s == "{text}"
    ensures result == Some(2)
{{ s.byte_offset_from_char(1) }}

pure fn last_byte() -> Option<int>
    ensures result == Some(90)
{{
    let data = "{text}Z".to_bytes();
    let last = "{text}Z".byte_at(256);
    assert(last == data.get(256));
    assert(data[256] == 90);
    last
}}

pure fn constrained(s: str) -> Option<int>
    requires s == "{text}Z"
    ensures result == Some(90)
{{ s.byte_at(256) }}

pure fn longer(s: str) -> Option<int>
    requires s == "{text}a"
    ensures result == Some(2)
{{ s.byte_offset_from_char(1) }}
"#
        ),
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 3, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [
            r#"proved: literal_limit "fits""#,
            r#"proved: literal_limit "last_byte""#,
            r#"proved: literal_limit "constrained""#,
            r#"unknown: literal_limit "longer""#,
        ],
        "{report}"
    );
}

#[test]
fn fixed_byte_length_proves_presence_without_assuming_ascii() {
    let file = "length_witness.osl";
    // Restrict the false postcondition, not the precondition: the proof must still
    // consider non-ASCII input, and the solver example must meet the byte length.
    let witness = format!("{}Z", "é".repeat(128));
    write_program(
        file,
        &r#"pure fn present(s: str) -> Option<int>
    requires s.byte_len() == 257
    ensures result.is_some()
{ s.byte_at(256) }

pure fn reversed(s: str) -> Option<int>
    requires 257 == s.byte_len()
    ensures result == None
{ s.byte_at(257) }

pure fn not_ascii(s: str) -> int
    requires s.byte_len() == 257
    ensures s != "WITNESS" || result == 257
{ s.char_count() }

pure fn shorter(s: str) -> int
    requires s.byte_len() == 33
    ensures result == 33
{ s.char_count() }

pure fn impossible(s: str) -> bool
    requires s.byte_len() == 257
    requires s.byte_len() == 0
    ensures result
{ true }
"#
        .replace("WITNESS", &witness),
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains(r#"disproved: length_witness "not_ascii""#), "{report}");
    assert!(report.contains(&format!("s = \"{witness}\"")), "{report}");
    // A partial length model may give a candidate that fails the precondition on replay.
    assert!(
        report.contains(r#"unknown: length_witness "shorter""#)
            || report.contains(r#"disproved: length_witness "shorter""#),
        "{report}"
    );
    assert!(report.contains(r#"unknown: length_witness "impossible""#), "{report}");
    for name in ["present", "reversed"] {
        let verdict = format!("proved: length_witness \"{name}\"");
        assert!(report.lines().any(|line| line.starts_with(&verdict)), "{report}");
    }
    assert!(report.contains("no input meets `requires`"), "{report}");
}

#[test]
fn length_alone_does_not_fix_the_last_byte() {
    let file = "symbolic_length.osl";
    write_program(
        file,
        r#"pure fn last(s: str) -> Option<int>
    requires s.byte_len() == 257
    ensures result == Some(90)
{ s.byte_at(256) }

pure fn following(s: str) -> bool
    ensures result
{ s.byte_at(s.byte_len()) == None }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains(r#"disproved: symbolic_length "last""#), "{report}");
    assert!(report.contains("the contract does not hold: ensures result == Some(90)"), "{report}");
    assert!(
        report.lines().any(|line| line.starts_with(r#"proved: symbolic_length "following""#)),
        "{report}"
    );
    assert!(!report.contains("(error"), "{report}");
}

#[test]
fn converted_byte_reads_keep_utf8_facts_until_a_write() {
    let file = "converted_bytes.osl";
    write_program(
        file,
        r#"pure fn optional(s: str) -> Option<int>
    ensures match result {
        Some(b) => b < 128 || b >= 194,
        None => true,
    }
{ s.to_bytes().get(0) }

pure fn pairs(s: str, i: int) -> int
    requires 0 <= i && i < s.byte_len()
    ensures result <= 244
{
    let (_, byte) = s.to_bytes().enumerate()[i];
    byte
}

pure fn changed() -> int
    ensures result <= 244
{
    let mut data = "é".to_bytes();
    data[0] = 255;
    data[0]
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [
            r#"proved: converted_bytes "optional""#,
            r#"proved: converted_bytes "pairs""#,
            r#"disproved: converted_bytes "changed""#,
        ],
        "{report}"
    );
}

#[test]
fn converting_a_long_literal_preserves_the_original_after_a_write() {
    let file = "long_literal_bytes.osl";
    let text = "é".repeat(128);
    write_program(
        file,
        &format!(
            r#"pure fn snapshot() -> int
    ensures result == 90
{{
    let text = "{text}Z";
    let mut data = text.to_bytes();
    let saved = data;
    data[256] = 81;
    assert(saved.ends_with(b"Z"));
    assert(saved[256] == 90);
    data[256]
}}
"#
        ),
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [r#"disproved: long_literal_bytes "snapshot""#],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: ensures result == 90"), "{report}");
}

#[test]
fn text_search_uses_the_first_match_from_a_byte_boundary() {
    let file = "text_search.osl";
    write_program(
        file,
        r#"pure fn hit(s: str, part: str, start: int) -> bool
    requires s.is_char_boundary(start)
    ensures result
{
    match s.find(part, start) {
        Some(at) => at >= start && s.is_char_boundary(at) && s.starts_with(part, at),
        None => !s.slice(start..).contains(part),
    }
}
pure fn empty(s: str, start: int) -> Option<int>
    requires s.is_char_boundary(start)
    ensures result == Some(start)
{ s.find("", start) }
pure fn repeated() -> bool
    ensures result
{ "é🙂éé".find("é") == Some(0) && "é🙂éé".find("é", 2) == Some(6) }
pure fn wrong() -> Option<int>
    ensures result == Some(2)
{ "é🙂éé".find("é", 2) }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [
            r#"proved: text_search "hit""#,
            r#"proved: text_search "empty""#,
            r#"proved: text_search "repeated""#,
            r#"disproved: text_search "wrong""#,
        ],
        "{report}"
    );
}

#[test]
fn text_slices_that_split_a_character_are_replayed() {
    let file = "text_slice_replay.osl";
    // Generated strings do not contain `!`, so only solver inputs can reach either slice.
    write_program(
        file,
        r#"pure fn invalid_end(s: str) -> str
    requires s == "é!"
    ensures true
{
    s.slice(0..1)
}

pure fn invalid_start(s: str) -> str
    requires s == "é!"
    ensures true
{
    s.slice(1..1)
}

pure fn invalid_prefix(s: str) -> bool
    requires s == "é!"
    ensures true
{
    s.starts_with("", 1)
}

pure fn invalid_find(s: str) -> Option<int>
    requires s == "é!"
    ensures true
{
    s.find("", 1)
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("disproved: text_slice_replay \"invalid_end\" at "), "{report}");
    assert!(report.contains("0..1 splits a character"), "{report}");
    assert!(report.contains("disproved: text_slice_replay \"invalid_start\" at "), "{report}");
    assert!(report.contains("1..1 splits a character"), "{report}");
    assert!(report.contains("disproved: text_slice_replay \"invalid_prefix\" at "), "{report}");
    assert!(report.contains("disproved: text_slice_replay \"invalid_find\" at "), "{report}");
    assert_eq!(report.matches("the position 1 is inside a character").count(), 2, "{report}");
    assert!(report.contains(r#"s = "é!""#), "{report}");
}

#[test]
fn text_byte_offset_replays_a_wrong_character_index_claim() {
    let file = "text_byte_offset_replay.osl";
    write_program(
        file,
        r#"pure fn wrong_offset(text: str) -> Option<int>
    ensures text != "é!" || result == Some(text.char_count())
{
    text.byte_offset_from_char(text.char_count())
}
fn main() {}
"#,
    );
    // Generated strings do not contain `!`, so only replay reaches the wrong claim.
    let (report, code) = osso(&["test", file]);
    assert_eq!(code, 0, "{report}");
    assert!(report.starts_with("1 passed, 0 failed"), "{report}");

    let (report, code) = osso(&["prove", "wrong_offset", file]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("disproved: text_byte_offset_replay \"wrong_offset\" at "), "{report}");
    assert!(report.contains("the contract does not hold: ensures"), "{report}");
    assert!(report.contains(r#"text = "é!""#), "{report}");
}

#[test]
fn proves_240_utf16_offset_sums_and_ordered_selection() {
    let file = "count240.osl";
    let mut source = String::from(
        "pure fn offsets(text: str) -> int\n    ensures result >= 0\n{\n    let mut total = 0;\n",
    );
    for units in 0..240 {
        writeln!(source, "    total += text.byte_offset_from_utf16({units}).unwrap_or(0);")
            .unwrap();
    }
    source.push_str(
        r#"    total
}

pure fn selection(text: str, start: int, end: int)
    requires start <= end
    ensures true
{
    let Some(first) = text.byte_offset_from_utf16(start) else {
        return;
    };
    let Some(last) = text.byte_offset_from_utf16(end) else {
        return;
    };
    assert(text.slice(first..last).utf16_len() == end - start);
}
"#,
    );
    write_program(file, &source);

    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [r#"proved: count240 "offsets""#, r#"proved: count240 "selection""#],
        "{report}"
    );
}

#[test]
fn utf16_offset_sum_replays_a_negative_default_inside_a_surrogate_pair() {
    let file = "utf16_offset_sum_replay.osl";
    write_program(
        file,
        r#"pure fn offset_sum(text: str) -> int
    requires text == "😀!"
    ensures result >= 0
{
    let offset = text.byte_offset_from_utf16(1);
    let mut total = offset.unwrap_or(0);
    total += offset.unwrap_or(-1);
    total
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [r#"disproved: utf16_offset_sum_replay "offset_sum""#],
        "{report}"
    );
    assert!(report.contains("the contract does not hold: ensures result >= 0"), "{report}");
    assert!(report.contains(r#"text = "😀!""#), "{report}");
}

#[test]
fn reverse_text_search_includes_overlapping_matches() {
    let file = "last_split.osl";
    write_program(
        file,
        r#"pure fn overlap() -> bool
    ensures result
{
    "éaaa".rfind("aa") == Some(3)
        && "éaaa".rsplit_once("aa") == Some(("éa", ""))
        && "abc".rsplit_once("abcd") == None
}
pure fn empty(s: str) -> Option<(str, str)>
    ensures result == Some((s, ""))
{ s.rsplit_once("") }
pure fn wrong() -> Option<int>
    ensures result == Some(0)
{ "aaa".rfind("aa") }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [
            r#"proved: last_split "overlap""#,
            r#"proved: last_split "empty""#,
            r#"disproved: last_split "wrong""#,
        ],
        "{report}"
    );
}

#[test]
fn split_once_keeps_later_separators_and_accepts_empty_text() {
    let file = "first_split.osl";
    write_program(
        file,
        r#"pure fn query() -> bool
    ensures result
{
    "key=a=b".split_once("=") == Some(("key", "a=b"))
        && "aaa".split_once("aa") == Some(("", "a"))
        && "key".split_once("=") == None
}
pure fn empty(s: str) -> Option<(str, str)>
    ensures result == Some(("", s))
{ s.split_once("") }
pure fn wrong() -> Option<(str, str)>
    ensures result == Some(("é=🙂", "z"))
{ "é=🙂=z".split_once("=") }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [
            r#"proved: first_split "query""#,
            r#"proved: first_split "empty""#,
            r#"disproved: first_split "wrong""#,
        ],
        "{report}"
    );
}

#[test]
fn text_split_preserves_fields_and_skips_overlapping_matches() {
    let file = "split_parts.osl";
    write_program(
        file,
        r#"pure fn fields() -> List<str>
    ensures result == ["a", "", "é", ""]
{ "a,,é,".split(",") }
pure fn lines(s: str) -> List<str>
    requires s == "a\nb"
    ensures result == ["a", "b"]
{ s.strip_prefix("\u{feff}").unwrap_or(s).split("\n") }
pure fn inside(input: List<str>) -> List<str>
    requires input.len() == 1
    ensures result == ["b"]
{ input.map(n => "a,b".split(",")[1]) }
pure fn overlapping(s: str) -> List<str>
    requires s == "aaa"
    ensures result == ["", "a"]
{ s.split("aa") }
pure fn wrong() -> List<str>
    ensures result == ["x", "y"]
{ "x🙂y🙂".split("🙂") }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [
            r#"proved: split_parts "fields""#,
            r#"proved: split_parts "lines""#,
            r#"proved: split_parts "inside""#,
            r#"proved: split_parts "overlapping""#,
            r#"disproved: split_parts "wrong""#,
        ],
        "{report}"
    );
}

#[test]
fn byte_split_keeps_empty_fields_and_partial_scalars() {
    let file = "byte_parts.osl";
    write_program(
        file,
        r#"pure fn fields() ensures true {
    let parts = "éé".to_bytes().split(b"\xa9");
    assert(parts == [b"\xc3", b"\xc3", b""]);
    assert(b"\xffaa\xff\xff".split(b"\xff") == [b"", b"aa", b"", b""]);
    assert(b"aaaaa".split(b"aa") == [b"", b"", b"a"]);
    assert(b"".split(b"x") == [b""]);
}
pure fn inside(xs: List<int>) -> List<bytes>
    requires xs.len() == 1
    ensures result == [b"y"]
{ xs.map(n => b"x,y".split(b",")[1]) }
pure fn wrong() -> List<bytes> ensures result == [b"a"] { b"a,".split(b",") }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [
            r#"proved: byte_parts "fields""#,
            r#"proved: byte_parts "inside""#,
            r#"disproved: byte_parts "wrong""#
        ],
        "{report}"
    );
}

#[test]
fn inclusive_byte_fields_and_join_preserve_separators() {
    let file = "inclusive.osl";
    write_program(
        file,
        r#"pure fn lines() ensures true {
    assert(b"aaa".split_inclusive(b"aa") == [b"aa", b"a"]);
    assert(b"".split_inclusive(b"\n") == []);
    assert(b"\n\xff\n".split_inclusive(b"\n") == [b"\n", b"\xff\n"]);
    assert(bytes::join([], b"/") == b"");
}
pure fn combine(a: bytes, b: bytes, sep: bytes) -> bytes
    ensures result == a + sep + sep + b
{ bytes::join([a, b"", b], sep) }
pure fn wrong() -> bytes ensures result == b"abc" { bytes::join([b"a", b"bc"], b"-") }
pure fn empty() -> List<bytes> ensures true { b"".split_inclusive(b"") }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [
            r#"proved: inclusive "lines""#,
            r#"proved: inclusive "combine""#,
            r#"disproved: inclusive "wrong""#,
            r#"disproved: inclusive "empty""#
        ],
        "{report}"
    );
}

#[test]
fn equal_byte_splits_give_equal_fields_including_in_callbacks() {
    let file = "repeat_split.osl";
    write_program(
        file,
        r#"pure fn repeated(a: bytes, b: bytes, sep: bytes)
    requires a == b && !sep.is_empty()
    ensures true
{
    assert(a.split(sep) == b.split(sep));
    assert(a.split_inclusive(sep) == b.split_inclusive(sep));
}
pure fn callbacks(rows: List<bytes>) -> bool ensures result {
    rows.all(row => row.split(b",") == row.split(b","))
}
pure fn mixed(sep: bytes) requires sep == b"," ensures true {
    assert(b"a,b,c".split(sep) == b"a,b,c".split(b","));
}
pure fn restore(rows: List<bytes>) -> List<bytes> ensures result == rows {
    rows.map(row => bytes::join(row.split_inclusive(b"\n")))
}
pure fn different(data: bytes) -> bool requires data == b"," ensures result {
    data.split(b",") == data.split_inclusive(b",")
}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [
            r#"proved: repeat_split "repeated""#,
            r#"proved: repeat_split "callbacks""#,
            r#"proved: repeat_split "mixed""#,
            r#"proved: repeat_split "restore""#,
            r#"disproved: repeat_split "different""#
        ],
        "{report}"
    );
}

#[test]
fn splitting_with_an_empty_separator_panics_before_returning() {
    let file = "split_text.osl";
    write_program(
        file,
        r#"pure fn bad_text(text: str, sep: str, n: int) -> List<str>
    requires n == 700000
    ensures true
{ text.split(sep) }

pure fn bad_bytes(data: bytes, sep: bytes, n: int) -> List<bytes>
    requires n == 700000
    ensures true
{ data.split(sep) }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [r#"disproved: split_text "bad_text""#, r#"disproved: split_text "bad_bytes""#],
        "{report}"
    );
    let panic_message = "`split` needs a separator that is not empty";
    assert_eq!(report.matches(panic_message).count(), 2, "{report}");
    assert_eq!(report.matches("n = 700000").count(), 2, "{report}");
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
pure fn restores_character(source: str) -> str
    requires source.contains("é")
    ensures result.contains("é")
{ source.replace("é", "a").replace("a", "é!") }
pure fn nested_replacement_contains_z(source: str) -> bool
    ensures result == (source.contains("a") || source.contains("z"))
{ source.replace("a", "x".replace("x", "z")).contains("z") }
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    assert_eq!(
        super::verdicts_without_locations(&report),
        [
            r#"disproved: replace_text "reintroduced""#,
            r#"proved: replace_text "unchanged""#,
            r#"proved: replace_text "restores_character""#,
            r#"proved: replace_text "nested_replacement_contains_z""#,
        ]
    );
}

#[test]
fn a_loop_without_a_decidable_end_is_unknown_soon() {
    let file = "open_loop.osl";
    write_program(
        file,
        r#"
pure fn indent(text: str) -> int
    ensures result >= 0 && result <= text.byte_len()
{
    let mut rest = text;
    while let Some(shorter) = rest.strip_prefix(" ") { rest = shorter; }
    text.byte_len() - rest.byte_len()
}
fn main() {}
"#,
    );
    let started = std::time::Instant::now();
    let (report, code) = osso(&["prove", "indent", file]);
    assert_eq!(code, 3, "{report}");
    assert!(report.contains("the solver cannot decide when a loop ends"), "{report}");
    // Without the short limit, each of up to 64 rounds can take 30 seconds.
    assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
}

#[test]
fn a_replay_that_does_not_end_disproves_nothing() {
    let file = "large_replay.osl";
    write_program(
        file,
        r#"
pure fn to_bytes(number: int, size: int) -> bytes
    requires size >= 0 && 0 <= number && number < 256.pow(size)
    ensures result.len() == size
{
    let mut out = b"\0".repeat(size);
    let mut rest = number;
    for at in 0..size { out[size - 1 - at] = rest % 256; rest = rest.shift_right(8); }
    out
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "to_bytes", file]);
    assert_eq!(code, 3, "{report}");
    assert!(report.starts_with("unknown: "), "{report}");
}

#[test]
fn repeated_items_have_a_known_length_and_value() {
    let file = "repeated_items.osl";
    write_program(
        file,
        r#"
pure fn padding(data: bytes) -> bytes ensures result.len() % 16 == 0 && result.len() >= data.len()
{ data + b"\0".repeat(-data.len() % 16) }
pure fn zeros(size: int, at: int) -> int requires 0 <= at && at < size ensures result == 0
{ b"\0".repeat(size)[at] }
pure fn copies(value: int, size: int, at: int) -> int requires 0 <= at && at < size ensures result == value
{ [value].repeat(size)[at] }
pure fn written(size: int, at: int) -> List<int> requires 0 <= at && at + 1 < size
    ensures result.len() == size && result[at] == 7 && result[at + 1] == 0
{ let mut out = [0].repeat(size); out[at] = 7; out }
pure fn negative(size: int) -> int requires size <= 0 ensures result == 0 { [1, 2].repeat(size).len() }
pure fn several(size: int) -> int requires size >= 0 ensures result == 3 * size { b"abc".repeat(size).len() }
pure fn fixed(a: int, b: int) -> List<int> ensures result == [a, b, a, b] { [a, b].repeat(2) }
pure fn key() -> bytes ensures result.len() == 32 && result[31] == 166 { b"\xa6".repeat(32) }
pure fn again(text: bytes, size: int) -> bool ensures result { text.repeat(size) == text.repeat(size) }

pure fn wrong_length(size: int) -> int ensures result == size { [0].repeat(size).len() }
pure fn wrong_item(size: int, at: int) -> int requires 0 <= at && at < size ensures result == 1
{ b"\0".repeat(size)[at] }
pure fn wrong_index(size: int) -> int requires size >= 0 ensures result == 0 { [0].repeat(size)[size - 1] }
pure fn wrong_order(a: int, b: int) -> List<int> ensures result == [a, a, b, b] { [a, b].repeat(2) }
pure fn wrong_part(size: int) -> int requires size > 1 ensures result == 1 { [1, 2].repeat(size)[1] }
pure fn wrong_path(list: List<int>, size: int) -> int requires size > 1 && list.len() > 0
    ensures result == list[0]
{
    if list.len() == 1 { list.repeat(size)[1] } else { list.repeat(size)[1] }
}
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    let module = "repeated_items";
    for name in
        ["padding", "zeros", "copies", "written", "negative", "several", "fixed", "key", "again"]
    {
        assert!(report.contains(&format!("proved: {module} \"{name}\" at ")), "{name}: {report}");
    }
    for name in ["wrong_length", "wrong_item", "wrong_index", "wrong_order"] {
        assert!(
            report.contains(&format!("disproved: {module} \"{name}\" at ")),
            "{name}: {report}"
        );
    }
    for name in ["wrong_part", "wrong_path"] {
        assert!(
            !report.contains(&format!("\nproved: {module} \"{name}\" at ")),
            "{name}: {report}"
        );
    }
}
