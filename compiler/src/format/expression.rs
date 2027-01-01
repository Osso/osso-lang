use super::doc::{
    Doc, broken_group, concat, filled, group, indent, indent_if_broken, short_group, text,
};
use super::{Formatter, join};
use crate::ast::*;
use crate::span::Span;

/// An `if` with two plain values stays on one line up to this width.
const SHORT_IF: usize = 60;

impl Formatter<'_> {
    pub(super) fn expr(&mut self, expr: &Expr) -> Doc {
        match &expr.kind {
            // Strings keep their text, including interpolated expressions.
            ExprKind::Literal(_) | ExprKind::Hole => self.source_text(expr.span),
            ExprKind::String(parts) => {
                let is_text = |part: &StringPart| matches!(part, StringPart::Text(_));
                let raw = raw_with_braces(expr.span.text(self.source));
                match raw.filter(|_| parts.iter().all(is_text)) {
                    Some(raw) => text(raw),
                    None => self.source_text(expr.span),
                }
            }
            ExprKind::Path { path, type_args } => {
                concat([self.path(path), self.turbofish(type_args)])
            }
            ExprKind::Record { path, spread, fields } => {
                self.record(path, spread.as_deref(), fields)
            }
            ExprKind::Tuple(items) => self.tuple(items, |item| item.span, Self::expr),
            ExprKind::Paren(inner) => concat([text("("), self.expr(inner), text(")")]),
            ExprKind::List(items) => {
                if items.is_empty() {
                    return self.enclosed(("[", "]"), Vec::new(), expr.span.end);
                }
                let list = self.list(("[", "]"), false, items, |item| item.span, Self::expr);
                if items.iter().all(is_number) { filled(list) } else { list }
            }
            ExprKind::Map(entries) if entries.is_empty() => text("[:]"),
            ExprKind::Map(entries) => {
                let span = |(key, value): &(Expr, Expr)| key.span.to(value.span);
                self.list(("[", "]"), false, entries, span, |formatter, (key, value)| {
                    concat([formatter.expr(key), text(": "), formatter.expr(value)])
                })
            }
            ExprKind::Unary { operator, operand } => {
                let operator = match operator {
                    UnaryOp::Negate => "-",
                    UnaryOp::Not => "!",
                };
                concat([text(operator), self.expr(operand)])
            }
            ExprKind::Binary { operator, .. } => {
                let mut rest = Vec::new();
                let first = self.operands(expr, level(*operator), &mut rest);
                parts(first, rest)
            }
            ExprKind::Range { start, end, inclusive } => {
                let start = start.as_ref().map_or(text(""), |start| self.expr(start));
                let end = end.as_ref().map_or(text(""), |end| self.expr(end));
                concat([start, text(if *inclusive { "..=" } else { ".." }), end])
            }
            ExprKind::Pipe { .. } => {
                let mut steps = Vec::new();
                let first = self.pipe(expr, &mut steps);
                parts(first, steps)
            }
            ExprKind::Try(_)
            | ExprKind::Field { .. }
            | ExprKind::TupleField { .. }
            | ExprKind::Index { .. }
            | ExprKind::Call { .. }
            | ExprKind::Method { .. } => self.chain(expr),
            ExprKind::Closure { params, body, .. } => self.closure(params, body),
            ExprKind::Block(block) => self.block(block),
            ExprKind::If { condition, then, otherwise } => {
                self.if_expr(condition, then, otherwise.as_deref(), true)
            }
            ExprKind::Match { value, in_place, arms } => {
                self.match_expr(value, *in_place, arms, expr.span.end)
            }
            ExprKind::Loop(body) => concat([text("loop "), self.block(body)]),
            ExprKind::While { condition, body } => {
                concat([text("while "), self.condition(condition), self.block(body)])
            }
            ExprKind::For { pattern, values, body } => concat([
                text("for "),
                self.pattern(pattern),
                text(" in "),
                self.expr(values),
                text(" "),
                self.block(body),
            ]),
            ExprKind::Return(value) => self.jump("return", value.as_deref()),
            ExprKind::Break(value) => self.jump("break", value.as_deref()),
            ExprKind::Continue => text("continue"),
        }
    }

    fn jump(&mut self, word: &str, value: Option<&Expr>) -> Doc {
        match value {
            None => text(word),
            Some(value) => concat([text(format!("{word} ")), self.expr(value)]),
        }
    }

    fn turbofish(&mut self, type_args: &[Type]) -> Doc {
        if type_args.is_empty() {
            return text("");
        }
        concat([text("::"), self.type_args(type_args)])
    }

    fn record(&mut self, path: &Path, spread: Option<&Expr>, fields: &[FieldInit]) -> Doc {
        enum Part<'a> {
            Spread(&'a Expr),
            Field(&'a FieldInit),
        }
        let spread = spread.into_iter().map(Part::Spread);
        let parts: Vec<_> = spread.chain(fields.iter().map(Part::Field)).collect();
        let span = |part: &Part| match part {
            Part::Spread(value) => value.span,
            Part::Field(field) => field_span(field),
        };
        let fields = self.list(("{", "}"), true, &parts, span, |formatter, part| match part {
            Part::Spread(value) => concat([text("..."), formatter.expr(value)]),
            Part::Field(field) => formatter.field_init(field),
        });
        concat([self.path(path), text(" "), fields])
    }

    pub(super) fn field_inits(&mut self, fields: &[FieldInit]) -> Doc {
        self.list(("{", "}"), true, fields, field_span, Self::field_init)
    }

    fn field_init(&mut self, field: &FieldInit) -> Doc {
        match &field.value {
            None => self.name(&field.name),
            Some(value) => concat([self.name(&field.name), text(": "), self.expr(value)]),
        }
    }

    /// `line`, or the comments between two parts of an expression, which then break its lines.
    fn between(&mut self, left_end: u32, right_start: u32, line: Doc, docs: &mut Vec<Doc>) {
        // An earlier comment has no place here, and the comments keep their order.
        if self.comments.first().is_none_or(|next| next.start < left_end) {
            docs.push(line);
            return;
        }
        let mut line = line;
        while let Some(comment) = self.comment_before(right_start) {
            let gap = &self.source[left_end as usize..comment.start as usize];
            docs.push(if gap.contains('\n') { Doc::HardLine } else { text(" ") });
            docs.push(self.comment_text(comment));
            line = Doc::HardLine;
        }
        docs.push(line);
    }

    /// Prints the first operand and collects the operators of the same level after it.
    fn operands(&mut self, expr: &Expr, same: u8, rest: &mut Vec<Doc>) -> Doc {
        match &expr.kind {
            ExprKind::Binary { operator, left, right } if level(*operator) == same => {
                let first = self.operands(left, same, rest);
                self.between(left.span.end, right.span.start, Doc::Line, rest);
                rest.extend([text(format!("{} ", operator.text())), self.expr(right)]);
                first
            }
            _ => self.expr(expr),
        }
    }

    fn pipe(&mut self, expr: &Expr, steps: &mut Vec<Doc>) -> Doc {
        let ExprKind::Pipe { value, step } = &expr.kind else { return self.expr(expr) };
        let first = self.pipe(value, steps);
        self.between(value.span.end, step.span.start, Doc::Line, steps);
        steps.extend([text("|> "), self.expr(step)]);
        first
    }

    /// `a.b().c()?`. With two or more method calls, each call can go on its own line.
    fn chain(&mut self, expr: &Expr) -> Doc {
        let mut links = Vec::new();
        let mut calls = 0;
        let first = self.links(expr, &mut links, &mut calls);
        if calls < 2 && !has_comment(&links) {
            links.retain(|link| !matches!(link, Doc::SoftLine));
            return concat([first, concat(links)]);
        }
        parts(first, links)
    }

    fn links(&mut self, expr: &Expr, links: &mut Vec<Doc>, calls: &mut usize) -> Doc {
        let value = match &expr.kind {
            ExprKind::Try(value)
            | ExprKind::Field { value, .. }
            | ExprKind::TupleField { value, .. }
            | ExprKind::Index { value, .. }
            | ExprKind::Call { callee: value, .. }
            | ExprKind::Method { value, .. } => value,
            _ => return self.expr(expr),
        };
        let first = self.links(value, links, calls);
        match &expr.kind {
            ExprKind::Try(_) => links.push(text("?")),
            ExprKind::Field { name, .. } => links.push(text(format!(".{}", name.text))),
            ExprKind::TupleField { index, .. } => {
                // Do not turn `1 .0` into the decimal literal `1.0`.
                let dot =
                    if matches!(value.kind, ExprKind::Literal(Literal::Int)) { " ." } else { "." };
                links.extend([text(dot), self.source_text(*index)]);
            }
            ExprKind::Index { index, .. } => {
                links.extend([text("["), self.expr(index), text("]")]);
            }
            ExprKind::Call { args, .. } => links.push(self.arguments(args)),
            ExprKind::Method { name, type_args, args, .. } => {
                *calls += 1;
                self.between(value.span.end, name.span.start, Doc::SoftLine, links);
                links.extend([
                    text(format!(".{}", name.text)),
                    self.turbofish(type_args),
                    self.arguments(args),
                ]);
            }
            _ => unreachable!("the first match returned"),
        }
        first
    }

    fn arguments(&mut self, args: &[Argument]) -> Doc {
        if let Some((last, before)) = args.split_last()
            && opens_body(&last.value, before.is_empty())
        {
            let mut docs = vec![text("(")];
            for arg in before {
                docs.extend([self.argument(arg), text(", ")]);
            }
            docs.extend([self.argument(last), text(")")]);
            return concat(docs);
        }
        self.list(("(", ")"), false, args, argument_span, Self::argument)
    }

    fn argument(&mut self, arg: &Argument) -> Doc {
        let name = arg.name.as_ref().map_or(String::new(), |name| format!("{}: ", name.text));
        let mutable = if arg.mutable { "mut " } else { "" };
        concat([text(format!("{name}{mutable}")), self.expr(&arg.value)])
    }

    fn closure(&mut self, params: &[ClosureParam], body: &Expr) -> Doc {
        let params = match params {
            [ClosureParam { pattern, ty: None }]
                if !matches!(pattern.kind, PatternKind::Group(_)) =>
            {
                self.pattern(pattern)
            }
            _ => {
                let docs = params.iter().map(|param| match &param.ty {
                    None => self.pattern(&param.pattern),
                    Some(ty) => concat([self.pattern(&param.pattern), text(": "), self.ty(ty)]),
                });
                let docs = docs.collect();
                concat([text("("), join(docs, ", "), text(")")])
            }
        };
        concat([params, text(" => "), self.expr(body)])
    }

    /// The condition and the space before its block. After a condition of several lines, the `{` is on
    /// its own line, so that the block does not look like a part of the condition.
    fn condition(&mut self, condition: &Condition) -> Doc {
        let mut rest = Vec::new();
        let first = self.conditions(condition, &mut rest);
        let has_parts = match condition {
            Condition::And(..) => true,
            Condition::Value(value) => matches!(
                value.kind,
                ExprKind::Binary { operator: BinaryOp::And | BinaryOp::Or, .. }
            ),
            Condition::Let { .. } => false,
        };
        let space = match first {
            _ if !has_parts => text(" "),
            Doc::Group { broken: true, .. } => Doc::HardLine,
            _ => Doc::Line,
        };
        rest.push(space);
        parts(first, rest)
    }

    fn conditions(&mut self, condition: &Condition, rest: &mut Vec<Doc>) -> Doc {
        match condition {
            Condition::And(left, right) => {
                let first = self.conditions(left, rest);
                self.between(condition_end(left), condition_start(right), Doc::Line, rest);
                rest.push(text("&& "));
                let right = self.conditions(right, rest);
                rest.push(right);
                first
            }
            Condition::Value(value) => self.expr(value),
            Condition::Let { pattern, value, in_place } => {
                let equals = text(if *in_place { " = mut " } else { " = " });
                concat([text("let "), self.pattern(pattern), equals, self.expr(value)])
            }
        }
    }

    /// `is_value` is false when the result is not used, so the blocks always break.
    fn if_expr(
        &mut self,
        condition: &Condition,
        then: &Block,
        otherwise: Option<&Expr>,
        is_value: bool,
    ) -> Doc {
        if is_value
            && let Some(Expr { kind: ExprKind::Block(other), .. }) = otherwise
            && let (Some(first), Some(second)) = (self.lone_value(then), self.lone_value(other))
        {
            let condition = self.condition(condition);
            let mut docs = vec![text("if "), condition];
            docs.extend(self.short_block(first));
            docs.push(text(" else "));
            docs.extend(self.short_block(second));
            return short_group(concat(docs), SHORT_IF);
        }
        let mut docs = vec![text("if "), self.condition(condition), self.block(then)];
        if let Some(otherwise) = otherwise {
            docs.push(text(" else "));
            docs.push(match &otherwise.kind {
                ExprKind::If { condition, then, otherwise } => {
                    self.if_expr(condition, then, otherwise.as_deref(), false)
                }
                _ => self.expr(otherwise),
            });
        }
        concat(docs)
    }

    fn short_block(&mut self, value: &Expr) -> [Doc; 4] {
        [text("{"), indent(concat([Doc::Line, self.expr(value)])), Doc::Line, text("}")]
    }

    /// The value of a block that has nothing else, not even a comment.
    fn lone_value<'b>(&self, block: &'b Block) -> Option<&'b Expr> {
        // A comment in the condition can also come out here.
        let has_comment = self.comments.first().is_some_and(|next| next.start < block.span.end);
        let value = block.value.as_deref()?;
        let alone = block.statements.is_empty() && !has_comment && !value.kind.is_block_like();
        alone.then_some(value)
    }

    fn match_expr(&mut self, value: &Expr, in_place: bool, arms: &[Arm], end: u32) -> Doc {
        let head = concat([
            text(if in_place { "match mut " } else { "match " }),
            self.expr(value),
            text(" "),
        ]);
        let arms = self.lines(
            arms,
            |arm| arm.span,
            |_, _| false,
            |formatter, arm| {
                let mut docs = vec![formatter.pattern(&arm.pattern)];
                if let Some(guard) = &arm.guard {
                    docs.extend([text(" if "), formatter.expr(guard)]);
                }
                docs.extend([text(" => "), formatter.expr(&arm.body)]);
                if !arm.body.kind.is_block_like() {
                    docs.push(text(","));
                }
                concat(docs)
            },
        );
        concat([head, self.braces(arms, end)])
    }

    pub(super) fn block(&mut self, block: &Block) -> Doc {
        enum Line<'a> {
            Statement(&'a Statement),
            Value(&'a Expr),
        }
        let statements = block.statements.iter().map(Line::Statement);
        let entries: Vec<_> = statements.chain(block.value.as_deref().map(Line::Value)).collect();
        let span = |line: &Line| match line {
            Line::Statement(statement) => statement.span,
            Line::Value(value) => value.span,
        };
        let lines = self.lines(
            &entries,
            span,
            |_, _| false,
            |formatter, line| match line {
                Line::Statement(statement) => formatter.statement(statement),
                Line::Value(value) => formatter.expr(value),
            },
        );
        self.braces(lines, block.span.end)
    }

    fn statement(&mut self, statement: &Statement) -> Doc {
        match &statement.kind {
            StatementKind::Let { mutable, pattern, ty, value, otherwise } => {
                let mut docs = vec![text(if *mutable { "let mut " } else { "let " })];
                docs.push(self.pattern(pattern));
                if let Some(ty) = ty {
                    docs.extend([text(": "), self.ty(ty)]);
                }
                docs.extend([text(" = "), self.expr(value)]);
                if let Some(otherwise) = otherwise {
                    docs.extend([text(" else "), self.block(otherwise)]);
                }
                docs.push(text(";"));
                concat(docs)
            }
            StatementKind::Rebind(name) => concat([text("let mut "), self.name(name), text(";")]),
            StatementKind::Assign { place, operator, value } => {
                let operator = operator.map_or("", BinaryOp::text);
                let place = self.expr(place);
                concat([place, text(format!(" {operator}= ")), self.expr(value), text(";")])
            }
            StatementKind::Expr { value, semicolon } => {
                let doc = match &value.kind {
                    ExprKind::If { condition, then, otherwise } => {
                        self.if_expr(condition, then, otherwise.as_deref(), false)
                    }
                    _ => self.expr(value),
                };
                if *semicolon { concat([doc, text(";")]) } else { doc }
            }
        }
    }

    /// A number of a pattern. Spaces and comments can stand after its sign.
    fn number(&self, span: Span) -> Doc {
        let source = span.text(self.source);
        match crate::literal::after_minus(source) {
            Some(number) => text(format!("-{number}")),
            None => text(source),
        }
    }

    fn pattern(&mut self, pattern: &Pattern) -> Doc {
        match &pattern.kind {
            PatternKind::Literal(Literal::Int | Literal::Num | Literal::Float) => {
                self.number(pattern.span)
            }
            PatternKind::Wildcard | PatternKind::Literal(_) | PatternKind::String => {
                self.source_text(pattern.span)
            }
            PatternKind::Range { start, end } => {
                let end_of = |end: &RangeEnd| match end {
                    RangeEnd::Number(span) => self.number(*span),
                    RangeEnd::Const(path) => self.path(path),
                };
                concat([end_of(start), text("..="), end_of(end)])
            }
            PatternKind::Binding { name, ty: None } => self.name(name),
            PatternKind::Binding { name, ty: Some(ty) } => {
                concat([text(format!("{}: ", name.text)), self.ty(ty)])
            }
            PatternKind::Path(path) => self.path(path),
            PatternKind::Tuple { path, fields } => {
                let fields = self.list(("(", ")"), false, fields, |p| p.span, Self::pattern);
                concat([self.path(path), fields])
            }
            PatternKind::Record { path, fields, rest } => {
                let mut docs: Vec<_> = fields
                    .iter()
                    .map(|field| match &field.pattern {
                        None => self.name(&field.name),
                        Some(pattern) => {
                            let name = text(format!("{}: ", field.name.text));
                            concat([name, self.pattern(pattern)])
                        }
                    })
                    .collect();
                if *rest {
                    docs.push(text(".."));
                }
                if docs.is_empty() {
                    return concat([self.path(path), text(" {}")]);
                }
                concat([self.path(path), text(" { "), join(docs, ", "), text(" }")])
            }
            PatternKind::Group(items) if items.len() == 1 => {
                // `(a | b)` is a grouping and `(a,)` a tuple; the source shows which.
                let is_tuple = pattern.span.text(self.source).trim_end_matches(')').trim_end();
                let close = if is_tuple.ends_with(',') { ",)" } else { ")" };
                concat([text("("), self.pattern(&items[0]), text(close)])
            }
            PatternKind::Group(items) => {
                self.list(("(", ")"), false, items, |item| item.span, Self::pattern)
            }
            PatternKind::Or(choices) => {
                let mut docs = Vec::new();
                for (index, choice) in choices.iter().enumerate() {
                    if index > 0 {
                        docs.extend([Doc::Line, text("| ")]);
                    }
                    docs.push(self.pattern(choice));
                }
                let doc = concat(docs);
                if choices.len() > 8 { broken_group(doc) } else { group(doc) }
            }
        }
    }
}

