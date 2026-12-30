mod expression;
mod item;
mod pattern;
mod types;

use crate::ast::{Module, Name, Path};
use crate::diagnostic::Diagnostic;
use crate::habits;
use crate::lexer::{BRACE_HELP, Lexeme, RAW_BYTES_HELP, Token, lex, lex_range};
use crate::span::{Lines, Span};

pub struct Parsed {
    pub module: Module,
    pub comments: Vec<Span>,
    pub errors: Vec<Diagnostic>,
}

/// Parses one file. The parser reports every independent error and returns the items it understood.
pub fn parse(source: &str) -> Parsed {
    let lexed = lex(source);
    let mut parser = Parser::new(source, lexed.lexemes, lexed.errors);
    let module = parser.module();
    parser.errors.sort_by_key(|error| error.span.start);
    // After a string without an end, text and code change places, so later errors say nothing.
    if let Some(open) = parser.errors.iter().position(|error| error.code == "E0003") {
        parser.errors.truncate(open + 1);
    }
    Parsed { module, comments: lexed.comments, errors: parser.errors }
}

const FORMAT_HELP: &str = "use a method: `{name.pad_end(8)}`, `{count.show().pad_start(8)}` or \
     `{price.fixed(2)}`; for a brace, write `{{` or a raw string `r#\"...\"#`";
/// The code of an assignment in the place of a value.
const ASSIGNED_VALUE: &str = "E0155";
/// The code of `self` in the names of an import.
const IMPORTED_SELF: &str = "E0161";
/// The syntax errors with one certain meaning. `fmt` applies their fixes.
pub const CERTAIN: [&str; 2] = [ASSIGNED_VALUE, IMPORTED_SELF];

/// An error with one of the codes in `CERTAIN`.
fn certain(code: &'static str, span: Span, message: &str) -> Diagnostic {
    Diagnostic::new(code, span, message).help("`osso fmt` does this in each place")
}

/// The error is already in `Parser::errors`; the caller recovers or passes it on.
struct Failed;
type Parse<T> = Result<T, Failed>;

struct Parser<'a> {
    source: &'a str,
    lexemes: Vec<Lexeme>,
    position: usize,
    /// Byte position of the `=` left after a generic list consumed the `>` of `>=`.
    split_equals: Option<u32>,
    errors: Vec<Diagnostic>,
    /// Byte offsets in lexer order for the current token stream only.
    wrong_characters: Vec<u32>,
    /// False at the top level of an `if`, `while`, `match` or `for` head, where `{` opens the body.
    records_allowed: bool,
    /// Holes seen in the current pipe step; `None` outside a step.
    holes: Option<Vec<Span>>,
    /// Whether the current closure had a `?`.
    has_try: bool,
    /// Look up indentation only when recovering from a missing closing brace.
    function_start: Span,
    /// A previously reported missing brace cannot explain a later declaration's error.
    brace_search_start: u32,
    lines: std::cell::OnceCell<Lines<'a>>,
    /// Whether the parser left a wrong type and now reads the rest of it as items.
    is_in_wrong_type: bool,
    /// The keywords that the program uses as names. The error at the first use says so.
    keyword_names: Vec<&'a str>,
}

fn wrong_characters(errors: &[Diagnostic]) -> Vec<u32> {
    errors.iter().filter(|e| e.code == "E0001").map(|e| e.span.start).collect()
}

impl<'a> Parser<'a> {
    fn new(source: &'a str, lexemes: Vec<Lexeme>, errors: Vec<Diagnostic>) -> Self {
        Self {
            source,
            lexemes,
            position: 0,
            split_equals: None,
            wrong_characters: wrong_characters(&errors),
            errors,
            records_allowed: true,
            holes: None,
            has_try: false,
            function_start: Span::new(0, 0),
            brace_search_start: 0,
            lines: std::cell::OnceCell::new(),
            is_in_wrong_type: false,
            keyword_names: Vec::new(),
        }
    }

    fn peek(&self) -> Token {
        self.ahead(0)
    }

    fn ahead(&self, distance: usize) -> Token {
        self.lexemes.get(self.position + distance).map_or(Token::End, |lexeme| lexeme.token)
    }

    fn span(&self) -> Span {
        self.lexemes[self.position].span
    }

    fn previous(&self) -> Span {
        if let Some(end) = self.split_equals
            && end == self.span().start
        {
            return Span { start: end - 1, end };
        }
        self.lexemes[self.position.saturating_sub(1)].span
    }

    /// From `start` to the last consumed token.
    fn since(&self, start: Span) -> Span {
        start.to(self.previous())
    }

