use super::{ASSIGNED_VALUE, Failed, Parse, Parser, certain};
use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::lexer::{BRACE_HELP, Token, is_code};
use crate::literal::decode;
use crate::span::Span;

fn binary_operator(token: Token) -> Option<(BinaryOp, u8)> {
    Some(match token {
        Token::OrOr => (BinaryOp::Or, 1),
        Token::AndAnd => (BinaryOp::And, AND),
        Token::EqEq => (BinaryOp::Eq, COMPARISON),
        Token::NotEq => (BinaryOp::NotEq, COMPARISON),
        Token::Less => (BinaryOp::Less, COMPARISON),
        Token::LessEq => (BinaryOp::LessEq, COMPARISON),
        Token::Greater => (BinaryOp::Greater, COMPARISON),
        Token::GreaterEq => (BinaryOp::GreaterEq, COMPARISON),
        Token::Plus => (BinaryOp::Add, 4),
        Token::Minus => (BinaryOp::Sub, 4),
        Token::Star => (BinaryOp::Mul, 5),
        Token::Slash => (BinaryOp::Div, 5),
        Token::Percent => (BinaryOp::Rem, 5),
        _ => return None,
    })
}

const AND: u8 = 2;
const COMPARISON: u8 = 3;

/// Whether `value && other` keeps its meaning.
fn joins_with_and(value: &Expr) -> bool {
    !matches!(value.kind, ExprKind::Binary { operator: BinaryOp::Or, .. } | ExprKind::Range { .. })
}

fn assignment_operator(token: Token) -> Option<Option<BinaryOp>> {
    Some(match token {
        Token::Eq => None,
        Token::PlusEq => Some(BinaryOp::Add),
        Token::MinusEq => Some(BinaryOp::Sub),
        Token::StarEq => Some(BinaryOp::Mul),
        Token::SlashEq => Some(BinaryOp::Div),
        Token::PercentEq => Some(BinaryOp::Rem),
        _ => return None,
    })
}

