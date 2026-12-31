//! Candidate values from `requires`. Random inputs rarely meet `key.len() == 32` or `sep == b","`.

use crate::analysis::Analysis;
use crate::ast::BinaryOp;
use crate::check::{BodyId, literal_value, negate_literal};
use crate::hir::{Body, Conversion, Expr, ExprKind, LocalId};
use crate::ir::Constant;
use crate::program::{ModuleId, Program};
use crate::resolve::ItemId;
use crate::signature::Signature;
use crate::standard::PRELUDE;
use foldhash::HashMap;
use osso_runtime::contract::{Equality, Hints, Length};
use osso_runtime::value::Data;

pub fn input_hints(
    constants: &mut Constants<'_>,
    body: &Body,
    program: &Program,
    module: ModuleId,
) -> HashMap<LocalId, Hints> {
    let mut inputs = HashMap::default();
    let mut pending: Vec<_> = body.requires.iter().map(|expr| (expr, false)).collect();
    while let Some((condition, conditional)) = pending.pop() {
        let ExprKind::Binary { operator, left, right } = &condition.kind else { continue };
        if matches!(operator, BinaryOp::And | BinaryOp::Or) {
            let conditional = conditional || matches!(operator, BinaryOp::Or);
            pending.extend([(right.as_ref(), conditional), (left.as_ref(), conditional)]);
        }
        if !matches!(operator, BinaryOp::Eq) {
            continue;
        }
        if let Some((local, earlier)) = equal_parameters(body, left, right) {
            let hints = inputs.entry(local).or_insert_with(Hints::default);
            hints.equalities.push(Equality { earlier, conditional });
        } else if let Some((local, length)) = constants
            .length_input(program, left, right)
            .or_else(|| constants.length_input(program, right, left))
        {
            inputs.entry(local).or_default().lengths.push(length);
        } else if let Some((local, value)) = constants
            .literal_input(&left.kind, right, program, module)
            .or_else(|| constants.literal_input(&right.kind, left, program, module))
        {
            inputs.entry(local).or_default().literals.push(value);
        }
    }
    inputs
}

/// Generate in declaration order even when the comparison is written in reverse.
fn equal_parameters(body: &Body, left: &Expr, right: &Expr) -> Option<(LocalId, usize)> {
    let (ExprKind::Local(a), ExprKind::Local(b)) = (&left.kind, &right.kind) else { return None };
    if a == b || left.ty != right.ty {
        return None;
    }
    let i = body.params.iter().position(|id| id == a)?;
    let j = body.params.iter().position(|id| id == b)?;
    Some((body.params[i.max(j)], i.min(j)))
}

fn before_promotion(kind: &ExprKind) -> (&ExprKind, bool) {
    match kind {
        ExprKind::Convert { conversion: Conversion::IntToNum, value } => (&value.kind, true),
        other => (other, false),
    }
}

pub struct Constants<'a> {
    analysis: &'a Analysis,
    literals: &'a HashMap<ItemId, Constant>,
    values: HashMap<ItemId, Resolved<'a>>,
}

/// Retain the defining module for literals whose escapes refer to source text.
#[derive(Clone, Copy)]
struct Resolved<'a> {
    module: ModuleId,
    expression: &'a Expr,
    text: Option<&'a Constant>,
    whole: Option<i128>,
}

/// Each number, and their sum: `HEAD + 20 * i + 20 <= data.len()` needs more than each of them.
pub fn numbers(constants: &mut Constants<'_>, body: &Body) -> Vec<i64> {
    let mut found = Vec::new();
    body.requires.iter().for_each(|condition| constants.add_numbers(condition, &mut found));
    let sum = found.iter().try_fold(0_i64, |sum, number| sum.checked_add(*number));
    found.extend(sum);
    found.sort_unstable();
    found.dedup();
    found
}

impl<'a> Constants<'a> {
    pub fn new(analysis: &'a Analysis, literals: &'a HashMap<ItemId, Constant>) -> Self {
        Self { analysis, literals, values: HashMap::default() }
    }

    fn literal_input(
        &mut self,
        local: &ExprKind,
        value: &Expr,
        program: &Program,
        module: ModuleId,
    ) -> Option<(LocalId, Constant)> {
        let (local, promoted) = before_promotion(local);
        let ExprKind::Local(id) = local else { return None };
        let mut resolved = self.resolve(module, value)?;
        if let Some(text) = resolved.text {
            return Some((*id, text.clone()));
        }
        if let Some(number) = resolved.whole.and_then(|n| i64::try_from(n).ok()) {
            return Some((*id, Constant::Number(number.to_string().into())));
        }
        // Promotion permits a comparison with a fraction, not a fractional int argument.
        if promoted {
            return None;
        }
        let mut negative = false;
        while let ExprKind::Negate(inner) = &resolved.expression.kind {
            negative = !negative;
            resolved = self.resolve(resolved.module, inner)?;
        }
        let source = &program.module(resolved.module).source.text;
        let literal = self.argument_literal(resolved.expression, source)?;
        Some((*id, if negative { negate_literal(literal)? } else { literal }))
    }

