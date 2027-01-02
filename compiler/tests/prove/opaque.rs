use super::{osso, verdicts_without_locations, write_program};

#[test]
fn hashes_and_packed_ints_have_their_length_and_no_invented_content() {
    let file = "opaque_results.osl";
    write_program(
        file,
        r#"use std::binary;
use std::binary::{Format, Order};
use std::hash::{sha256, sha512};
pure fn words(data: bytes) -> List<int> ensures result.len() == data.len().div(4) && result.all(w => 0 <= w && w < 4294967296)
{ binary::unpack(data, Format::U32, Order::Little) }
pure fn first(data: bytes) -> int requires data.len() == 8 ensures result == data[0] * 256 + data[1]
{ binary::unpack(data, Format::U16, Order::Big)[0] }
pure fn wrong_first(data: bytes) -> int requires data.len() == 8 ensures result == data[0] * 256 + data[1]
{ binary::unpack(data, Format::U16, Order::Little)[0] }
pure fn any_format(data: bytes, format: Format) -> int ensures result <= data.len()
{ binary::unpack(data, format, Order::Little).len() }
pure fn packed(words: List<int>) -> bytes requires words.all(w => 0 <= w && w < 256) ensures result.len() == 4 * words.len()
{ binary::pack(words, Format::U32, Order::Big).unwrap_or(b"") }
pure fn wrong_packed(words: List<int>) -> bytes ensures result.len() == 4 * words.len()
{ binary::pack(words, Format::U32, Order::Big).unwrap_or(b"") }
pure fn bad_value(words: List<int>) -> int ensures result == 0 || words.contains(result)
{ match binary::pack(words, Format::I8, Order::Big) { Ok(_) => 0, Err(e) => e.value } }
pure fn wrong_range(value: int) -> bool requires value >= 0 && value < 200 ensures result
{ binary::pack([value], Format::I8, Order::Big).is_ok() }
pure fn digest(data: bytes) -> bytes ensures result.len() == 64 && result == sha512(data)
{ sha256(data) + sha256(data).slice(..32) }
pure fn digest_length(data: bytes) -> int ensures result == 96
{ sha256(data).len() + sha512(data).len() }
pure fn same(a: bytes, b: bytes) -> bool requires a == b ensures result
{ sha256(a + b"x") == sha256(b + b"x") }
pure fn hex(data: bytes) -> str ensures result.byte_len() == 2 * data.len()
{ data.to_hex() }
pure fn wrong_hex(data: bytes) -> str ensures result.byte_len() == data.len()
{ data.to_hex() }
pure fn bits(n: int) -> int requires 0 <= n && n < 4294967296 ensures result <= 32
{ n.bit_length() }
pure fn wrong_bits(n: int) -> int requires 0 <= n && n <= 65536 ensures result <= 16
{ n.bit_length() }
fn main() {}
"#,
    );
    let (report, code) = osso(&["prove", "--all", file]);
    assert_eq!(code, 1, "{report}");
    let verdicts = verdicts_without_locations(&report);
    for (function, is_true) in [
        ("words", true),
        ("first", true),
        ("wrong_first", false),
        ("any_format", true),
        ("packed", true),
        ("wrong_packed", false),
        ("bad_value", true),
        ("wrong_range", false),
        ("digest", false),
        ("digest_length", true),
        ("same", true),
        ("hex", true),
        ("wrong_hex", false),
        ("bits", true),
        ("wrong_bits", false),
    ] {
        let proved = format!(r#"proved: opaque_results "{function}""#);
        assert_eq!(verdicts.contains(&proved.as_str()), is_true, "{function}: {report}");
    }
}