    fn text(&self) -> &'a str {
        self.span().text(self.source)
    }

    /// Consumes the current token. `End` stays current.
    fn advance(&mut self) -> Span {
        let span = self.span();
        if self.peek() != Token::End {
            self.position += 1;
        }
        span
    }

    fn eat(&mut self, token: Token) -> bool {
        let found = self.peek() == token;
        if found {
            self.advance();
        }
        found
    }

    fn at_word(&self, word: &str) -> bool {
        self.peek() == Token::Ident && self.text() == word
    }

    fn report(&mut self, diagnostic: Diagnostic) {
        if !(matches!(diagnostic.code, "E0100" | "E0101") && self.is_after_wrong_character()) {
            self.errors.push(diagnostic);
        }
    }

    /// Whether the lexer reported and left out a character just before the current token.
    fn is_after_wrong_character(&self) -> bool {
        let start = if self.position == 0 { 0 } else { self.previous().end };
        let next = self.wrong_characters.partition_point(|at| *at < start);
        self.wrong_characters.get(next).is_some_and(|at| *at < self.span().start)
    }

    fn fail<T>(&mut self, diagnostic: Diagnostic) -> Parse<T> {
        self.report(diagnostic);
        Err(Failed)
    }

    /// The help for a `{` before the current token that has no `}`. The indentation shows which one it
    /// is: a `}` belongs to a line that starts in the same column or a later one.
    fn open_brace_help(&self) -> Option<String> {
        let mut open: Vec<Span> = Vec::new();
        let mut before = self.brace_search_start as usize;
        let mut unclosed = None;
        let tokens = &self.lexemes[..self.position];
        let first = tokens.partition_point(|token| token.span.start < self.brace_search_start);
        for Lexeme { token, span } in &tokens[first..] {
            match token {
                Token::OpenBrace => open.push(*span),
                Token::CloseBrace => {
                    let brace = open.pop()?;
                    let is_first = self.source[before..span.start as usize].contains('\n');
                    if is_first && self.column_at(brace) > self.column_at(*span) {
                        unclosed = unclosed.or(Some(brace));
                    }
                }
                _ => {}
            }
            before = span.end as usize;
        }
        let last = open.pop()?;
        Some(self.brace_line(unclosed.unwrap_or(last)))
    }

    fn brace_line(&self, brace: Span) -> String {
        let lines = self.lines.get_or_init(|| Lines::new(self.source));
        let (line, _) = lines.line_column(brace.start);
        format!("the `{{` in line {line} has no `}}`")
    }

    /// Whether this is a later use of a keyword as a name, which has an error already.
    fn is_at_keyword_name(&self) -> bool {
        let before = self.position.checked_sub(1).map(|_| self.previous().text(self.source));
        self.keyword_names.iter().any(|name| *name == self.text() || Some(*name) == before)
    }

    fn unexpected<T>(&mut self, wanted: &str) -> Parse<T> {
        let is_in_text =
            self.peek() == Token::End && (self.span().start as usize) < self.source.len();
        let found = if is_in_text { "`}`" } else { self.peek().describe() };
        let error =
            Diagnostic::new("E0100", self.span(), format!("expected {wanted}, found {found}"));
        if matches!(wanted, "a name" | "a pattern") && Token::keyword(self.text()).is_some() {
            let name = self.text();
            self.keyword_names.push(name);
        } else if self.is_at_keyword_name() {
            return Err(Failed);
        }
        let open = if self.peek() == Token::End { self.open_brace_help() } else { None };
        if let Some(help) = open.or_else(|| self.keyword_help(wanted)) {
            return self.fail(error.help(help));
        }
        let is_type = wanted == "a type" && self.text() != "?";
        let starts_body = matches!(
            self.peek(),
            Token::Colon | Token::Ident | Token::Return | Token::Break | Token::Continue
        );
        self.fail(match self.habit() {
            _ if is_type && self.text() == "!" => error.help("write `Never`"),
            _ if is_type && self.peek() == Token::Underscore => {
                error.help("write the whole type; only a variable can leave its type out")
            }
            _ if is_type => error,
            Some(help) => error.help(help),
            None if wanted == Token::OpenBrace.describe() && starts_body => {
                error.help("put the body in braces: `{ ... }`")
            }
            None => error,
        })
    }

    /// The type of the literal that starts at a distance; `int` for all that is not a literal.
    fn type_of_literal(&self, distance: usize) -> String {
        let simple = match self.ahead(distance) {
            Token::Str | Token::RawStr => "str",
            Token::Bytes => "bytes",
            Token::True | Token::False => "bool",
            Token::Num => "num",
            Token::Float => "float",
            Token::Minus => return self.type_of_literal(distance + 1),
            Token::OpenBracket => {
                let first = self.type_of_literal(distance + 1);
                return match self.ahead(distance + 2) {
                    Token::Colon => format!("Map<{first}, {}>", self.type_of_literal(distance + 3)),
                    _ => format!("List<{first}>"),
                };
            }
            _ => "int",
        };
        simple.into()
    }

    /// The help for a keyword where a name must be.
    fn keyword_help(&self, wanted: &str) -> Option<String> {
        match (wanted, self.peek()) {
            (_, Token::Hash)
                if self.lexemes[self.position.saturating_sub(1)].token == Token::RawStr =>
            {
                Some("a raw string ends with as many `#` as it starts with: `r#\"...\"#`".into())
            }
            ("`:`", Token::Ident) => {
                let (first, second) = (self.previous().text(self.source), self.text());
                let is_type_first =
                    matches!(first, "int" | "num" | "float" | "bool" | "str" | "string" | "bytes");
                let (name, ty) = if is_type_first { (second, first) } else { (first, second) };
                Some(format!("write the name, `:` and the type: `{name}: {ty}`"))
            }
            ("`:`", Token::OpenParen) => Some(match self.previous().text(self.source) {
                "new" | "constructor" | "init" => {
                    "write a function that gives the value: `fn new(x: int) -> Self { ... }`".into()
                }
                name => format!("a method starts with `fn`: `fn {name}(self) {{ ... }}`"),
            }),
            ("a type", Token::OpenBrace) => {
                Some("a map is `Map<str, int>`; for named fields, declare a `struct`".into())
            }
            ("a type", Token::Star) => Some("there are no pointers; write the type itself".into()),
            ("a pattern", Token::Range) => {
                Some("write `_` for each value that you do not use, such as `Name(_, _)`".into())
            }
            ("an expression", Token::Else) => {
                Some("`else` follows the `}` of an `if`: `if a { ... } else { ... }`".into())
            }
            ("a pattern", Token::Else) => Some("write `_ => ...` for all other values".into()),
            ("`in`", Token::Comma) => {
                Some("write `for (index, value) in list.enumerate() { ... }`".into())
            }
            ("`=>`", Token::Colon) => Some("write `pattern => result,`".into()),
            ("`=>`", Token::Comma) => Some("join patterns with `|`: `1 | 2 => result,`".into()),
            (
                "`=>`",
                Token::Less
                | Token::LessEq
                | Token::Greater
                | Token::GreaterEq
                | Token::EqEq
                | Token::NotEq,
            ) => Some("write the condition after `if`: `x if x > 1 => result,`".into()),
            ("`,` or `}`", Token::Semicolon) => Some("write `,` instead of `;`".into()),
            ("an expression", Token::Eq)
                if matches!(self.previous().text(self.source), "||" | "&&") =>
            {
                Some("write the whole assignment: `x = x || y;`".into())
            }
            ("an expression", Token::Fn) => {
                Some("write a closure: `x => x + 1` or `(a, b) => { ... }`".into())
            }
            ("`:`", Token::Comma | Token::CloseParen) => Some(format!(
                "write the type of the parameter: `{}: int`",
                self.previous().text(self.source)
            )),
            ("`:`", Token::Eq) => {
                let ty = self.type_of_literal(1);
                let name = self.previous().text(self.source);
                Some(format!("write the type: `{name}: {ty} = ...`"))
            }
            ("a method or `}`", Token::Eq) => Some(
                "a variant has no number; write a method that gives it, with `match self { ... }`"
                    .into(),
            ),
            ("a method or `}`", token)
                if token != Token::Ident && self.previous().text(self.source) == "}" =>
            {
                Some("the `}` before this ended a method; one `}` is probably too many".into())
            }
            ("a type", Token::OpenBracket) => Some("write a list type: `List<T>`".into()),
            ("a type", Token::Eq) => Some("write `let name = value;`, without `:`".into()),
            ("`=`", Token::Comma) => Some("write `let (a, b) = ...;`".into()),
            ("`in`", Token::Ident) => Some("write `for x in values { ... }`".into()),
            ("a pattern", Token::OpenBrace) => {
                Some("write the name of the struct: `Point { x, y }`".into())
            }
            ("a pattern", Token::Let) => {
                Some("a loop goes over values: `for i in 0..n { ... }`".into())
            }
            ("`]`", Token::Colon) => Some("write `list.slice(0..n)`".into()),
            ("a type", Token::Mut) => Some(
                "in a parameter, write `mut` before the name, as in `mut items: List<int>`. A \
                 function value cannot have `mut` parameters; use a trait method for that"
                    .into(),
            ),
            ("a name" | "a pattern", token)
                if token != Token::Underscore && Token::keyword(self.text()).is_some() =>
            {
                Some(format!("`{}` is a keyword; use another name", self.text()))
            }
            _ => None,
        }
    }

    fn expect(&mut self, token: Token) -> Parse<Span> {
        if self.peek() == token {
            return Ok(self.advance());
        }
        self.unexpected(token.describe())
    }

    /// The help for a word of another language at the current token or just before it.
    fn habit(&self) -> Option<&'static str> {
        let before = match self.position {
            0 => "",
            _ => self.previous().text(self.source),
        };
        match (before, self.text()) {
            ("==" | "!=", "=") => Some("write `==` or `!=`; both compare values, not places"),
            ("f", text) if text.starts_with('"') => {
                Some("remove `f`; every text can contain `{value}`")
            }
            ("br" | "rb", text) if text.starts_with(['"', '#']) => Some(RAW_BYTES_HELP),
            (_, "[") if self.ahead(1) == Token::CloseBracket => {
                Some("write a list type: `List<T>`")
            }
            ("pub", "#") => Some("attributes come before `pub`"),
            ("+", "+") | ("=", "+") => Some("write `n += 1`"),
            (_, "+") if self.ahead(1) == Token::Plus => Some("write `n += 1`"),
            ("<", ">") => Some("write `!=`"),
            (_, ":") if self.ahead(1) == Token::Eq => {
                Some("write `let name = value;` for a new variable, or `name = value;`")
            }
            (_, ".") if self.ahead(1) == Token::Int => {
                Some("write a digit before the point: `0.5`")
            }
            ("}", "while") => Some("write `loop { ... if !condition { break; } }`"),
            ("int" | "num" | "float" | "bool" | "str" | "string" | "auto" | "val", _)
                if self.peek() == Token::Ident && self.ahead(1) == Token::Eq =>
            {
                Some("write `let name = value;`")
            }
            ("}", "+" | "*" | "/" | "%" | "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||") => {
                Some("a statement or an arm ends at the `}` of its block; put the block in `(...)`")
            }
            ("<", "<") => Some("write `a.shift_left(b)`"),
            (">", ">") => Some("write `a.shift_right(b)`"),
            (_, "|") => Some(
                "errors with `|` stand only after `!`, such as `int ! A | B`, or in `type Name = A | B;`. \
                 For the bits of two ints, write `a.bit_or(b)`",
            ),
            (_, "if") => Some("write `if condition { a } else { b }`"),
            (_, "for") => Some("write `list.map(x => ...)` and `list.filter(x => ...)`, or a loop"),
            ("assert", _) => Some("write `assert(condition);`"),
            ("print", _) => Some("write `print(value);`"),
            (")", ":") => Some("write `-> Type` for the result, and `{ ... }` for the body"),
            (before, text) => habits::replacement(text).or_else(|| habits::replacement(before)),
        }
    }

    /// Reports a missing `;` after the previous token and continues after the statement.
    fn expect_semicolon(&mut self) {
        if !self.eat(Token::Semicolon) {
            let end = self.previous().end as usize;
            let at = Span::new(end, end);
            let found = self.peek().describe();
            let error = Diagnostic::new("E0101", at, format!("expected `;`, found {found}"));
            // On the same line, the next token is more often a part of a wrong expression.
            let next = self.span().start as usize;
            let is_new_line = self.source[end..next].contains('\n');
            let comment = self.source[end..next].lines().next().unwrap_or("").trim();
            self.report(match self.habit() {
                _ if comment.starts_with("//") && comment.ends_with(';') => error.help(
                    "`//` starts a comment; for a division that rounds down, write `a.div(b)`",
                ),
                _ if self.peek() == Token::End => error.help("add `;` and the missing `}`"),
                _ if is_new_line => error.fix(at, ";"),
                Some(help) => error.help(help),
                None if self.peek() == Token::CloseBrace => error.fix(at, ";"),
                None if self.peek() == Token::Colon => error.help("a map is `[\"key\": value]`"),
                None => error.help("a statement ends with `;`"),
            });
            if !is_new_line {
                self.skip_rest_of_statement();
            }
        }
    }

    /// The number of bytes before the first word of the line of this token.
    fn column_at(&self, token: Span) -> usize {
        let before = self.source[..token.start as usize].rfind('\n').map_or(0, |end| end + 1);
        let line = &self.source[before..token.end as usize];
        line.len() - line.trim_start().len()
    }

    fn is_first_of_line(&self) -> bool {
        let gap = self.previous().end as usize..self.span().start as usize;
        self.source[gap].contains('\n')
    }

    /// The rest of a wrong line gives only errors that follow from the first one.
    fn skip_rest_of_statement(&mut self) {
        let start = self.position;
        self.skip_until(|parser| {
            matches!(parser.peek(), Token::Semicolon | Token::CloseBrace | Token::Let)
                || (parser.position > start && parser.is_first_of_line())
        });
        self.eat(Token::Semicolon);
    }

    fn name(&mut self) -> Parse<Name> {
        if self.peek() != Token::Ident {
            return self.unexpected("a name");
        }
        Ok(self.any_name())
    }

    /// Takes the current token as a name, also when it is `self` or `Self`.
    fn any_name(&mut self) -> Name {
        let text = self.text().into();
        Name { text, span: self.advance() }
    }

    fn path(&mut self) -> Parse<Path> {
        let first = match self.peek() {
            Token::SelfType => self.any_name(),
            _ => self.name()?,
        };
        let start = first.span;
        let mut segments = vec![first];
        while self.peek() == Token::PathSep && self.ahead(1) == Token::Ident {
            self.advance();
            segments.push(self.name()?);
        }
        Ok(Path { segments, span: self.since(start) })
    }

    /// Parses `x, y, z` with an optional last comma, up to and including `close`.
    fn list<T>(
        &mut self,
        close: Token,
        mut item: impl FnMut(&mut Self) -> Parse<T>,
    ) -> Parse<Vec<T>> {
        let mut items = Vec::new();
        while !self.eat_close(close) {
            items.push(item(self)?);
            if !self.eat(Token::Comma) {
                if !self.eat_close(close) {
                    return self.unexpected(&format!("`,` or {}", close.describe()));
                }
                break;
            }
        }
        Ok(items)
    }

    fn eat_close(&mut self, close: Token) -> bool {
        if close != Token::Greater || self.peek() != Token::GreaterEq {
            return self.eat(close);
        }
        // Leave `=` for the initializer without shifting the rest of the token vector.
        let current = &mut self.lexemes[self.position];
        current.token = Token::Eq;
        current.span.start += 1;
        self.split_equals = Some(current.span.start);
        true
    }

    /// Runs `parse` inside brackets, where records are allowed again.
    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parse<T>) -> Parse<T> {
        self.with_records(true, parse)
    }

    fn with_records<T>(
        &mut self,
        allowed: bool,
        parse: impl FnOnce(&mut Self) -> Parse<T>,
    ) -> Parse<T> {
        let saved = std::mem::replace(&mut self.records_allowed, allowed);
        let result = parse(self);
        self.records_allowed = saved;
        result
    }

    /// Skips to a token that `stop` accepts, outside any bracket opened on the way.
    fn skip_until(&mut self, stop: impl Fn(&Self) -> bool) {
        let mut depth = 0usize;
        while self.peek() != Token::End && !(depth == 0 && stop(self)) {
            match self.peek() {
                Token::OpenBrace | Token::OpenParen | Token::OpenBracket => depth += 1,
                Token::CloseBrace | Token::CloseParen | Token::CloseBracket => {
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
            self.advance();
        }
    }

    /// Parses an expression embedded in a string literal, sharing errors and hole tracking.
    fn embedded<T>(&mut self, range: Span, parse: impl FnOnce(&mut Self) -> Parse<T>) -> Parse<T> {
        let lexed = lex_range(self.source, range);
        let outer = std::mem::replace(&mut self.wrong_characters, wrong_characters(&lexed.errors));
        self.errors.extend(lexed.errors);
        let lexemes = std::mem::replace(&mut self.lexemes, lexed.lexemes);
        let position = std::mem::replace(&mut self.position, 0);
        let result = self.nested(|parser| {
            let value = parse(parser)?;
            match parser.peek() {
                Token::End => Ok(value),
                Token::Colon => {
                    let error =
                        Diagnostic::new("E0100", parser.span(), "a value in a text has no format");
                    // `{name: 2}` is text of another language, `{name:>8}` is a format of Rust or Python.
                    let is_text = parser.source[parser.span().end as usize..].starts_with(' ');
                    parser.fail(error.help(if is_text { BRACE_HELP } else { FORMAT_HELP }))
                }
                _ => parser.unexpected("`}`"),
            }
        });
        self.lexemes = lexemes;
        self.wrong_characters = outer;
        self.position = position;
        result
    }
}

#[cfg(test)]
mod tests;
