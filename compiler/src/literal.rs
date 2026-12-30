//! The values of literals in the source.

use crate::ast::Literal;
use crate::ir::Constant;

/// Decodes the text between the quotes. An interpolating string also has `{{` and `}}`.
/// The lexer accepted the text, but not every escape; an unknown one is an error.
pub fn decode(text: &str, interpolates: bool) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        rest = &rest[character.len_utf8()..];
        match character {
            '\\' => rest = escape(rest, &mut out)?,
            '{' | '}' if interpolates && rest.starts_with(character) => {
                rest = &rest[1..];
                out.push(character as u8);
            }
            _ => out.extend(character.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    Ok(out)
}

/// Converts the contents of single quotes to a text literal without interpolation.
pub(crate) fn quote_as_text(mut rest: &str) -> Option<String> {
    let mut quoted = String::from("\"");
    let mut decoded = Vec::new();
    while let Some(ch) = rest.chars().next() {
        if let Some(tail) = rest.strip_prefix(r"\'") {
            rest = tail;
            quoted.push('\'');
            decoded.push(b'\'');
            continue;
        }
        let tail = &rest[ch.len_utf8()..];
        if ch == '\\' {
            let after = escape(tail, &mut decoded).ok()?;
            quoted.push_str(&rest[..rest.len() - after.len()]);
            rest = after;
            continue;
        }
        match ch {
            '{' => quoted.push_str("{{"),
            '}' => quoted.push_str("}}"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            _ => quoted.push(ch),
        }
        decoded.extend(ch.encode_utf8(&mut [0; 4]).as_bytes());
        rest = tail;
    }
    std::str::from_utf8(&decoded).ok()?;
    quoted.push('"');
    Some(quoted)
}

/// Decodes one escape after its `\\` and returns the text after it.
fn escape<'a>(text: &'a str, out: &mut Vec<u8>) -> Result<&'a str, String> {
    let kind = text.chars().next().unwrap_or(' ');
    let rest = &text[kind.len_utf8().min(text.len())..];
    let simple = match kind {
        'n' => b'\n',
        'r' => b'\r',
        't' => b'\t',
        '0' => 0,
        '\\' => b'\\',
        '"' => b'"',
        'x' => {
            let byte = rest.get(..2).and_then(hex_value).ok_or("`\\x` needs two hex digits")?;
            out.push(byte as u8);
            return Ok(&rest[2..]);
        }
        'u' => {
            let inner = rest.strip_prefix('{').and_then(|rest| rest.split_once('}'));
            let (digits, rest) = inner.ok_or_else(|| {
                // JSON and most languages write exactly four digits.
                let four = rest.get(..4).and_then(hex_value);
                format!("write a character as `\\u{{{:x}}}`", four.unwrap_or(0x1f600))
            })?;
            let character = hex_value(digits)
                .and_then(char::from_u32)
                .ok_or_else(|| format!("`{digits}` is not a character"))?;
            out.extend(character.encode_utf8(&mut [0; 4]).as_bytes());
            return Ok(rest);
        }
        '{' | '}' => {
            return Err(format!(
                "a brace has no `\\`: write `{kind}{kind}` in a text and `{kind}` in bytes"
            ));
        }
        _ => {
            return Err(format!(
                "there is no escape `\\{kind}`; write `\\\\{kind}`, or a text without escapes: `r\"...\"`"
            ));
        }
    };
    out.push(simple);
    Ok(rest)
}

