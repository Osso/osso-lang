use crate::diagnostic::{Diagnostic, Fix};
use crate::habits;
use crate::literal::{self, radix};
use crate::span::Span;
use osso_runtime::number::{MAX_EXPONENT, parse_exponent};

/// For an error in a string that perhaps has `{` as text.
pub const BRACE_HELP: &str =
    "`{` starts an expression in a string; for a brace, write `{{` or a raw string `r#\"...\"#`";

pub const RAW_BYTES_HELP: &str = "bytes have no raw form; write `r\"...\".to_bytes()`";

const LINE_HELP: &str = "a string and its values stay on one line: calculate a long value before the \
                         string; for a brace, write `{{`";

const BYTES_LINE_HELP: &str = "write `\"` at its end, and `\\n` for a line break; for several lines, write `r\"...\".to_bytes()`";
const QUOTE_HELP: &str = "inside the braces, a string is as outside: write `\"` without `\\`, as in \
                          `\"{list.join(\", \")}\"`";

macro_rules! tokens {
    (keywords { $($keyword:ident = $word:literal,)* } symbols { $($symbol:ident = $text:literal,)* }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Token {
            Ident, Int, Num, Float, Str, RawStr, Bytes,
            $($keyword,)*
            $($symbol,)*
            End,
        }

        impl Token {
            pub fn keyword(word: &str) -> Option<Token> {
                match word { $($word => Some(Token::$keyword),)* _ => None }
            }

            /// The token as it appears in a message.
            pub fn describe(self) -> &'static str {
                match self {
                    Token::Ident => "a name",
                    Token::Int | Token::Num | Token::Float => "a number",
                    Token::Str | Token::RawStr => "a string",
                    Token::Bytes => "a bytes literal",
                    $(Token::$keyword => concat!("`", $word, "`"),)*
                    $(Token::$symbol => concat!("`", $text, "`"),)*
                    Token::End => "the end of the file",
                }
            }
        }

        /// Group by first byte, longest first, so `..=` wins over `..`.
        const SYMBOLS: &[(&str, Token)] = &[$(($text, Token::$symbol),)*];
    };
}

tokens! {
    keywords {
        Break = "break", Const = "const", Continue = "continue", Else = "else", Enum = "enum",
        False = "false", Fn = "fn", For = "for", If = "if", Impl = "impl", In = "in", Let = "let",
        Loop = "loop", Match = "match", Mut = "mut", Pub = "pub", Pure = "pure", Return = "return",
        SelfValue = "self", SelfType = "Self", Struct = "struct", Trait = "trait",
        True = "true", Type = "type", Use = "use", While = "while", Underscore = "_",
    }
    symbols {
        Spread = "...", RangeInclusive = "..=", Range = "..", Dot = ".",
        PathSep = "::", Colon = ":",
        Arrow = "->", MinusEq = "-=", Minus = "-",
        FatArrow = "=>", EqEq = "==", Eq = "=",
        Pipe = "|>", OrOr = "||", Or = "|",
        NotEq = "!=", Not = "!", LessEq = "<=", Less = "<", GreaterEq = ">=", Greater = ">",
        AndAnd = "&&", And = "&", PlusEq = "+=", Plus = "+", StarEq = "*=", Star = "*",
        SlashEq = "/=", Slash = "/", PercentEq = "%=", Percent = "%",
        OpenParen = "(", CloseParen = ")", OpenBrace = "{", CloseBrace = "}",
        OpenBracket = "[", CloseBracket = "]", Comma = ",", Semicolon = ";",
        Question = "?", Hash = "#",
    }
}

