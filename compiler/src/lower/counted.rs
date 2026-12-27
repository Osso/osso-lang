//! `for` over the ints of a range, also with `reversed()` or `step_by(4)`: compiled code counts and
//! builds no list.

use super::optional::method_call;
use super::{Builder, Loop, ONE};
use crate::ast::BinaryOp;
use crate::hir::{self, ExprKind};
use crate::ir::{Constant, Op, Operand, Operands, Slot};

enum Order<'a> {
    Up,
    Down,
    /// The literal of the step.
    Steps(&'a hir::Expr),
}

impl<'a> Builder<'_, 'a> {
    /// Lowers such a loop, or gives `None` for another one.
    pub(super) fn for_ints(
        &mut self,
        pattern: &'a hir::Pattern,
        values: &'a hir::Expr,
        body: &'a hir::Expr,
    ) -> Option<Slot> {
        let (range, order) = self.order_of(values);
        let ExprKind::Range { start, end: last, inclusive } = &range.kind else { return None };
        let start = self.value(start);
        let last = self.value(last);
        let is_down = matches!(order, Order::Down);
        // The place that moves, and the one where the loop ends.
        let (first, limit) = if is_down { (last, start) } else { (start, last) };
        let position = self.slot();
        self.move_to(position, first);
        self.live.push(position);
        let (next, end) = (self.label(), self.label());
        let depth = self.live.len();
        self.op(Op::Label(next));
        self.at(range.span);
        let (low, high) = if is_down { (limit, position) } else { (position, limit) };
        let operator = if *inclusive { BinaryOp::LessEq } else { BinaryOp::Less };
        let has_next =
            self.typed_operation(operator, Operands::Ints, Operand::kept(low), Operand::kept(high));
        self.take(has_next);
        self.op(Op::Branch { condition: has_next, otherwise: end });
        // The end of `a..b` is not a value of the loop, and the end of `a..=b` is one.
        let is_end_first = is_down && !inclusive;
        if is_end_first {
            let one = self.word(ONE);
            self.move_by(position, BinaryOp::Sub, one);
        }
        let value = self.fill(|to| Op::Copy { to, from: position });
        if !is_end_first {
            let distance = match order {
                Order::Steps(step) => self.value(step),
                Order::Up | Order::Down => self.word(ONE),
            };
            let operator = if is_down { BinaryOp::Sub } else { BinaryOp::Add };
            self.move_by(position, operator, distance);
        }
        self.bind_owned(pattern, value);
        self.for_body(body, Loop { next, end, result: None, depth });
        self.op(Op::Label(end));
        self.drop(position);
        self.drop(limit);
        Some(self.unit())
    }

    fn order_of(&self, values: &'a hir::Expr) -> (&'a hir::Expr, Order<'a>) {
        let context = self.shared.context;
        let is_method = |callee: &hir::Callee, name| {
            callee.item == context.range && context.is_method(callee, name)
        };
        if let Some((range, _)) = method_call(values, |callee| is_method(callee, "reversed")) {
            return (range, Order::Down);
        }
        match method_call(values, |callee| is_method(callee, "step_by")) {
            Some((range, [step])) if is_positive_literal(&step.value) => {
                (range, Order::Steps(&step.value))
            }
            _ => (values, Order::Up),
        }
    }
}

fn is_positive_literal(step: &hir::Expr) -> bool {
    let ExprKind::Literal(Constant::Number(digits)) = &step.kind else { return false };
    digits.parse::<u32>().is_ok_and(|step| step > 0)
}