fn hex_value(digits: &str) -> Option<u32> {
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// The value of a string without interpolation. `text` is the source between the quotes.
pub fn string(text: &str) -> Constant {
    let bytes = decode(text, true).expect("the parser checked it");
    Constant::Str(String::from_utf8(bytes).expect("the parser checked it").into())
}

/// A signed pattern spans two tokens. Line comments end before the line of the
/// number, which can itself contain a space, as in `-b' '`.
pub fn after_minus(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('-')?;
    let number = rest.rsplit_once('\n').map_or(rest, |(_, last)| last);
    Some(number.trim_start())
}

/// Changes the sign of a normalized exact literal.
pub fn negate_number(text: &str) -> Box<str> {
    match text.strip_prefix('-') {
        Some(positive) => positive.into(),
        None => format!("-{text}").into(),
    }
}

/// The value of a literal. `text` is its source.
pub fn constant(literal: Literal, text: &str) -> Constant {
    match literal {
        Literal::Int | Literal::Num => Constant::Number(match after_minus(text) {
            Some(text) => format!("-{}", plain_number(text)).into(),
            None => plain_number(text).into(),
        }),
        Literal::Float => {
            let negative = after_minus(text);
            let digits = negative.unwrap_or(text).replace('_', "");
            let value: f64 = digits.trim_end_matches('f').parse().expect("the lexer checked it");
            let signed = if negative.is_some() { -value } else { value };
            Constant::Float(signed.to_bits())
        }
        Literal::RawStr => {
            let text = text.trim_start_matches('r');
            let marks = text.find('"').expect("the lexer checked it") + 1;
            Constant::Str(text[marks..text.len() - marks].into())
        }
        Literal::Bytes => {
            let bytes = decode(&text[2..text.len() - 1], false).expect("the checker checked it");
            Constant::Bytes(bytes.into())
        }
        Literal::Bool(value) => Constant::Bool(value),
    }
}

/// The base of a number that starts with `0x`, `0o` or `0b`.
pub fn radix(number: &str) -> Option<u32> {
    match number.get(..2) {
        Some("0x") => Some(16),
        Some("0o") => Some(8),
        Some("0b") => Some(2),
        _ => None,
    }
}

/// The value of `b'a'`, if it is one byte. `text` is its source.
pub fn byte(text: &str) -> Option<u8> {
    let inner = text.strip_prefix("b'")?.strip_suffix('\'')?;
    if inner == r"\'" {
        return Some(b'\'');
    }
    if !inner.is_ascii() || inner.starts_with(r"\u") {
        return None;
    }
    match decode(inner, false).ok()?[..] {
        [byte] => Some(byte),
        _ => None,
    }
}

/// Decimal digits without `_`. A number with another base becomes decimal.
fn plain_number(text: &str) -> String {
    if text.starts_with("b'") {
        return byte(text).expect("the lexer checked it").to_string();
    }
    let text = text.replace('_', "");
    let Some(radix) = radix(&text) else { return text };
    // The digits have no size limit, so this works digit by digit on a decimal number.
    let mut decimal = vec![0u8];
    for digit in text[2..].chars() {
        let mut carry = digit.to_digit(radix).expect("the lexer checked it");
        for place in &mut decimal {
            let value = u32::from(*place) * radix + carry;
            *place = (value % 10) as u8;
            carry = value / 10;
        }
        while carry > 0 {
            decimal.push((carry % 10) as u8);
            carry /= 10;
        }
    }
    decimal.iter().rev().map(|place| (b'0' + place) as char).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_give_their_characters() {
        assert_eq!(decode(r#"a\n\"\x41\u{e9}{{b}}"#, true).unwrap(), "a\n\"Aé{b}".as_bytes());
        assert_eq!(decode("{{", false).unwrap(), b"{{");
        for wrong in [r"\q", r"\x4", r"\u{110000}", r"\u41", "\\"] {
            assert!(decode(wrong, true).is_err(), "{wrong}");
        }
    }

    #[test]
    fn numbers_become_decimal() {
        assert_eq!(plain_number(r"b'\n'"), "10");
        assert_eq!(plain_number("1_000.5"), "1000.5");
        assert_eq!(plain_number("0xff"), "255");
        assert_eq!(plain_number("0b1010"), "10");
        assert_eq!(plain_number("0o600"), "384");
        assert!(decode(r"a\{", true).unwrap_err().contains("write `{{` in a text"));
        assert_eq!(plain_number("0xffffffffffffffffffff"), "1208925819614629174706175");
        assert_eq!(constant(Literal::RawStr, r##"r#"a"b"#"##), Constant::Str("a\"b".into()));
        assert_eq!(constant(Literal::RawStr, r###"r##""#"##"###), Constant::Str("\"#".into()));
    }
}