/// An expression whose parts after the first go on their own lines when it is long or has a comment.
fn parts(first: Doc, rest: Vec<Doc>) -> Doc {
    let group = if has_comment(&rest) { broken_group } else { group };
    group(concat([first, indent_if_broken(concat(rest))]))
}

fn has_comment(parts: &[Doc]) -> bool {
    parts.iter().any(|part| matches!(part, Doc::HardLine))
}

fn condition_start(condition: &Condition) -> u32 {
    match condition {
        Condition::Value(value) => value.span.start,
        Condition::Let { pattern, .. } => pattern.span.start,
        Condition::And(left, _) => condition_start(left),
    }
}

fn condition_end(condition: &Condition) -> u32 {
    match condition {
        Condition::Value(value) | Condition::Let { value, .. } => value.span.end,
        Condition::And(_, right) => condition_end(right),
    }
}

fn level(operator: BinaryOp) -> u8 {
    match operator {
        BinaryOp::Or => 1,
        BinaryOp::And => 2,
        BinaryOp::Add | BinaryOp::Sub => 4,
        BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => 5,
        _ => 3,
    }
}

fn field_span(field: &FieldInit) -> crate::span::Span {
    field.name.span.to(field.value.as_ref().map_or(field.name.span, |value| value.span))
}