    fn length_input(
        &mut self,
        program: &Program,
        call: &Expr,
        value: &Expr,
    ) -> Option<(LocalId, Length)> {
        let (kind, _) = before_promotion(&call.kind);
        let ExprKind::Call { callee, receiver: Some(receiver), .. } = kind else {
            return None;
        };
        let ExprKind::Local(local) = receiver.kind else { return None };
        let Signature::Type(ty) = self.analysis.signatures.get(callee.item) else { return None };
        if program.module(callee.item.module).source.name != PRELUDE {
            return None;
        }
        let method = &ty.methods[callee.method? as usize].name;
        let utf8_bytes = match (&*ty.name, &**method) {
            ("str", "byte_len") => true,
            ("str", "char_count") | ("bytes" | "List" | "Set" | "Map", "len") => false,
            _ => return None,
        };
        let count = usize::try_from(self.known(value)?).ok()?;
        Some((local, Length { count, utf8_bytes }))
    }

    fn argument_literal(&mut self, expr: &Expr, source: &str) -> Option<Constant> {
        let literal = if let ExprKind::Binary { operator: BinaryOp::Div, left, right } = &expr.kind
        {
            let (n, d) = (self.known(left)?, self.known(right)?);
            if d == 0 {
                return None;
            }
            Constant::Number(format!("{n}/{d}").into())
        } else {
            literal_value(expr, source)?
        };
        match literal {
            Constant::Bytes(_) | Constant::Str(_) | Constant::Float(_) => Some(literal),
            Constant::Number(_) if matches!(literal.value().data(), Some(Data::Ratio(_))) => {
                Some(literal)
            }
            _ => None,
        }
    }

    fn add_numbers(&mut self, expr: &Expr, found: &mut Vec<i64>) {
        if let Some(number) = self.known(expr) {
            return found.push(number);
        }
        let mut add = |expr: &Expr| self.add_numbers(expr, found);
        match &expr.kind {
            ExprKind::Not(value)
            | ExprKind::Negate(value)
            | ExprKind::Field { value, .. }
            | ExprKind::Convert { value, .. } => add(value),
            ExprKind::Binary { left, right, .. }
            | ExprKind::Index { value: left, index: right } => {
                add(left);
                add(right);
            }
            ExprKind::Call { receiver, args, .. } => {
                receiver.iter().for_each(|receiver| add(receiver));
                args.iter().for_each(|arg| add(&arg.value));
            }
            ExprKind::Closure { body, .. } => add(body),
            ExprKind::Block { statements, value: Some(value) } if statements.is_empty() => {
                add(value)
            }
            _ => {}
        }
    }

    /// The value of an expression that has only literals and constants.
    fn known(&mut self, expr: &Expr) -> Option<i64> {
        self.signed_whole(expr)?.try_into().ok()
    }

    // Keep the magnitude of i64::MIN through signs and aliases, not binary operations.
    fn signed_whole(&mut self, expr: &Expr) -> Option<i128> {
        match &expr.kind {
            ExprKind::Literal(Constant::Number(text)) => whole_literal(text),
            ExprKind::Const(item) => self.constant(*item)?.whole,
            ExprKind::Negate(value) => self.signed_whole(value)?.checked_neg(),
            ExprKind::Convert { value, .. } => self.signed_whole(value),
            ExprKind::Binary { operator, left, right } => {
                whole_result(*operator, self.known(left)?, self.known(right)?).map(i128::from)
            }
            _ => None,
        }
    }

    fn resolve<'b>(&mut self, module: ModuleId, expression: &'b Expr) -> Option<Resolved<'b>>
    where
        'a: 'b,
    {
        if let ExprKind::Const(item) = expression.kind {
            return self.constant(item);
        }
        Some(Resolved { module, expression, text: None, whole: self.signed_whole(expression) })
    }

    fn constant(&mut self, item: ItemId) -> Option<Resolved<'a>> {
        if let Some(value) = self.values.get(&item) {
            return Some(*value);
        }
        let body = self.analysis.body(BodyId { item, method: None })?;
        let mut value = self.resolve(item.module, &body.value)?;
        if let Some(text @ Constant::Str(_)) = self.literals.get(&item) {
            value.text = Some(text);
        }
        self.values.insert(item, value);
        Some(value)
    }
}

fn whole_literal(text: &str) -> Option<i128> {
    if text.contains(['.', 'e', 'E']) {
        osso_runtime::number::parse_num(text)?.as_wide()
    } else {
        text.parse().ok()
    }
}

fn whole_result(operator: BinaryOp, left: i64, right: i64) -> Option<i64> {
    match operator {
        BinaryOp::Add => left.checked_add(right),
        BinaryOp::Sub => left.checked_sub(right),
        BinaryOp::Mul => left.checked_mul(right),
        BinaryOp::Div if left.checked_rem(right)? == 0 => left.checked_div(right),
        _ => None,
    }
}
