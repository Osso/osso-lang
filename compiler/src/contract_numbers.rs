//! The whole numbers that the `requires` of a function names. The check of its contract makes inputs
//! near them, because random inputs never meet `key.len() == 32`.

use crate::analysis::Analysis;
use crate::ast::BinaryOp;
use crate::check::BodyId;
use crate::hir::{Body, Expr, ExprKind};
use crate::ir::Constant;

/// Each number, and their sum: `HEAD + 20 * i + 20 <= data.len()` needs more than each of them.
pub fn numbers(analysis: &Analysis, body: &Body) -> Vec<i64> {
    let mut found = Vec::new();
    body.requires.iter().for_each(|condition| add_numbers(analysis, condition, &mut found));
    let sum = found.iter().try_fold(0_i64, |sum, number| sum.checked_add(*number));
    found.extend(sum);
    found.sort_unstable();
    found.dedup();
    found
}

fn add_numbers(analysis: &Analysis, expr: &Expr, found: &mut Vec<i64>) {
    if let Some(number) = known(analysis, expr) {
        return found.push(number);
    }
    let mut add = |expr: &Expr| add_numbers(analysis, expr, found);
    match &expr.kind {
        ExprKind::Not(value)
        | ExprKind::Negate(value)
        | ExprKind::Field { value, .. }
        | ExprKind::Convert { value, .. } => add(value),
        ExprKind::Binary { left, right, .. } | ExprKind::Index { value: left, index: right } => {
            add(left);
            add(right);
        }
        ExprKind::Call { receiver, args, .. } => {
            receiver.iter().for_each(|receiver| add(receiver));
            args.iter().for_each(|arg| add(&arg.value));
        }
        ExprKind::Closure { body, .. } => add(body),
        ExprKind::Block { statements, value: Some(value) } if statements.is_empty() => add(value),
        _ => {}
    }
}

/// The value of an expression that has only literals and constants.
fn known(analysis: &Analysis, expr: &Expr) -> Option<i64> {
    match &expr.kind {
        ExprKind::Literal(Constant::Number(text)) if text.contains(['.', 'e', 'E']) => {
            osso_runtime::number::parse_num(text)?.as_wide()?.try_into().ok()
        }
        ExprKind::Literal(Constant::Number(text)) => text.parse().ok(),
        ExprKind::Const(item) => {
            let id = BodyId { item: *item, method: None };
            known(analysis, &analysis.body(id)?.value)
        }
        ExprKind::Negate(value) => known(analysis, value)?.checked_neg(),
        ExprKind::Convert { value, .. } => known(analysis, value),
        ExprKind::Binary { operator, left, right } => {
            whole_result(*operator, known(analysis, left)?, known(analysis, right)?)
        }
        _ => None,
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
