use super::{Parse, Parser};
use crate::ast::{FieldPattern, Literal, Pattern, PatternKind, StringPart};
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

    fn single_pattern(&mut self) -> Parse<Pattern> {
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
        let parts = self.string_parts(span)?;
        if parts.iter().any(|part| matches!(part, StringPart::Value(_))) {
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
        let operator = self.span();
        let is_exclusive = self.eat(Token::Range);
        if !is_exclusive && !self.eat(Token::RangeInclusive) {
            return Ok(PatternKind::Literal(literal));
        }
        if !matches!(self.peek(), Token::Minus | Token::Int | Token::Num | Token::Float) {
            let span = first.to(operator);
            let error = Diagnostic::new("E0121", span, "a range pattern needs its last number");
            let limit = first.text(self.source);
            return self
                .fail(error.help(format!("compare in a guard: `n if n >= {limit} => ...`")));
        }
        let second = self.span();
        let last = self.signed_number()?;
        let end = self.since(second);
        if is_exclusive {
            let span = operator.to(end);
            let error = Diagnostic::new("E0121", span, "a range pattern includes its last number");
            let text = end.text(self.source).replace([' ', '_'], "");
            self.report(match text.parse::<i64>().ok().and_then(|end| end.checked_sub(1)) {
                Some(end) => error.fix(span, format!("..={end}")),
                None => error.help("write `..=` and the last number"),
            });
        }
        if (literal, last) != (Literal::Int, Literal::Int) {
            let span = first.to(end);
            self.report(Diagnostic::new("E0121", span, "a range pattern needs two int values"));
        }
        Ok(PatternKind::Range { start: first, end })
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