fn argument_span(arg: &Argument) -> crate::span::Span {
    arg.name.as_ref().map_or(arg.value.span, |name| name.span).to(arg.value.span)
}

/// The last argument starts a body on the call's own line: `spawn(() => {`.
fn opens_body(value: &Expr, only: bool) -> bool {
    match &value.kind {
        ExprKind::Closure { body, .. } => body.kind.is_block_like(),
        ExprKind::Record { .. } | ExprKind::List(_) | ExprKind::Map(_) => only,
        kind => only && kind.is_block_like(),
    }
}

fn is_number(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Literal(literal) => {
            matches!(literal, Literal::Int | Literal::Num | Literal::Float)
        }
        ExprKind::Unary { operator: UnaryOp::Negate, operand } => is_number(operand),
        _ => false,
    }
}

/// The raw form of a string that has `{{` or `}}`, so the text reads as it is. `None` when it has none
/// of them, or an escape.
fn raw_with_braces(string: &str) -> Option<String> {
    let has_braces = string.contains("{{") || string.contains("}}");
    (has_braces && !string.contains('\\'))
        .then(|| format!("r{}", string.replace("{{", "{").replace("}}", "}")))
}

#[cfg(test)]
mod tests {
    use crate::format::tests::formatted;

    #[test]
    fn rebind_formats_as_shorthand_and_keeps_its_comment() {
        let source = "fn main() { let x = 1; let  mut x // keep this value
    ; print(x); }";
        let expected = "fn main() {
    let x = 1;
    // keep this value
    let mut x;
    print(x);
}
";
        assert_eq!(formatted(source), expected);
    }
}