/// For each byte, the position in `SYMBOLS` of the first symbol that starts with it.
const FIRST_SYMBOL: [u8; 256] = {
    let mut first = [SYMBOLS.len() as u8; 256];
    let mut index = SYMBOLS.len();
    while index > 0 {
        index -= 1;
        first[SYMBOLS[index].0.as_bytes()[0] as usize] = index as u8;
    }
    first
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lexeme {
    pub token: Token,
    pub span: Span,
}

#[derive(Debug, Default)]
pub struct Lexed {
    /// Always ends with `Token::End`.
    pub lexemes: Vec<Lexeme>,
    pub comments: Vec<Span>,
    pub errors: Vec<Diagnostic>,
}

/// Find possible references before parsing, including those in interpolated strings.
/// The parser decides which are real paths.
pub fn path_tails<'a>(source: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> {
    memchr::memmem::find_iter(source.as_bytes(), name.as_bytes()).filter_map(move |at| {
        let after = skip_trivia(source.get(at + name.len()..)?);
        after.strip_prefix("::").map(skip_trivia)
    })
}

fn skip_trivia(mut text: &str) -> &str {
    text = text.trim_ascii_start();
    while text.starts_with("//") {
        let Some((_, rest)) = text.split_once('\n') else { return "" };
        text = rest.trim_ascii_start();
    }
    text
}

pub fn lex(source: &str) -> Lexed {
    lex_range(source, Span::new(0, source.len()))
}

/// Lexes a part of the source, such as an interpolated expression. Spans refer to the full source.
pub fn lex_range(source: &str, range: Span) -> Lexed {
    let mut lexer = Lexer {
        source: &source[..range.end as usize],
        position: range.start as usize,
        out: Lexed::default(),
    };
    while lexer.next() {}
    lexer.out
}

struct Lexer<'a> {
    source: &'a str,
    position: usize,
    out: Lexed,
}

