use super::{Parse, Parser};
use crate::ast::{FieldPattern, Literal, Pattern, PatternKind, RangeEnd, StringPart};
use crate::diagnostic::Diagnostic;
use crate::lexer::Token;

impl Parser<'_> {
    pub(super) fn pattern(&mut self) -> Parse<Pattern> {
        let first = self.single_pattern()?;
        if self.peek() != Token::Or {
            return Ok(first);
        }
        let start = first.span;
        let mut choices = vec![first];
        while self.eat(Token::Or) {
            choices.push(self.single_pattern()?);
        }
        Ok(Pattern { kind: PatternKind::Or(choices), span: self.since(start) })
    }

    /// Reports a `mut` before a part of a pattern, and continues after it.
    fn refuse_mut(&mut self) {
        let span = self.span();
        if !self.eat(Token::Mut) {
            return;
        }
        let name = if self.peek() == Token::Ident { self.text() } else { "part" };
        let help = format!("bind `{name}` without `mut`, then write `let mut {name} = {name};`");
        self.report(Diagnostic::new("E0100", span, "a pattern has no `mut`").help(help));
    }

    fn single_pattern(&mut self) -> Parse<Pattern> {
        self.refuse_mut();
        let start = self.span();
        let kind = match self.peek() {
            Token::Underscore if self.ahead(1) == Token::Colon => {
                let name = self.any_name();
                self.advance();
                PatternKind::Binding { name, ty: Some(self.ty()?) }
            }
            Token::Underscore => {
                self.advance();
                PatternKind::Wildcard
            }
            Token::Minus | Token::Int | Token::Num | Token::Float => self.number_pattern()?,
            Token::Str => self.string_pattern()?,
            Token::RawStr => self.literal_pattern(Literal::RawStr),
            Token::Bytes => {
                let span = self.span();
                if let Some(contents) = self.string_contents(span, 2) {
                    self.check_escapes(contents, true);
                }
                self.literal_pattern(Literal::Bytes)
            }
            Token::True => self.literal_pattern(Literal::Bool(true)),
            Token::False => self.literal_pattern(Literal::Bool(false)),
            Token::OpenParen => {
                self.advance();
                PatternKind::Group(self.list(Token::CloseParen, Self::pattern)?)
            }
            Token::Ident | Token::SelfType => self.named_pattern()?,
            Token::OpenBracket => {
                let error = Diagnostic::new("E0156", self.span(), "a list has no pattern");
                self.report(error.help(
                    "use a condition, such as `items.is_empty()`, or match on `items.first()`",
                ));
                self.skip_brackets();
                PatternKind::Wildcard
            }
            _ => return self.unexpected("a pattern"),
        };
        Ok(Pattern { kind, span: self.since(start) })
    }

    /// Continues after the `]` of the `[` here.
    fn skip_brackets(&mut self) {
        let mut depth = 0;
        while self.peek() != Token::End {
            match self.peek() {
                Token::OpenBracket => depth += 1,
                Token::CloseBracket => depth -= 1,
                _ => {}
            }
            self.advance();
            if depth == 0 {
                return;
            }
        }
    }

    fn literal_pattern(&mut self, literal: Literal) -> PatternKind {
        self.advance();
        PatternKind::Literal(literal)
    }

    fn string_pattern(&mut self) -> Parse<PatternKind> {
        let span = self.advance();
        let before = self.errors.len();
        let parts = self.string_parts(span)?;
        // An error about the text says already what the writer wanted, as in `"{" | "}"`.
        if self.errors.len() == before
            && parts.iter().any(|part| matches!(part, StringPart::Value(_)))
        {
            self.report(
                Diagnostic::new("E0120", span, "a string pattern cannot have an interpolation")
                    .help("bind the value and compare it in a guard: `text if text == \"...\" =>`"),
            );
        }
        Ok(PatternKind::String)
    }

    fn number_pattern(&mut self) -> Parse<PatternKind> {
        let start = self.span();
        let literal = self.signed_number()?;
        let first = self.since(start);
        if !self.starts_range() {
            return Ok(PatternKind::Literal(literal));
        }
        self.range_pattern(RangeEnd::Number(first), literal)
    }

    fn starts_range(&self) -> bool {
        matches!(self.peek(), Token::Range | Token::RangeInclusive)
    }

    /// The part of a range pattern from the `..=`. A constant counts as an int here; the checker
    /// knows its type.
    fn range_pattern(&mut self, start: RangeEnd, first: Literal) -> Parse<PatternKind> {
        let operator = self.span();
        let is_exclusive = self.peek() == Token::Range;
        self.advance();
        let (end, last) = match self.peek() {
            Token::Ident => (RangeEnd::Const(self.path()?), Literal::Int),
            Token::Minus | Token::Int | Token::Num | Token::Float => {
                let second = self.span();
                let last = self.signed_number()?;
                (RangeEnd::Number(self.since(second)), last)
            }
            _ => {
                let span = start.span().to(operator);
                let error = Diagnostic::new("E0121", span, "a range pattern needs its last number");
                let limit = start.span().text(self.source);
                return self
                    .fail(error.help(format!("compare in a guard: `n if n >= {limit} => ...`")));
            }
        };
        if is_exclusive {
            let span = operator.to(end.span());
            let error = Diagnostic::new("E0121", span, "a range pattern includes its last number");
            let text = end.span().text(self.source).replace([' ', '_'], "");
            self.report(match text.parse::<i64>().ok().and_then(|end| end.checked_sub(1)) {
                Some(end) => error.fix(span, format!("..={end}")),
                None => error.help("write `..=` and the last number"),
            });
        }
        if (first, last) != (Literal::Int, Literal::Int) {
            let span = start.span().to(end.span());
            self.report(Diagnostic::new("E0121", span, "a range pattern needs two int values"));
        }
        Ok(PatternKind::Range { start, end })
    }

    fn signed_number(&mut self) -> Parse<Literal> {
        self.eat(Token::Minus);
        let literal = match self.peek() {
            Token::Int => Literal::Int,
            Token::Num => Literal::Num,
            Token::Float => Literal::Float,
            _ => return self.unexpected("a number"),
        };
        self.advance();
        Ok(literal)
    }

    /// A lone lowercase or unknown name is a binding; the resolver rejects names of variants.
    fn named_pattern(&mut self) -> Parse<PatternKind> {
        let path = self.path()?;
        if self.starts_range() {
            return self.range_pattern(RangeEnd::Const(path), Literal::Int);
        }
        match self.peek() {
            Token::OpenParen => {
                self.advance();
                let fields = self.list(Token::CloseParen, Self::pattern)?;
                Ok(PatternKind::Tuple { path, fields })
            }
            // In `if let x = y {`, a `{` never follows the pattern directly.
            Token::OpenBrace => {
                self.advance();
                self.record_pattern(path)
            }
            _ if path.segments.len() > 1 || self.names_builtin_variant(&path.segments[0].text) => {
                Ok(PatternKind::Path(path))
            }
            _ => {
                let ty = if self.eat(Token::Colon) { Some(self.ty()?) } else { None };
                let name = path.segments.into_iter().next().unwrap();
                Ok(PatternKind::Binding { name, ty })
            }
        }
    }

    fn names_builtin_variant(&self, name: &str) -> bool {
        name == "None"
    }

    fn record_pattern(&mut self, path: crate::ast::Path) -> Parse<PatternKind> {
        let mut fields = Vec::new();
        let mut rest = false;
        while self.peek() != Token::CloseBrace {
            if self.eat(Token::Range) {
                rest = true;
                break;
            }
            let name = self.name()?;
            let pattern = if self.eat(Token::Colon) { Some(self.pattern()?) } else { None };
            fields.push(FieldPattern { name, pattern });
            if !self.eat(Token::Comma) {
                break;
            }
        }
        self.expect(Token::CloseBrace)?;
        Ok(PatternKind::Record { path, fields, rest })
    }
}