impl Parser<'_> {
    pub(super) fn expr(&mut self) -> Parse<Expr> {
        let start = self.span();
        let kind = match self.peek() {
            Token::Return => {
                self.advance();
                ExprKind::Return(self.optional_value()?)
            }
            Token::Break => {
                self.advance();
                ExprKind::Break(self.optional_value()?)
            }
            Token::Continue => {
                self.advance();
                ExprKind::Continue
            }
            _ if self.at_closure() => self.closure()?,
            Token::Or | Token::OrOr => return self.rust_closure(),
            _ => return self.pipe(0),
        };
        Ok(Expr { kind, span: self.since(start) })
    }

    /// The head of `if`, `while`, `match` and `for`, where `{` opens the body.
    pub(super) fn head_expr(&mut self) -> Parse<Expr> {
        self.with_records(false, |parser| parser.pipe(0))
    }

    /// In a head, `{` opens the body.
    fn starts_expression(&self) -> bool {
        use Token::*;
        match self.peek() {
            CloseParen | CloseBrace | CloseBracket | Comma | Semicolon | FatArrow | End => false,
            OpenBrace => self.records_allowed,
            _ => true,
        }
    }

    fn optional_value(&mut self) -> Parse<Option<Box<Expr>>> {
        if !self.starts_expression() {
            return Ok(None);
        }
        Ok(Some(Box::new(self.expr()?)))
    }

    /// `x =>` or `(...) =>`, or the same with `->` for a clear error. In a match arm the pattern is already
    /// consumed.
    fn at_closure(&self) -> bool {
        match self.peek() {
            Token::Ident | Token::Underscore => {
                matches!(self.ahead(1), Token::FatArrow | Token::Arrow)
            }
            Token::OpenParen => {
                let mut depth = 0;
                let mut distance = 0;
                loop {
                    match self.ahead(distance) {
                        Token::OpenParen => depth += 1,
                        Token::CloseParen => depth -= 1,
                        Token::End => return false,
                        _ => {}
                    }
                    distance += 1;
                    if depth == 0 {
                        return matches!(self.ahead(distance), Token::FatArrow | Token::Arrow);
                    }
                }
            }
            _ => false,
        }
    }

    fn closure(&mut self) -> Parse<ExprKind> {
        let params = if self.eat(Token::OpenParen) {
            self.list(Token::CloseParen, |parser| {
                let pattern = parser.closure_pattern()?;
                let ty = if parser.eat(Token::Colon) { Some(parser.ty()?) } else { None };
                Ok(ClosureParam { pattern, ty })
            })?
        } else {
            vec![ClosureParam { pattern: self.closure_pattern()?, ty: None }]
        };
        if self.peek() == Token::Arrow {
            self.closure_result()?;
        } else {
            self.expect(Token::FatArrow)?;
        }
        // A hole belongs to the step itself, not to a function that runs later.
        let holes = self.holes.take();
        let outer_try = std::mem::take(&mut self.has_try);
        let body = self.nested(Self::closure_body);
        self.holes = holes;
        let has_try = std::mem::replace(&mut self.has_try, outer_try);
        Ok(ExprKind::Closure { params, body: Box::new(body?), has_try })
    }

    /// Reports the `->` of other languages, with or without a type, and continues at the body.
    fn closure_result(&mut self) -> Parse<()> {
        let has_type = self.at_result_type();
        let start = self.advance();
        if !has_type {
            let error = Diagnostic::new("E0100", start, "a closure has `=>` before its body");
            self.report(error.fix(start, "=>"));
            return Ok(());
        }
        self.ty()?;
        let result = self.since(start);
        let replacement = if self.eat(Token::FatArrow) { "" } else { "=>" };
        let message = "a closure does not write the type of its result";
        self.report(
            Diagnostic::new("E0100", result, message)
                .help(
                    "remove it: `(text: str) => { ... }`; the body or the parameter gives the type",
                )
                .fix(result, replacement),
        );
        Ok(())
    }

    /// At `->`: whether `=>` or a block follows a type, as in `-> int => a` and `-> int { a }`.
    fn at_result_type(&self) -> bool {
        let mut depth = 0;
        for distance in 2.. {
            match self.ahead(distance) {
                Token::OpenParen | Token::Less => depth += 1,
                Token::CloseParen | Token::Greater if depth > 0 => depth -= 1,
                Token::FatArrow | Token::OpenBrace if depth == 0 => return true,
                Token::Comma if depth > 0 => {}
                Token::Comma | Token::CloseParen | Token::Semicolon | Token::End => return false,
                _ => {}
            }
        }
        false
    }

    /// A block is the whole body. In `() => { a }.f()`, a reader cannot see what `.f()` belongs to.
    fn closure_body(&mut self) -> Parse<Expr> {
        let is_block = self.peek() == Token::OpenBrace;
        let body = self.value_only()?;
        if is_block && !matches!(body.kind, ExprKind::Block(_)) {
            let error =
                Diagnostic::new("E0160", body.span, "the body of a closure ends at its `}`")
                    .help("put the whole body in parentheses: `x => ({ ... }.f())`")
                    .fix(body.span, format!("({})", body.span.text(self.source)));
            self.report(error);
        }
        Ok(body)
    }

    /// A name, `_` for a parameter that the closure does not use, or a tuple with its parts.
    fn closure_pattern(&mut self) -> Parse<Pattern> {
        let span = self.span();
        if self.eat(Token::Mut) {
            let name = if self.peek() == Token::Ident { self.text() } else { "part" };
            let help = format!(
                "return the new value from the closure, or write a function: `fn change(mut {name}: Type) {{ ... }}`"
            );
            self.report(
                Diagnostic::new("E0100", span, "a closure has no `mut` parameters").help(help),
            );
        }
        match self.peek() {
            Token::OpenParen => self.pattern(),
            Token::Underscore => Ok(Pattern { kind: PatternKind::Wildcard, span: self.advance() }),
            _ => {
                let name = self.name()?;
                let span = name.span;
                Ok(Pattern { kind: PatternKind::Binding { name, ty: None }, span })
            }
        }
    }

    /// The value of a closure or a match arm, where Rust also accepts an assignment. `fmt` applies the fix.
    fn value_only(&mut self) -> Parse<Expr> {
        let value = self.expr()?;
        if assignment_operator(self.peek()).is_some() {
            self.advance();
            let assigned = self.expr()?;
            let span = value.span.to(assigned.span);
            let text = span.text(self.source);
            let error = certain(ASSIGNED_VALUE, span, "an assignment has no value");
            self.report(error.fix(span, format!("{{ {text}; }}")));
        }
        Ok(value)
    }

    /// Rust habit: `|x| x + 1`.
    fn rust_closure(&mut self) -> Parse<Expr> {
        self.fail(
            Diagnostic::new("E0140", self.span(), "a closure has no `|`")
                .help("write `x => x + 1`, `(a, b) => a + b` or `() => value`"),
        )
    }

    /// Operators of the level `minimum` and below end the value.
    fn pipe(&mut self, minimum: u8) -> Parse<Expr> {
        let mut value = self.range(minimum)?;
        while self.eat(Token::Pipe) {
            let step = self.pipe_step()?;
            let span = value.span.to(step.span);
            let kind = ExprKind::Pipe { value: Box::new(value), step: Box::new(step) };
            value = Expr { kind, span };
        }
        Ok(value)
    }

    fn pipe_step(&mut self) -> Parse<Expr> {
        let outer = self.holes.replace(Vec::new());
        let step = self.postfix();
        let holes = std::mem::replace(&mut self.holes, outer).unwrap_or_default();
        let step = step?;
        match holes[..] {
            [_] => {}
            [] => {
                let message = "a pipe step needs `_` where the value goes";
                let mut error = Diagnostic::new("E0141", step.span, message);
                if matches!(step.kind, ExprKind::Path { .. }) {
                    let end = step.span.end as usize;
                    error = error.fix(Span::new(end, end), "(_)");
                } else {
                    error = error.help("write `value |> function(_, other)`");
                }
                self.report(error);
            }
            [_, second, ..] => {
                let message = "a pipe step can use `_` only once";
                let help = "bind the value with `let` to use it more than once";
                self.report(Diagnostic::new("E0142", second, message).help(help));
            }
        }
        Ok(step)
    }

    fn range(&mut self, minimum: u8) -> Parse<Expr> {
        let start = self.span();
        let first = match self.peek() {
            Token::Range | Token::RangeInclusive => None,
            _ => Some(self.binary(minimum)?),
        };
        let inclusive = match self.peek() {
            Token::Range => false,
            Token::RangeInclusive => true,
            // Without a first operand, the token is a range operator.
            _ => return first.ok_or(Failed),
        };
        self.advance();
        let end = if self.peek() != Token::Pipe && self.starts_expression() {
            Some(Box::new(self.binary(minimum)?))
        } else {
            None
        };
        if inclusive && end.is_none() {
            return self.unexpected("the end of the range");
        }
        let kind = ExprKind::Range { start: first.map(Box::new), end, inclusive };
        Ok(Expr { kind, span: self.since(start) })
    }

    fn binary(&mut self, minimum: u8) -> Parse<Expr> {
        let mut left = self.unary()?;
        while let Some((operator, level)) = binary_operator(self.peek()) {
            // `&& let` belongs to a condition.
            if level <= minimum || operator == BinaryOp::And && self.ahead(1) == Token::Let {
                break;
            }
            if operator == BinaryOp::Less && self.is_at_type_arguments() {
                let start = self.span().start as usize;
                let error = Diagnostic::new(
                    "E0162",
                    self.span(),
                    "the type arguments of a call need `::` before them",
                );
                return self.fail(error.fix(Span::new(start, start), "::"));
            }
            self.advance();
            let right = self.binary(level)?;
            let span = left.span.to(right.span);
            let kind = ExprKind::Binary { operator, left: Box::new(left), right: Box::new(right) };
            left = Expr { kind, span };
            if level == COMPARISON
                && self.peek() == Token::Greater
                && self.ahead(1) == Token::PathSep
            {
                self.advance();
                let ty = left.span.to(self.previous()).text(self.source).to_string();
                return self.arguments_in_path(&ty);
            }
            if level == COMPARISON {
                self.check_comparison_chain();
            }
        }
        Ok(left)
    }

    /// `Channel::<int>::new()` or `Channel<int>::new()`, at the second `::`.
    fn arguments_in_path<T>(&mut self, ty: &str) -> Parse<T> {
        let start = self.span();
        self.advance();
        let function = self.span().text(self.source).to_string();
        let name = ty.split('<').next().unwrap_or(ty);
        let message = "a type in a path has no type arguments";
        let help = format!(
            "write them in the type of the variable: `let name: {ty} = {name}::{function}(...);`"
        );
        self.fail(Diagnostic::new("E0162", self.since(start), message).help(help))
    }

    /// Whether `<` starts `<int>(` or `<List<int>>(`. With a comma it can be two comparisons:
    /// `f(a < b, c > (d))`.
    fn is_at_type_arguments(&self) -> bool {
        let mut depth = 0;
        for distance in 0.. {
            match self.ahead(distance) {
                Token::Less => depth += 1,
                Token::Greater => depth -= 1,
                Token::Ident | Token::PathSep => {}
                _ => return false,
            }
            if depth == 0 {
                return self.ahead(distance + 1) == Token::OpenParen;
            }
        }
        false
    }

    fn check_comparison_chain(&mut self) {
        if matches!(binary_operator(self.peek()), Some((_, COMPARISON))) {
            let message = "comparisons do not chain";
            let help = "join two comparisons with `&&`: `a < b && b < c`, or put one in parentheses: `(a < b) == c`";
            self.report(Diagnostic::new("E0143", self.span(), message).help(help));
        }
    }

    fn unary(&mut self) -> Parse<Expr> {
        let start = self.span();
        let operator = match self.peek() {
            Token::Minus => UnaryOp::Negate,
            Token::Not => UnaryOp::Not,
            Token::And | Token::Star => return self.rust_reference(),
            _ => return self.postfix(),
        };
        self.advance();
        let operand = Box::new(self.unary()?);
        Ok(Expr { kind: ExprKind::Unary { operator, operand }, span: self.since(start) })
    }

    /// Rust habit: `&x`, `&mut x`, `*x`. Reports it and continues with `x`.
    fn rust_reference(&mut self) -> Parse<Expr> {
        let star = self.peek() == Token::Star;
        let before = self.previous();
        let start = self.advance();
        if star && before.end == start.start && before.text(self.source) == "*" {
            let message = "there is no operator `**`";
            return self.fail(
                Diagnostic::new("E0100", before.to(start), message).help("write `a.pow(b)`"),
            );
        }
        if !star {
            self.eat(Token::Mut);
        }
        let message =
            if star { "there is nothing to dereference" } else { "there are no references" };
        self.report_reference(self.since(start), message, "");
        self.unary()
    }

    fn report_reference(&mut self, span: Span, message: &str, replacement: &str) {
        let help = "values are shared automatically and copied only when changed";
        self.report(Diagnostic::new("E0111", span, message).help(help).fix(span, replacement));
    }

    fn postfix(&mut self) -> Parse<Expr> {
        let value = self.primary()?;
        self.continue_postfix(value)
    }

    fn continue_postfix(&mut self, mut value: Expr) -> Parse<Expr> {
        loop {
            let start = value.span;
            let kind = match self.peek() {
                Token::Question if self.at_other_value() => {
                    let start = self.span().start as usize;
                    let span = Span::new(start, start + 2);
                    let help = "write `value.unwrap_or(other)`";
                    return self.fail(
                        Diagnostic::new("E0166", span, "there is no operator for a missing value")
                            .help(help),
                    );
                }
                Token::Question => {
                    self.advance();
                    self.has_try = true;
                    ExprKind::Try(Box::new(value))
                }
                Token::Dot => {
                    self.advance();
                    self.member(value)?
                }
                Token::OpenParen => {
                    let args = self.arguments()?;
                    ExprKind::Call { callee: Box::new(value), args }
                }
                Token::OpenBracket => {
                    self.advance();
                    let index = Box::new(self.nested(Self::expr)?);
                    self.expect(Token::CloseBracket)?;
                    ExprKind::Index { value: Box::new(value), index }
                }
                Token::Ident if self.text() == "as" => {
                    return self
                        .fail(Diagnostic::new("E0144", self.span(), "`as` does not exist").help(
                            "use a named conversion, such as `x.to_float()` or `x.floor()`",
                        ));
                }
                _ => return Ok(value),
            };
            value = Expr { kind, span: self.since(start) };
        }
    }

    /// Habit of other languages: `x ?? y` and `x ?: y`. After a space, because `f()??` is two times `?`.
    fn at_other_value(&self) -> bool {
        let end = self.previous().end as usize;
        self.span().start as usize > end
            && ["??", "?:"]
                .iter()
                .any(|operator| self.source[self.span().start as usize..].starts_with(operator))
    }

    fn member(&mut self, value: Expr) -> Parse<ExprKind> {
        let value = Box::new(value);
        match self.peek() {
            Token::Int => return Ok(ExprKind::TupleField { value, index: self.advance() }),
            // `pair.0.1` lexes `0.1` as a number.
            Token::Num => return self.nested_tuple_field(value),
            _ => {}
        }
        let name = self.name()?;
        let type_args = self.turbofish()?;
        if self.peek() == Token::OpenParen {
            let args = self.arguments()?;
            return Ok(ExprKind::Method { value, name, type_args, args });
        }
        if !type_args.is_empty() {
            return self.unexpected("`(`");
        }
        Ok(ExprKind::Field { value, name })
    }

    fn nested_tuple_field(&mut self, value: Box<Expr>) -> Parse<ExprKind> {
        let both = self.advance();
        let text = both.text(self.source);
        let Some(dot) =
            text.find('.').filter(|_| text.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
        else {
            return self.fail(Diagnostic::new("E0100", both, "expected a tuple index"));
        };
        let middle = both.start as usize + dot;
        let first = Span::new(both.start as usize, middle);
        let span = value.span.to(first);
        let inner = Expr { kind: ExprKind::TupleField { value, index: first }, span };
        let index = Span::new(middle + 1, both.end as usize);
        Ok(ExprKind::TupleField { value: Box::new(inner), index })
    }

    fn arguments(&mut self) -> Parse<Vec<Argument>> {
        self.expect(Token::OpenParen)?;
        let args = self.nested(|parser| parser.list(Token::CloseParen, Self::argument))?;
        let mut named = false;
        for arg in &args {
            if named && arg.name.is_none() {
                let message = "a positional argument cannot follow a named one";
                self.report(Diagnostic::new("E0146", arg.value.span, message));
            }
            named |= arg.name.is_some();
        }
        Ok(args)
    }

    fn argument(&mut self) -> Parse<Argument> {
        let mut name = None;
        if self.peek() == Token::Ident && self.ahead(1) == Token::Colon {
            name = Some(self.name()?);
            self.advance();
        }
        Ok(Argument { name, mutable: self.eat_mut(), value: self.expr()? })
    }

    /// Reads the `mut` before a place that changes. Also accepts the Rust habit `&mut`, with a report.
    fn eat_mut(&mut self) -> bool {
        let start = self.span();
        let is_reference = self.peek() == Token::And && self.ahead(1) == Token::Mut;
        if is_reference {
            self.advance();
        }
        let mutable = self.eat(Token::Mut);
        if is_reference {
            self.report_reference(self.since(start), "there are no references", "mut ");
        }
        mutable
    }

    fn primary(&mut self) -> Parse<Expr> {
        let start = self.span();
        let kind = match self.peek() {
            Token::Int => self.literal(Literal::Int),
            Token::Num => self.literal(Literal::Num),
            Token::Float => self.literal(Literal::Float),
            Token::RawStr => self.literal(Literal::RawStr),
            Token::Bytes => {
                let span = self.span();
                if let Some(contents) = self.string_contents(span, 2) {
                    self.check_escapes(contents, true);
                }
                self.literal(Literal::Bytes)
            }
            Token::True => self.literal(Literal::Bool(true)),
            Token::False => self.literal(Literal::Bool(false)),
            Token::Str => {
                let span = self.advance();
                ExprKind::String(self.string_parts(span)?)
            }
            Token::Underscore => self.hole(),
            Token::Ident | Token::SelfValue | Token::SelfType => self.path_or_record()?,
            Token::OpenParen => {
                self.advance();
                self.parenthesized()?
            }
            Token::OpenBracket => {
                self.advance();
                self.nested(Self::collection)?
            }
            Token::OpenBrace => ExprKind::Block(self.block()?),
            Token::If => self.if_expr()?,
            Token::Match => self.match_expr()?,
            Token::Loop => {
                self.advance();
                ExprKind::Loop(self.block()?)
            }
            Token::While => {
                self.advance();
                let condition = Box::new(self.condition()?);
                ExprKind::While { condition, body: self.block()? }
            }
            Token::For => {
                self.advance();
                let pattern = self.pattern()?;
                self.expect(Token::In)?;
                let values = Box::new(self.head_expr()?);
                ExprKind::For { pattern, values, body: self.block()? }
            }
            _ => return self.unexpected("an expression"),
        };
        Ok(Expr { kind, span: self.since(start) })
    }

    fn literal(&mut self, literal: Literal) -> ExprKind {
        self.advance();
        ExprKind::Literal(literal)
    }

    fn hole(&mut self) -> ExprKind {
        let span = self.advance();
        match &mut self.holes {
            Some(holes) => holes.push(span),
            None => self.report(
                Diagnostic::new("E0147", span, "`_` is a value only in a pipe step")
                    .help("write `value |> function(_)`, or a closure such as `x => function(x)`"),
            ),
        }
        ExprKind::Hole
    }

    /// Splits a string literal at its interpolations. The lexer already checked the nesting.
    pub(super) fn string_parts(&mut self, literal: Span) -> Parse<Vec<StringPart>> {
        let bytes = self.source.as_bytes();
        let Some(contents) = self.string_contents(literal, 1) else { return Ok(Vec::new()) };
        let before = self.errors.len();
        let end = contents.end as usize;
        let mut parts = Vec::new();
        let mut text_start = contents.start as usize;
        let mut at = text_start;
        while at < end {
            match bytes[at] {
                b'\\' if bytes[at + 1..].starts_with(b"u{") => {
                    at += self.source[at..end].find('}').map_or(2, |close| close + 1);
                }
                b'\\' => at += 2,
                b'{' if bytes[at + 1] == b'{' => at += 2,
                b'}' if bytes[at + 1] == b'}' => at += 2,
                b'}' => {
                    let span = Span::new(at, at + 1);
                    let error = Diagnostic::new("E0148", span, "a single `}` in a string");
                    let help = "a raw string `r#\"...\"#` has all braces as text";
                    self.report(error.help(help).fix(span, "}}"));
                    at += 1;
                }
                b'{' => {
                    parts.push(StringPart::Text(Span::new(text_start, at)));
                    let Some(close) = crate::lexer::interpolation_end(&self.source[..end], at)
                    else {
                        // The lexer reported E0003: the string has no end.
                        return Ok(Vec::new());
                    };
                    let inside = &self.source[at + 1..close];
                    let digits = inside.trim_ascii();
                    if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
                        let span = Span::new(at, close + 1);
                        let message = format!(
                            "`{{{inside}}}` is a value in this text, so the text has only `{digits}`"
                        );
                        let error = Diagnostic::new("E0169", span, message);
                        self.report(error.fix(span, format!("{{{{{inside}}}}}")));
                    }
                    if inside.trim().is_empty() {
                        let span = Span::new(at, close + 1);
                        let error =
                            Diagnostic::new("E0159", span, "there is no value between the braces");
                        self.report(error.help("write `{value}`, or `{{}}` for the text `{}`"));
                        at = close + 1;
                        text_start = at;
                        continue;
                    }
                    let value = self.embedded(Span::new(at + 1, close), Self::expr);
                    let is_other_language = self.errors.len() > before
                        && self.source[..at].ends_with('$')
                        && self.source[at..close].contains("${");
                    if value.is_err() || is_other_language {
                        self.explain_brace(before, literal, at, is_other_language);
                    }
                    let value = value?;
                    if matches!(
                        value.kind,
                        ExprKind::String(_) | ExprKind::Literal(Literal::RawStr)
                    ) {
                        self.refuse_text_as_value(Span::new(at, close + 1));
                    }
                    parts.push(StringPart::Value(value));
                    at = close + 1;
                    text_start = at;
                }
                _ => at += 1,
            }
        }
        parts.push(StringPart::Text(Span::new(text_start, end)));
        for part in &parts {
            if let StringPart::Text(span) = part {
                self.check_escapes(*span, false);
            }
        }
        parts.retain(|part| !matches!(part, StringPart::Text(span) if span.start == span.end));
        Ok(parts)
    }

    /// In `["{", "}"]`, the text `", "` is a value between braces, so the list has one string.
    fn refuse_text_as_value(&mut self, braces: Span) {
        let text = braces.text(self.source);
        let message = format!("`{text}` is a value in this string, so this is one string");
        let error = Diagnostic::new("E0169", braces, message);
        // Doubling the braces leaves the inner quotes in the source. Only suggest it
        // when they separate two strings, as in a list, a pattern or a comparison.
        let separator = text.strip_prefix("{\"").and_then(|s| s.strip_suffix("\"}"));
        let separates = separator.map(str::trim).is_some_and(|s| {
            matches!(s, "," | "|" | "+")
                || s.starts_with("||") && s.ends_with("==")
                || s.starts_with("&&") && s.ends_with("!=")
        });
        self.report(if separates {
            error.fix(braces, format!("{{{text}}}"))
        } else {
            error.help("write the text directly; for literal braces, use `{{` and `}}`")
        });
    }

    /// The writer of a wrong value in a string perhaps wanted a brace.
    ///
    /// A space or an escape after the brace shows code in a text, such as `"body { margin: 0 }"`. The
    /// errors since `before` are about that code, so one error replaces them. `${a_${b}}` is text for
    /// another language too.
    fn explain_brace(
        &mut self,
        before: usize,
        literal: Span,
        brace: usize,
        is_other_language: bool,
    ) {
        if is_other_language || matches!(self.source.as_bytes()[brace + 1], b' ' | b'\\') {
            self.errors.truncate(before);
            let message = "`{` starts a value in this text, but no value follows";
            let error = Diagnostic::new("E0100", literal, message).help(BRACE_HELP);
            let contents = literal.text(self.source).trim_matches('"');
            let start = Span::new(literal.start as usize, literal.start as usize);
            self.report(if !contents.contains('"') && (is_other_language || is_code(contents)) {
                error.fix(start, "r")
            } else {
                error
            });
            return;
        }
        let error = self.errors.last_mut().expect("a failed value has an error");
        if error.fix.is_none() {
            error.help.get_or_insert_with(|| BRACE_HELP.into());
        }
    }

    /// The text between the quotes, or `None` for a string without an end, which is already reported.
    /// `open` is the length of the opening.
    pub(super) fn string_contents(&self, literal: Span, open: u32) -> Option<Span> {
        let text = literal.text(self.source);
        let is_closed = text.len() > open as usize && text.ends_with('"');
        is_closed.then(|| Span { start: literal.start + open, end: literal.end - 1 })
    }

    /// Reports escapes that do not exist, and text that is not UTF-8. Bytes can hold any value.
    pub(super) fn check_escapes(&mut self, text: Span, is_bytes: bool) {
        let problem = match decode(text.text(self.source), !is_bytes) {
            Err(problem) => problem,
            Ok(bytes) if !is_bytes && std::str::from_utf8(&bytes).is_err() => {
                "the `\\x` escapes do not give valid text; write `\\u{...}`".to_string()
            }
            Ok(_) => return,
        };
        self.report(Diagnostic::new("E0004", text, problem));
    }

    fn path_or_record(&mut self) -> Parse<ExprKind> {
        let path = if self.peek() == Token::SelfValue {
            let name = self.any_name();
            Path { span: name.span, segments: vec![name] }
        } else {
            self.path()?
        };
        let opens = [Token::OpenParen, Token::OpenBracket, Token::OpenBrace];
        if self.peek() == Token::Not && opens.contains(&self.ahead(1)) {
            return self.rust_macro(&path);
        }
        let is_block = self.peek() == Token::OpenBrace && self.ahead(2) != Token::Colon;
        if is_block && path.span.text(self.source) == "unsafe" {
            let help = "remove `unsafe`; code that needs it belongs in a Rust library";
            let error = Diagnostic::new("E0150", path.span, "there is no unsafe code");
            return self.fail(error.help(help));
        }
        let is_misplaced = !self.records_allowed && self.starts_record(&path);
        if (self.records_allowed || is_misplaced) && self.eat(Token::OpenBrace) {
            let start = path.span;
            let record = self.record(path)?;
            if is_misplaced {
                let span = self.since(start);
                let error =
                    Diagnostic::new("E0158", span, "`{` starts the block here, not a record");
                self.report(error.help("put the record in parentheses: `(Type { field: value })`"));
            }
            return Ok(record);
        }
        let type_args = self.turbofish()?;
        if !type_args.is_empty() && self.peek() == Token::PathSep {
            let ty = self.since(path.span).text(self.source).replacen("::<", "<", 1);
            return self.arguments_in_path(&ty);
        }
        Ok(ExprKind::Path { path, type_args })
    }

    /// Whether the braces after a path can only be a record, also where a block is expected.
    fn starts_record(&self, path: &Path) -> bool {
        if self.peek() != Token::OpenBrace {
            return false;
        }
        let is_type = || {
            path.span.text(self.source).contains(char::is_lowercase)
                && path
                    .segments
                    .last()
                    .is_some_and(|name| name.span.text(self.source).starts_with(char::is_uppercase))
        };
        // After a constant, `name: Type => ...` is an arm of a `match`. A field has no `=>`.
        let is_field = || {
            let ends = [Token::FatArrow, Token::Comma, Token::CloseBrace, Token::End];
            (3..).map(|n| self.ahead(n)).find(|token| ends.contains(token)) != Some(Token::FatArrow)
        };
        // A type name is no value, so the empty braces belong to it when a block follows.
        let is_empty = path.segments.len() == 1
            && self.ahead(1) == Token::CloseBrace
            && self.ahead(2) == Token::OpenBrace;
        self.ahead(1) == Token::Spread
            || (is_empty && is_type())
            || (self.ahead(1) == Token::Ident
                && self.ahead(2) == Token::Colon
                && (is_type() || is_field()))
    }

    /// Rust habit: `println!("...")`.
    fn rust_macro<T>(&mut self, path: &Path) -> Parse<T> {
        let name = path.span.text(self.source);
        let help = match name {
            "println" | "print" => "write `print(\"text {value}\")`",
            "eprintln" | "eprint" => "write `print_error(\"text {value}\")`",
            "format" => "write the string itself: `\"text {value}\"`",
            "vec" => "write a list: `[1, 2, 3]`",
            "panic" | "assert" => "write it as a function call, without `!`",
            _ => "use a function",
        };
        let span = path.span.to(self.span());
        let message = format!("there are no macros, so `{name}!` does not exist");
        self.fail(Diagnostic::new("E0149", span, message).help(help))
    }

    fn record(&mut self, path: Path) -> Parse<ExprKind> {
        self.nested(|parser| {
            let mut spread = None;
            if parser.eat(Token::Spread) {
                spread = Some(Box::new(parser.expr()?));
                if parser.peek() != Token::CloseBrace {
                    parser.expect(Token::Comma)?;
                }
            }
            let fields = parser.list(Token::CloseBrace, |parser| {
                if matches!(parser.peek(), Token::Spread | Token::Range) {
                    let message = match parser.peek() {
                        Token::Range => "a spread is written `...`, not `..`",
                        _ if spread.is_some() => "a record has only one spread",
                        _ => "the spread comes first in a record",
                    };
                    let help = if spread.is_some() {
                        "write the other fields by name: `Type { ...old, field: other.field }`"
                    } else {
                        "write `Type { ...old, field: value }`"
                    };
                    let error = Diagnostic::new("E0150", parser.span(), message).help(help);
                    parser.report(error);
                    parser.advance();
                    parser.expr()?;
                    return Ok(None);
                }
                parser.field_init().map(Some)
            })?;
            let fields = fields.into_iter().flatten().collect();
            Ok(ExprKind::Record { path, spread, fields })
        })
    }

    /// After `(`: grouping, a tuple or `()`.
    fn parenthesized(&mut self) -> Parse<ExprKind> {
        self.nested(|parser| {
            if parser.eat(Token::CloseParen) {
                return Ok(ExprKind::Tuple(Vec::new()));
            }
            let first = parser.expr()?;
            if parser.eat(Token::CloseParen) {
                return Ok(ExprKind::Paren(Box::new(first)));
            }
            if !parser.eat(Token::Comma) {
                return parser.unexpected("`,` or `)`");
            }
            let mut items = vec![first];
            items.extend(parser.list(Token::CloseParen, Self::expr)?);
            Ok(ExprKind::Tuple(items))
        })
    }

    /// After `[`: a list or a map.
    fn collection(&mut self) -> Parse<ExprKind> {
        if self.peek() == Token::Colon && self.ahead(1) == Token::CloseBracket {
            self.advance();
            self.advance();
            return Ok(ExprKind::Map(Vec::new()));
        }
        if self.eat(Token::CloseBracket) {
            return Ok(ExprKind::List(Vec::new()));
        }
        let first = self.list_item()?;
        if self.eat(Token::Colon) {
            let mut entries = vec![(first, self.expr()?)];
            if self.eat(Token::Comma) {
                entries.extend(self.list(Token::CloseBracket, Self::map_entry)?);
            } else {
                self.expect(Token::CloseBracket)?;
            }
            return Ok(ExprKind::Map(entries));
        }
        if self.peek() == Token::Semicolon {
            return self.repeated_item(first);
        }
        let mut items = vec![first];
        if self.eat(Token::Comma) {
            items.extend(self.list(Token::CloseBracket, Self::list_item)?);
        } else if !self.eat(Token::CloseBracket) {
            return self.unexpected("`,` or `]`");
        }
        Ok(ExprKind::List(items))
    }

    /// Rust habit: `[item; count]`.
    fn repeated_item(&mut self, item: Expr) -> Parse<ExprKind> {
        let start = self.advance();
        let count = self.expr()?;
        self.expect(Token::CloseBracket)?;
        let fix = format!("].repeat({})", count.span.text(self.source));
        let error = Diagnostic::new("E0100", start, "a list has no `;`");
        self.report(error.fix(self.since(start), fix));
        Ok(ExprKind::List(vec![item]))
    }

    fn list_item(&mut self) -> Parse<Expr> {
        if self.peek() == Token::Spread {
            let error = Diagnostic::new("E0150", self.span(), "a list has no spread");
            self.report(error.help("add the lists: `[first] + others`"));
            self.advance();
        }
        self.expr()
    }

    fn map_entry(&mut self) -> Parse<(Expr, Expr)> {
        let key = self.expr()?;
        self.expect(Token::Colon)?;
        Ok((key, self.expr()?))
    }

    /// Conditions with `let`, joined by `&&`, or one value.
    fn condition(&mut self) -> Parse<Condition> {
        let mut all = if self.peek() == Token::Let {
            self.condition_part()?
        } else {
            let first = self.head_expr()?;
            if self.peek() == Token::AndAnd && !joins_with_and(&first) {
                self.report_mixed_condition(first.span);
            }
            Condition::Value(first)
        };
        while self.eat(Token::AndAnd) {
            all = Condition::And(Box::new(all), Box::new(self.condition_part()?));
        }
        if self.peek() == Token::OrOr {
            self.report_mixed_condition(self.span());
            return Err(Failed);
        }
        Ok(all)
    }

    fn condition_part(&mut self) -> Parse<Condition> {
        if !self.eat(Token::Let) {
            return Ok(Condition::Value(self.condition_value()?));
        }
        let pattern = self.pattern()?;
        self.expect(Token::Eq)?;
        let in_place = self.eat_mut();
        Ok(Condition::Let { pattern, value: self.condition_value()?, in_place })
    }

    /// The next `&&` starts another condition.
    fn condition_value(&mut self) -> Parse<Expr> {
        self.with_records(false, |parser| parser.pipe(AND))
    }

    fn report_mixed_condition(&mut self, span: Span) {
        let message = "only `&&` joins a `let` with other conditions";
        let help = "put `a || b` in parentheses, or use `match` for a choice of patterns";
        self.report(Diagnostic::new("E0157", span, message).help(help));
    }

    fn if_expr(&mut self) -> Parse<ExprKind> {
        self.advance();
        let start = self.span();
        let starts_with_block = self.peek() == Token::OpenBrace;
        let condition = Box::new(self.condition()?);
        let ends_with_block = self.previous().text(self.source) == "}";
        if starts_with_block && ends_with_block && self.peek() != Token::OpenBrace {
            let error = Diagnostic::new("E0100", start, "this `if` has no condition");
            return self.fail(error.help("write `if condition { ... }`, or only `else { ... }`"));
        }
        let then = self.block()?;
        let mut otherwise = None;
        if self.eat(Token::Else) {
            let start = self.span();
            let kind = match self.peek() {
                Token::If => self.if_expr()?,
                _ => ExprKind::Block(self.block()?),
            };
            otherwise = Some(Box::new(Expr { kind, span: self.since(start) }));
        }
        Ok(ExprKind::If { condition, then, otherwise })
    }

    fn match_expr(&mut self) -> Parse<ExprKind> {
        self.advance();
        let in_place = self.eat_mut();
        let value = Box::new(self.head_expr()?);
        self.expect(Token::OpenBrace)?;
        let mut arms = Vec::new();
        while self.peek() != Token::CloseBrace {
            let arm = self.nested(Self::arm)?;
            let block_like = arm.body.kind.is_block_like();
            arms.push(arm);
            if self.peek() == Token::Semicolon {
                let error = Diagnostic::new("E0100", self.span(), "an arm ends with `,`, not `;`");
                self.report(error.fix(self.span(), ","));
                self.advance();
            } else if !self.eat(Token::Comma) && !block_like {
                let ends = matches!(self.peek(), Token::CloseBrace | Token::End);
                if ends || !self.is_first_of_line() {
                    break;
                }
                let end = self.previous().end as usize;
                let at = Span::new(end, end);
                let error = Diagnostic::new("E0100", at, "an arm ends with `,`");
                self.report(error.fix(at, ","));
            }
        }
        if self.peek() != Token::CloseBrace {
            return self.unexpected("`,` or `}`");
        }
        self.advance();
        Ok(ExprKind::Match { value, in_place, arms })
    }

    fn arm(&mut self) -> Parse<Arm> {
        let start = self.span();
        let pattern = self.pattern()?;
        let guard = if self.eat(Token::If) { Some(self.guard()?) } else { None };
        self.expect(Token::FatArrow)?;
        let body = if self.peek() == Token::OpenBrace {
            self.primary()?
        } else {
            match self.leading_block()? {
                Some(body) => body,
                None => self.value_only()?,
            }
        };
        Ok(Arm { pattern, guard, body, span: self.since(start) })
    }

    fn guard(&mut self) -> Parse<Expr> {
        let start = self.span();
        if self.peek() != Token::Let {
            let guard = self.head_expr()?;
            if !(self.peek() == Token::AndAnd && self.ahead(1) == Token::Let) {
                return Ok(guard);
            }
            self.advance();
        }
        self.condition()?;
        let span = self.since(start);
        let help = "match on both values, `match (a, b) { (Some(x), Some(y)) => ... }`, or put a second `match` in the arm";
        self.report(Diagnostic::new("E0163", span, "a guard cannot have a `let`").help(help));
        Ok(Expr { kind: ExprKind::Literal(Literal::Bool(true)), span })
    }

    pub(super) fn block(&mut self) -> Parse<Block> {
        if self.peek() == Token::Eq {
            let error = Diagnostic::new("E0100", self.span(), "`=` does not compare two values");
            return self.fail(error.fix(self.span(), "=="));
        }
        let start = self.expect(Token::OpenBrace)?;
        // Holes and head restrictions do not reach into a block.
        let holes = self.holes.take();
        let result = self.nested(Self::block_contents);
        self.holes = holes;
        let (statements, value) = result?;
        Ok(Block { statements, value, span: self.since(start) })
    }

    fn block_contents(&mut self) -> Parse<(Vec<Statement>, Option<Box<Expr>>)> {
        let mut statements = Vec::new();
        loop {
            match self.peek() {
                Token::CloseBrace => {
                    self.advance();
                    return Ok((statements, None));
                }
                Token::End => return self.unexpected("`}`"),
                _ if self.is_after_open_function() => {
                    self.report_open_function();
                    return Ok((statements, None));
                }
                Token::Else if self.is_in_if_body() => {
                    self.report_open_if_body();
                    return Ok((statements, None));
                }
                _ => {}
            }
            let before = self.position;
            match self.statement() {
                Ok(Step::Statement(statement)) => statements.push(statement),
                Ok(Step::Value(value)) => {
                    if !self.eat(Token::CloseBrace) {
                        self.report_open_if_body();
                    }
                    return Ok((statements, Some(Box::new(value))));
                }
                Err(Failed) => self.recover_statement(before),
            }
        }
    }

    /// Whether the innermost open `{` is the one of an `if`: the `if` is in the same line.
    fn is_in_if_body(&self) -> bool {
        let mut closed = 0;
        let before = &self.lexemes[..self.position];
        let open = before.iter().rposition(|lexeme| match lexeme.token {
            Token::CloseBrace => {
                closed += 1;
                false
            }
            Token::OpenBrace if closed > 0 => {
                closed -= 1;
                false
            }
            token => token == Token::OpenBrace,
        });
        open.is_some_and(|open| {
            let line = self.source[..before[open].span.start as usize].rfind('\n').unwrap_or(0);
            before[..open]
                .iter()
                .rev()
                .take_while(|lexeme| lexeme.span.start as usize >= line)
                .any(|lexeme| lexeme.token == Token::If)
        })
    }

    /// Whether the next function starts before the end of this one. The columns show it, because a
    /// function inside another one is a different error.
    fn is_after_open_function(&self) -> bool {
        self.at_method() && self.is_first_of_line() && self.column() <= self.function_column
    }

    /// Reports it once for all blocks that are open.
    fn report_open_function(&mut self) {
        let span = self.span();
        if self.errors.last().is_none_or(|error| error.span != span) {
            let error = Diagnostic::new("E0100", span, "the function before this one has no end");
            let help = self.open_brace_help();
            self.report(error.help(help.unwrap_or("a `}` is missing before this line".into())));
        }
    }

    fn report_open_if_body(&mut self) {
        let error = Diagnostic::new("E0100", self.span(), "the block before `else` has no end");
        let help = self.open_brace_help();
        self.report(error.help(help.unwrap_or("write `}` before `else`".into())));
    }

    /// Continues after the statement that starts at `before`: after its `;`, after its last block, or
    /// at the `}` around it. A `let` always starts a new statement.
    fn recover_statement(&mut self, before: usize) {
        let failed = self.position.max(before + 1);
        self.position = before;
        let mut open = Vec::new();
        while self.peek() != Token::End {
            let is_past = self.position >= failed;
            match self.peek() {
                token @ (Token::OpenBrace | Token::OpenParen | Token::OpenBracket) => {
                    open.push(token);
                }
                Token::CloseParen | Token::CloseBracket => {
                    // One without its partner is a part of the error.
                    if open.last().is_some_and(|token| *token != Token::OpenBrace) {
                        open.pop();
                    }
                }
                Token::CloseBrace => {
                    let Some(brace) = open.iter().rposition(|token| *token == Token::OpenBrace)
                    else {
                        return;
                    };
                    open.truncate(brace);
                    self.advance();
                    if is_past && open.is_empty() && self.is_first_of_line() {
                        return;
                    }
                    continue;
                }
                Token::Let if is_past && !open.contains(&Token::OpenBrace) => return,
                Token::Semicolon if is_past && !open.contains(&Token::OpenBrace) => {
                    self.advance();
                    return;
                }
                _ => {}
            }
            self.advance();
        }
    }

    fn statement(&mut self) -> Parse<Step> {
        let start = self.span();
        self.refuse_foreign_statement()?;
        if self.peek() == Token::Let {
            let kind = self.let_statement()?;
            return Ok(Step::Statement(Statement { kind, span: self.since(start) }));
        }
        let value = match self.leading_block()? {
            Some(value) => value,
            None => self.expr()?,
        };
        if self.peek() == Token::CloseBrace || self.peek() == Token::Else && self.is_in_if_body() {
            return Ok(Step::Value(value));
        }
        if let Some(operator) = assignment_operator(self.peek()) {
            self.check_place(&value);
            self.advance();
            let kind = StatementKind::Assign { place: value, operator, value: self.expr()? };
            self.expect_semicolon();
            return Ok(Step::Statement(Statement { kind, span: self.since(start) }));
        }
        let needs_semicolon = !value.kind.is_block_like();
        let semicolon = self.eat(Token::Semicolon);
        if needs_semicolon && !semicolon {
            self.expect_semicolon();
        }
        let kind = StatementKind::Expr { value, semicolon: semicolon || needs_semicolon };
        Ok(Step::Statement(Statement { kind, span: self.since(start) }))
    }

    /// Reports a statement of another language, such as `try { ... } catch (e) { ... }`, as a whole.
    fn refuse_foreign_statement(&mut self) -> Parse<()> {
        let word = self.text();
        let is_c_loop = self.ahead(1) == Token::OpenParen
            && (matches!(self.ahead(2), Token::Let | Token::Const)
                || (self.ahead(2), self.ahead(3)) == (Token::Ident, Token::Ident));
        let help = match (self.peek(), word) {
            (Token::For, _) if is_c_loop => {
                "a loop goes over values: `for i in 0..n { ... }` or `for x in list { ... }`"
            }
            (Token::Ident, "throw" | "raise") if self.ahead(1) == Token::Ident => {
                "write `return Err(error);`, and the type of the error after the result: `int ! IoError`"
            }
            (Token::Ident, "try") => {
                "an error is a value: `match read() { Ok(value) => ..., Err(error) => ... }`, or `read()?` to give it to the caller"
            }
            (Token::Ident, "do") => "write `loop { ... if !condition { break; } }`",
            (Token::Ident, "foreach") => "write `for x in values { ... }`",
            (Token::Ident, "switch") => "write `match value { 1 => ..., 2 | 3 => ..., _ => ... }`",
            _ => return Ok(()),
        };
        let start = self.position;
        let error =
            Diagnostic::new("E0100", self.span(), format!("`{word}` has another form here"));
        if matches!(word, "throw" | "raise") {
            return self.fail(error.help(help));
        }
        let at_body = |parser: &Self| {
            matches!(parser.peek(), Token::OpenBrace | Token::Semicolon | Token::CloseBrace)
        };
        self.skip_until(at_body);
        if self.peek() != Token::OpenBrace {
            self.position = start;
            return Ok(());
        }
        // `recover_statement` continues after the last block.
        loop {
            let body = self.position;
            self.advance();
            self.skip_until(|parser| parser.peek() == Token::CloseBrace);
            self.advance();
            let goes_on = matches!(self.text(), "catch" | "except" | "finally");
            if goes_on {
                self.skip_until(at_body);
            }
            if self.peek() != Token::OpenBrace || !goes_on {
                if !(word == "do" && self.peek() == Token::While) {
                    self.position = body;
                }
                return self.fail(error.help(help));
            }
        }
    }

    /// As in Rust, a statement or an arm that starts with a block-like expression ends at its `}`,
    /// unless a method call or `?` follows.
    fn leading_block(&mut self) -> Parse<Option<Expr>> {
        let is_block_like = matches!(
            self.peek(),
            Token::OpenBrace | Token::If | Token::Match | Token::Loop | Token::While | Token::For
        );
        if !is_block_like {
            return Ok(None);
        }
        let value = self.primary()?;
        if matches!(self.peek(), Token::Dot | Token::Question) {
            return self.continue_postfix(value).map(Some);
        }
        Ok(Some(value))
    }

    fn check_place(&mut self, place: &Expr) {
        let mut inner = place;
        loop {
            inner = match &inner.kind {
                ExprKind::Field { value, .. }
                | ExprKind::TupleField { value, .. }
                | ExprKind::Index { value, .. } => value,
                ExprKind::Path { path, .. } if path.segments.len() == 1 => return,
                _ => break,
            };
        }
        let message = "this expression cannot be assigned to";
        let help = match &place.kind {
            ExprKind::Tuple(_) => {
                "take the value apart, then assign each part: `let (x, y) = ...; a = x; b = y;`"
            }
            _ => "assign to a variable, a field or an element",
        };
        self.report(Diagnostic::new("E0151", place.span, message).help(help));
    }

    fn let_statement(&mut self) -> Parse<StatementKind> {
        self.advance();
        let mutable = self.eat(Token::Mut);
        let pattern = self.let_pattern()?;
        let ty = if self.eat(Token::Colon) { Some(self.ty()?) } else { None };
        if self.peek() == Token::Semicolon {
            let message = "a variable needs a value when it is declared";
            let help = "use the value of an `if` or `match`: `let x = if a { 1 } else { 2 };`";
            return self.fail(Diagnostic::new("E0152", self.span(), message).help(help));
        }
        self.expect(Token::Eq)?;
        let value = self.expr()?;
        if self.peek() == Token::AndAnd {
            self.joined_lets()?;
        }
        let otherwise = if self.eat(Token::Else) { Some(self.block()?) } else { None };
        self.expect_semicolon();
        Ok(StatementKind::Let { mutable, pattern, ty, value, otherwise })
    }

    /// Reads `&& let ...` after the value of a statement, which is an error.
    fn joined_lets(&mut self) -> Parse<()> {
        let start = self.span();
        while self.eat(Token::AndAnd) {
            self.condition_part()?;
        }
        let message = "`&&` joins `let` only in the condition of an `if` or a `while`";
        let help = "write one statement for each: `let Some(x) = a else { ... }; let Some(y) = b else { ... };`";
        self.report(Diagnostic::new("E0167", self.since(start), message).help(help));
        Ok(())
    }

    /// In `let x: int`, the type belongs to the statement, not to the pattern.
    fn let_pattern(&mut self) -> Parse<Pattern> {
        if self.peek() == Token::Ident && matches!(self.ahead(1), Token::Colon | Token::Eq) {
            let name = self.name()?;
            let span = name.span;
            return Ok(Pattern { kind: PatternKind::Binding { name, ty: None }, span });
        }
        if self.peek() == Token::Underscore && self.ahead(1) == Token::Colon {
            return Ok(Pattern { kind: PatternKind::Wildcard, span: self.advance() });
        }
        self.pattern()
    }
}

enum Step {
    Statement(Statement),
    /// The last expression of the block, before `}`.
    Value(Expr),
}