impl Lexer<'_> {
    fn rest(&self) -> &str {
        &self.source[self.position..]
    }

    fn byte(&self, ahead: usize) -> u8 {
        self.source.as_bytes().get(self.position + ahead).copied().unwrap_or(0)
    }

    fn push(&mut self, token: Token, start: usize) {
        self.out.lexemes.push(Lexeme { token, span: Span::new(start, self.position) });
    }

    fn skip_while(&mut self, accept: impl Fn(u8) -> bool) {
        let rest = &self.source.as_bytes()[self.position..];
        let end = rest.iter().position(|byte| !accept(*byte));
        self.position += end.unwrap_or(rest.len());
    }

    fn skip_line(&mut self) {
        let rest = self.rest().as_bytes();
        self.position += memchr::memchr(b'\n', rest).unwrap_or(rest.len());
    }

    // Keep the cursor in registers across tokens in both scanning loops.
    #[inline(always)]
    fn next(&mut self) -> bool {
        self.skip_while(|byte| byte.is_ascii_whitespace());
        let start = self.position;
        if start == self.source.len() {
            self.push(Token::End, start);
            return false;
        }
        match self.byte(0) {
            b'/' if self.byte(1) == b'/' => {
                self.skip_line();
                self.out.comments.push(Span::new(start, self.position));
            }
            b'"' => self.string(start, Token::Str),
            b'r' if is_raw_string(self.rest()) => self.raw_string(start),
            b'b' if is_raw_string(&self.rest()[1..]) => self.raw_bytes(start),
            b'b' if self.byte(1) == b'"' => {
                self.position += 1;
                self.string(start, Token::Bytes);
            }
            b'b' if self.byte(1) == b'\'' => {
                self.position += 2;
                self.byte_literal(start);
            }
            b'0'..=b'9' => self.number(start),
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                self.skip_while(is_word);
                let token = Token::keyword(&self.source[start..self.position]);
                self.push(token.unwrap_or(Token::Ident), start);
            }
            _ => self.symbol(start),
        }
        true
    }

    fn symbol(&mut self, start: usize) {
        let first = self.byte(0);
        let candidates = &SYMBOLS[FIRST_SYMBOL[first as usize] as usize..];
        // The table already matched the first byte, including the last symbol of each group.
        let found =
            candidates.iter().find(|(text, _)| text.len() == 1 || self.rest().starts_with(text));
        if let Some(&(text, token)) = found {
            self.position += text.len();
            self.push(token, start);
        } else {
            self.unexpected_character(start);
        }
    }

    fn unexpected_character(&mut self, start: usize) {
        let character = self.rest().chars().next().unwrap();
        self.position += character.len_utf8();
        if character == '\'' {
            return self.rust_quote(start);
        }
        if character == '`'
            && let Some(length) = self.rest().find('`')
        {
            self.position += length + 1;
            self.error("E0004", start, "a text has double quotes");
            let error = self.out.errors.last_mut().expect("the error is new");
            error.help =
                Some("write double quotes; the text can contain `{value}`: `\"a {value}\"`".into());
            return self.push(Token::Str, start);
        }
        let span = Span::new(start, self.position);
        if character == '@' && self.is_first_of_line(start) {
            // A decorator: the rest of the line belongs to it.
            self.skip_line();
        }
        let message = format!("unexpected character `{character}`");
        let error = Diagnostic::new("E0001", span, message);
        self.out.errors.push(match character {
            '`' => {
                error.help("a text has double quotes and can contain `{value}`: `\"a {value}\"`")
            }
            _ => match habits::replacement(character.encode_utf8(&mut [0; 4])) {
                Some(help) => error.help(help),
                None => error,
            },
        });
    }

    fn is_first_of_line(&self, start: usize) -> bool {
        self.source[..start].rsplit('\n').next().unwrap().trim().is_empty()
    }

    fn find_quote_before_lf(rest: &str) -> Option<usize> {
        let bytes = rest.as_bytes();
        for end in memchr::memchr2_iter(b'\'', b'\n', bytes) {
            if bytes[end] == b'\n' {
                return None;
            }
            let slashes = bytes[..end].iter().rev().take_while(|&&byte| byte == b'\\').count();
            if slashes.is_multiple_of(2) {
                return Some(end);
            }
        }
        None
    }

    /// The length of the one character before the `'` that ends it.
    fn quoted_length(&self) -> Option<usize> {
        let rest = self.rest();
        // The character after a `\\` can be a `'`.
        let first = rest.chars().take(1 + usize::from(rest.starts_with('\\')));
        let first: usize = first.map(char::len_utf8).sum();
        match rest.get(..2) {
            Some("\\x" | "\\u") => Self::find_quote_before_lf(rest),
            _ => rest[first..].starts_with('\'').then_some(first),
        }
    }

    /// The length of a text in single quotes. The `'` of a second lifetime is before a word.
    fn quoted_text_length(&self) -> Option<usize> {
        let rest = self.rest();
        let end = Self::find_quote_before_lf(rest)?;
        (!rest[end + 1..].starts_with(|c: char| c.is_alphanumeric() || c == '_')).then_some(end)
    }

    /// `b'a'`, the number of one byte.
    fn byte_literal(&mut self, start: usize) {
        let length = self.quoted_length();
        match length {
            Some(length) => self.position += length + 1,
            None => {
                self.skip_while(is_word);
                self.position += usize::from(self.byte(0) == b'\'');
            }
        }
        if literal::byte(&self.source[start..self.position]).is_none() {
            self.error("E0002", start, "this is not one byte");
            let error = self.out.errors.last_mut().expect("the error is new");
            error.help = Some(
                "write one ASCII character, such as `b'a'`, `b'\\n'` or `b'\\xff'`; several bytes are `b\"...\"`"
                    .into(),
            );
        }
        self.push(Token::Int, start);
    }

    /// Rust habits: `'x'` and `'a`.
    fn rust_quote(&mut self, start: usize) {
        let rest = &self.source[self.position..];
        if let Some(length) = self.quoted_length().or_else(|| self.quoted_text_length()) {
            self.position += length + 1;
            let span = Span::new(start, self.position);
            let mut error = Diagnostic::new("E0004", span, "a text has double quotes");
            if let Some(text) = literal::quote_as_text(&rest[..length]) {
                error = error.fix(span, text);
            }
            let byte = format!("b{}", span.text(self.source));
            self.out.errors.push(match literal::byte(&byte) {
                Some(_) => error.help(format!(
                    "there is no character type: this is a text, and `{byte}` is the number of the byte"
                )),
                None => error,
            });
            return self.push(Token::Str, start);
        }
        self.skip_while(is_word);
        let span = Span::new(start, self.position);
        if self.label_of_loop(span) {
            return;
        }
        let error = Diagnostic::new("E0005", span, "there are no lifetimes");
        self.out.errors.push(error.help("values have no references; remove it").fix(span, ""));
    }

    /// Rust habits: `'a: loop` and `break 'a`.
    fn label_of_loop(&mut self, span: Span) -> bool {
        const MESSAGE: &str = "a loop has no name";
        let after = self.rest().strip_prefix(':').map(str::trim_start);
        if after
            .is_some_and(|text| ["loop", "while", "for"].iter().any(|word| text.starts_with(word)))
        {
            self.position += 1;
        } else if !matches!(
            self.out.lexemes.last().map(|lexeme| lexeme.token),
            Some(Token::Break | Token::Continue)
        ) {
            return false;
        }
        if !self.out.errors.iter().any(|error| error.message == MESSAGE) {
            self.out.errors.push(Diagnostic::new("E0005", span, MESSAGE).help(
                "put the loops into a function and leave them with `return`, or test a variable after the inner loop",
            ));
        }
        true
    }

    fn error(&mut self, code: &'static str, start: usize, message: impl Into<String>) {
        let span = Span::new(start, self.position);
        self.out.errors.push(Diagnostic::new(code, span, message));
    }

    fn number(&mut self, start: usize) {
        if let Some(radix) = radix(&self.source[start..]) {
            self.position += 2;
            self.skip_while(is_word);
            let digits = &self.source[start + 2..self.position];
            let valid = digits.chars().all(|c| c == '_' || c.is_digit(radix));
            if !valid || !digits.chars().any(|c| c.is_digit(radix)) {
                self.error("E0002", start, format!("invalid base-{radix} number"));
            }
            self.push(Token::Int, start);
            return;
        }
        let token = self.decimal(start);
        let suffix = self.position;
        self.skip_while(is_word);
        if self.position > suffix {
            let text = self.source[suffix..self.position].to_string();
            self.error("E0002", suffix, format!("unknown number suffix `{text}`"));
            let last = self.out.errors.last_mut().unwrap();
            last.help = Some("numbers are `1` (int), `1.5` (num) or `1.5f` (float)".into());
        } else if token == Token::Num
            && let Some((_, exponent)) = self.source[start..suffix].split_once(['e', 'E'])
            && parse_exponent(&exponent.replace('_', "")).is_none()
        {
            let message =
                format!("an exact exponent must be from -{MAX_EXPONENT} to {MAX_EXPONENT}");
            self.error("E0002", suffix - exponent.len(), message);
        }
        self.push(token, start);
    }

    fn decimal(&mut self, start: usize) -> Token {
        let is_digit = |byte: u8| byte.is_ascii_digit() || byte == b'_';
        let mut token = Token::Int;
        self.skip_while(is_digit);
        // In `pair.0.1` each digit is a separate tuple index.
        let index = self.out.lexemes.last().is_some_and(|t| t.token == Token::Dot);
        if !index && self.byte(0) == b'.' && self.byte(1).is_ascii_digit() {
            token = Token::Num;
            self.position += 1;
            self.skip_while(is_digit);
        }
        if !index && token == Token::Int && self.has_unfinished_decimal() {
            self.position += 1;
            let span = Span::new(start, self.position);
            let error = Diagnostic::new("E0002", span, "a number needs a digit after the point");
            self.out.errors.push(error.fix(span, format!("{}0", span.text(self.source))));
            return Token::Num;
        }
        let sign = usize::from(matches!(self.byte(1), b'+' | b'-'));
        if matches!(self.byte(0), b'e' | b'E') && self.byte(1 + sign).is_ascii_digit() {
            token = Token::Num;
            self.position += 1 + sign;
            self.skip_while(is_digit);
        }
        if self.byte(0) == b'f' && !is_word(self.byte(1)) {
            token = Token::Float;
            self.position += 1;
        }
        token
    }

    /// A trailing point in `3.` needs a digit, but in `3. abs()` it starts a call.
    fn has_unfinished_decimal(&self) -> bool {
        let Some(after) = self.rest().strip_prefix('.') else { return false };
        if after.starts_with('.') {
            return false;
        }
        !skip_trivia(after).starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
    }

    /// `r"..."`, or with the same number of `#` on both sides.
    fn raw_string(&mut self, start: usize) {
        self.position += 1;
        self.skip_while(|byte| byte == b'#');
        let hashes = "#".repeat(self.position - start - 1);
        let close = format!("\"{hashes}");
        self.position += 1;
        match self.rest().find(&close) {
            Some(length) => {
                self.position += length + close.len();
                if self.rest().bytes().next().is_some_and(is_never_after_string) {
                    let end = self.position - close.len();
                    // The rest of the text is not code.
                    let line = self.rest().lines().next().unwrap_or_default();
                    self.position += line.rfind(&close).map_or(0, |last| last + close.len());
                    self.error("E0003", end, format!("this `{close}` ends the raw string"));
                    let error = self.out.errors.last_mut().expect("the error is new");
                    error.help = Some(format!(
                        "for a raw string with `{close}` in it, write one more `#` on both sides: `r#{hashes}\"...\"#{hashes}`"
                    ));
                }
            }
            None => {
                self.position = self.source.len();
                self.error("E0003", start, "this string has no end");
            }
        }
        self.push(Token::RawStr, start);
    }

    /// The Rust form `br"..."`.
    fn raw_bytes(&mut self, start: usize) {
        self.position += 1;
        let known = self.out.errors.len();
        self.raw_string(start + 1);
        if self.out.errors.len() == known {
            self.error("E0003", start, "bytes have no raw form");
            let replacement = format!("{}.to_bytes()", &self.source[start + 1..self.position]);
            let span = Span::new(start, self.position);
            let error = self.out.errors.last_mut().expect("the error is new");
            error.fix = Some(Fix { span, replacement });
        }
    }

    fn string(&mut self, start: usize, token: Token) {
        match string_end(self.source, self.position, token == Token::Str) {
            Ok(end) => self.position = end,
            Err(Unclosed::Nested(error)) => {
                self.skip_line();
                self.out.errors.push(*error);
            }
            Err(unclosed) => {
                self.skip_line();
                let is_interpolation = !matches!(unclosed, Unclosed::String);
                let (message, help) = if is_interpolation {
                    ("`{` starts a value in this string, and the value has no end", BRACE_HELP)
                } else {
                    (
                        "this string has no end on its line",
                        "write `\"` at its end, and `\\n` for a line break; only a raw string `r\"...\"` can have several lines",
                    )
                };
                self.error("E0003", start, message);
                let error = self.out.errors.last_mut().expect("the error is new");
                let line = &self.source[start..self.position];
                let contents = line.split('"').nth(1);
                error.help = Some(match unclosed {
                    Unclosed::EscapedQuote => QUOTE_HELP.into(),
                    _ if token == Token::Bytes => BYTES_LINE_HELP.into(),
                    _ if is_interpolation && breaks_in_value(line) => LINE_HELP.into(),
                    _ => help.into(),
                });
                if matches!(unclosed, Unclosed::Value) && contents.is_some_and(is_code) {
                    error.fix =
                        Some(Fix { span: Span::new(start, start), replacement: "r".into() });
                }
            }
        }
        self.push(token, start);
    }
}

/// Whether the text starts with `r"`, or with `#` between the two.
fn is_raw_string(text: &str) -> bool {
    text.strip_prefix('r').is_some_and(|rest| rest.trim_start_matches('#').starts_with('"'))
}

fn is_word(byte: u8) -> bool {
    const IS_WORD: [bool; 256] = {
        let mut table = [false; 256];
        let mut byte = 0;
        while byte < 128 {
            table[byte] = (byte as u8).is_ascii_alphanumeric() || byte as u8 == b'_';
            byte += 1;
        }
        table
    };
    IS_WORD[byte as usize]
}

/// Whether the braces in a string are part of code, as in `body { margin: 0 }`, and the string would
/// be right as a raw string. `contents` has no quote.
pub fn is_code(contents: &str) -> bool {
    !contents.contains('\\')
        && !contents.contains("}}")
        && contents.split('{').skip(1).all(|rest| rest.is_empty() || rest.starts_with([' ', '}']))
}

/// Whether the line ends in a value of its string, as in `"{list.get(`.
fn breaks_in_value(line: &str) -> bool {
    line.rsplit_once('{').is_some_and(|(_, value)| {
        value.starts_with(|first: char| first.is_alphabetic() || first == '_')
            && !value.contains(['"', '}'])
    })
}

/// Whether no code has this byte directly after a string.
fn is_never_after_string(byte: u8) -> bool {
    is_word(byte) || b"$'\"\\@`~".contains(&byte)
}

pub(crate) enum Unclosed {
    String,
    Value,
    EscapedQuote,
    Nested(Box<Diagnostic>),
}

/// The offset after the closing quote of the string that opens at `open`.
fn string_end(source: &str, open: usize, interpolates: bool) -> Result<usize, Unclosed> {
    let bytes = source.as_bytes();
    let mut at = open + 1;
    let mut line_end = None;
    while at < bytes.len() {
        match bytes[at] {
            b'\n' => break,
            b'\\' if bytes.get(at + 1) != Some(&b'\n') => at += 1,
            b'"' => return Ok(at + 1),
            b'{' if interpolates && bytes.get(at + 1) == Some(&b'{') => at += 1,
            b'{' if interpolates => {
                let end = line_end.get_or_insert_with(|| {
                    source[at..].find('\n').map_or(source.len(), |n| at + n)
                });
                at = interpolation_end(&source[..*end], at)?;
            }
            _ => {}
        }
        at += 1;
    }
    Err(Unclosed::String)
}

/// Count brace tokens, not the braces inside byte literals, raw strings or nested strings.
pub(crate) fn interpolation_end(source: &str, open: usize) -> Result<usize, Unclosed> {
    let mut lexer = Lexer { source, position: open + 1, out: Lexed::default() };
    let mut depth = 0;
    let mut group = false;
    while lexer.next() {
        let Some(lexeme) = lexer.out.lexemes.pop() else {
            // A stray backslash would make the nested string consume the outer quote
            // and could make a later block brace look like the end of this value.
            if group && source[..lexer.position].ends_with('\\') && lexer.rest().starts_with('"') {
                return Err(Unclosed::EscapedQuote);
            }
            continue;
        };
        match lexeme.token {
            Token::OpenParen | Token::OpenBracket => group = true,
            Token::OpenBrace => depth += 1,
            Token::CloseBrace if depth == 0 => return Ok(lexeme.span.start as usize),
            Token::CloseBrace => depth -= 1,
            _ => {}
        }
    }
    // Keep the inner error when it identifies the cause. A bare unfinished
    // string can instead be the outer closing quote after a missing `}`.
    if let Some(error) = lexer.out.errors.pop()
        && error.code == "E0003"
        && (error.help.as_deref() == Some(QUOTE_HELP) || error.span.text(source).starts_with('r'))
    {
        return Err(Unclosed::Nested(Box::new(error)));
    }
    Err(Unclosed::Value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(source: &str) -> Vec<(Token, &str)> {
        let lexed = lex(source);
        assert_eq!(lexed.errors, []);
        lexed.lexemes.iter().map(|l| (l.token, l.span.text(source))).collect()
    }

    #[test]
    fn path_tails_cross_comments_and_include_interpolations() {
        let source = concat!(
            "let value = std;\n",
            "use std // café\n",
            "    :: // 雪\n",
            "    math;\n",
            "let label = \"温度 {std::time}\";",
        );
        let tails: Vec<_> = path_tails(source, "std").collect();
        assert_eq!(tails, ["math;\nlet label = \"温度 {std::time}\";", "time}\";"]);
    }

    #[test]
    fn line_comments_keep_byte_spans_at_crlf_and_eof() {
        let lexed = lex("// é\r\nlet // 終");
        assert_eq!(lexed.errors, []);
        assert_eq!(lexed.comments, [Span::new(0, 6), Span::new(11, 17)]);
        assert_eq!(
            lexed.lexemes,
            [
                Lexeme { token: Token::Let, span: Span::new(7, 10) },
                Lexeme { token: Token::End, span: Span::new(17, 17) },
            ]
        );
    }

    #[test]
    fn punctuation_uses_the_longest_matching_symbol() {
        for &(symbol, token) in SYMBOLS {
            assert_eq!(texts(symbol), [(token, symbol), (Token::End, "")]);
        }
        use Token::*;
        assert_eq!(
            texts("....=|>=:="),
            [
                (Spread, "..."),
                (Dot, "."),
                (Eq, "="),
                (Pipe, "|>"),
                (Eq, "="),
                (Colon, ":"),
                (Eq, "="),
                (End, "")
            ]
        );
    }

    #[test]
    fn a_dot_belongs_to_a_number_only_before_a_digit() {
        use Token::*;
        assert_eq!(
            texts("0..10 1.max 2.5e-3 0.5f 0xff_f 0o17"),
            [
                (Int, "0"),
                (Range, ".."),
                (Int, "10"),
                (Int, "1"),
                (Dot, "."),
                (Ident, "max"),
                (Num, "2.5e-3"),
                (Float, "0.5f"),
                (Int, "0xff_f"),
                (Int, "0o17"),
                (End, ""),
            ]
        );
    }

    #[test]
    fn strings_nest_inside_interpolations() {
        let source = r###""a {f("}")} {{b" r#"{"x"}"# r##"a"#"## b"\"""###;
        assert_eq!(
            texts(source),
            [
                (Token::Str, r#""a {f("}")} {{b""#),
                (Token::RawStr, r##"r#"{"x"}"#"##),
                (Token::RawStr, r###"r##"a"#"##"###),
                (Token::Bytes, r#"b"\"""#),
                (Token::End, ""),
            ]
        );
    }

    #[test]
    fn errors_do_not_stop_the_lexer() {
        let lexed = lex("let a = 5i32; @ let s = \"open\nlet b");
        let codes: Vec<_> = lexed.errors.iter().map(|e| e.code).collect();
        assert_eq!(codes, ["E0002", "E0001", "E0003"]);
        assert_eq!(lexed.lexemes[lexed.lexemes.len() - 2].token, Token::Ident);
    }

    #[test]
    fn a_raw_string_that_ends_too_early_names_the_next_form() {
        for source in [r###"r#"<a fill="#fff">"#"###, r###"f(r#"!"#$%&'()*+"#);"###] {
            let errors = lex(source).errors;
            assert!(errors.len() == 1 && errors[0].code == "E0003", "{errors:?}");
            assert_eq!(
                errors[0].help.as_deref(),
                Some(
                    r###"for a raw string with `"#` in it, write one more `#` on both sides: `r##"..."##`"###
                )
            );
        }
        assert!(lex(r##"r#"a"# r"b""##).errors.is_empty());
    }

    #[test]
    fn escaped_quotes_in_parenthesized_interpolation_get_quote_help() {
        for (source, help) in [
            (r#""Date: {(value.replace(\"a\", \"b\"))}""#, QUOTE_HELP),
            (r#""{{(literal \"text\")}} {""#, BRACE_HELP),
            (r#""{{literal(\"text\")}} {""#, BRACE_HELP),
            (r#""{(f(r"}", \"a\"))}"); }"#, QUOTE_HELP),
            (r#""outer {f("inner {g(\"a\")}")}""#, QUOTE_HELP),
            (r#""outer {f("inner { g("a", \"b\")}")}""#, QUOTE_HELP),
        ] {
            let errors = lex(source).errors;
            let [error] = errors.as_slice() else { panic!("{source}: {errors:?}") };
            assert_eq!(error.code, "E0003", "{source}");
            assert_eq!(error.help.as_deref(), Some(help), "{source}");
            if help == QUOTE_HELP {
                assert_eq!(error.fix, None, "{source}");
            }
        }

        let raw = r#""{{literal}} {f(r"{name"#;
        let errors = lex(raw).errors;
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].span.text(raw), r#"r"{name"#);
        assert_eq!(errors[0].message, "this string has no end");

        let corrected = r#""Date: {(value.replace("a", "b"))}""#;
        assert_eq!(texts(corrected), [(Token::Str, corrected), (Token::End, "")]);
    }

    #[test]
    fn a_value_over_two_lines_names_the_line() {
        let help = |source: &str| lex(source).errors[0].help.clone().unwrap();
        assert_eq!(help("\"{a} and {name.slice(\n1, 2)}\""), LINE_HELP);
        assert_eq!(help("\"int main() {\nreturn 0; }\""), BRACE_HELP);
        assert_eq!(help("\"{\""), BRACE_HELP);
    }

    #[test]
    fn a_byte_is_a_number() {
        assert_eq!(
            texts(r"b'a' b'\'' b'\xff'"),
            [
                (Token::Int, "b'a'"),
                (Token::Int, r"b'\''"),
                (Token::Int, r"b'\xff'"),
                (Token::End, "")
            ]
        );
        for wrong in ["b'ab'", "b'é'", "b''", "b'", r"b'\q'", r"b'\u{41}'"] {
            let lexed = lex(wrong);
            assert_eq!(lexed.errors[0].code, "E0002", "{wrong}");
        }
    }

    #[test]
    fn rust_quotes_name_the_replacement() {
        let fixes = |source: &str| {
            let errors = lex(source).errors.into_iter();
            errors.map(|e| (e.code, e.fix.expect("it has a fix").replacement)).collect::<Vec<_>>()
        };
        assert_eq!(fixes("f('x', 'é')"), [("E0004", "\"x\"".into()), ("E0004", "\"é\"".into())]);
        assert_eq!(
            fixes(r#"'\n' '\'' '"' '{'"#),
            [r#""\n""#, r#""'""#, r#""\"""#, r#""{{""#].map(|text| ("E0004", text.into()))
        );
        assert_eq!(
            fixes(r"'\x41' '\u{e9}'"),
            [r#""\x41""#, r#""\u{e9}""#].map(|text| ("E0004", text.into()))
        );
        for (source, expected) in [
            ("'\n'", r#""\n""#),
            (r"'literal { and \u{41} }'", r#""literal {{ and \u{41} }}""#),
            (r"'\\u{41}'", r#""\\u{{41}}""#),
            (r#"'can\'t \"x\"'"#, r#""can't \"x\"""#),
            (r"'\xc3\xa9'", r#""\xc3\xa9""#),
        ] {
            assert_eq!(fixes(source), [("E0004", expected.into())]);
            assert!(lex(expected).errors.is_empty());
        }
        for source in [r"'\xff'", r"'\u{110000}'", r"'\{'"] {
            let errors = lex(source).errors;
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].code, "E0004");
            assert!(errors[0].fix.is_none());
        }
        assert_eq!(fixes("x: &'a str"), [("E0005", String::new())]);
        assert_eq!(fixes("<'a>(&'a str)"), [("E0005", String::new()), ("E0005", String::new())]);
        for line_end in ["\n", "\r\n"] {
            assert_eq!(
                fixes(&format!("x: &'abc str{line_end}'\\x41'")),
                [("E0005", String::new()), ("E0004", r#""\x41""#.into())]
            );
        }
        assert_eq!(fixes("print('two {words}');"), [("E0004", "\"two {{words}}\"".into())]);
        assert_eq!(fixes("3.;"), [("E0002", "3.0".into())]);
        assert_eq!(fixes("0..3; 1.max(2);"), []);
    }

    #[test]
    fn examples_have_no_lexical_errors() {
        let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/../examples");
        let mut count = 0;
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|extension| extension == "osl") {
                let source = std::fs::read_to_string(&path).unwrap();
                assert_eq!(lex(&source).errors, [], "{}", path.display());
                count += 1;
            }
        }
        assert!(count >= 10, "found only {count} examples");
    }
}
