//! `items.partition_point(item => item < x)`: a loop here calls the closure, so release code can put the
//! code of the closure in place of the call.

use super::optional::method_call;
use super::{Builder, ONE, ZERO};
use crate::ast::BinaryOp;
use crate::hir;
use crate::ir::{Callee, Items, Native, Op, Operand, Operands, Slot};

impl<'a> Builder<'_, 'a> {
    /// The value of such a call, or `None` for another expression.
    pub(super) fn partition_point(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        let (list, args) = method_call(expr, |callee| {
            callee.item == context.list && context.is_method(callee, "partition_point")
        })?;
        let matches = &args[0].value;
        let kept = if self.changes_nothing(matches) { self.peek(list) } else { None };
        let list = kept.map_or_else(|| self.value(list).into(), Operand::kept);
        let matches = self.value(matches);
        // All items before `low` match, and none from `high` on.
        let (low, high) = (self.slot(), self.slot());
        self.op(Op::Word { to: low, word: ZERO });
        self.op(Op::Length { to: high, items: Items::List, collection: list.slot });
        self.live.extend([low, high]);
        let (next, no_match, end) = (self.label(), self.label(), self.label());
        self.at(expr.span);
        self.op(Op::Label(next));
        let is_open = self.typed_operation(
            BinaryOp::Less,
            Operands::Ints,
            Operand::kept(low),
            Operand::kept(high),
        );
        self.take(is_open);
        self.op(Op::Branch { condition: is_open, otherwise: end });
        let middle = self.middle(low, high);
        let items = Items::List;
        let (collection, index) = (Operand::kept(list.slot), Operand::kept(middle));
        let item = self.fill(|to| Op::Item { to, items, collection, index, is_peek: false });
        let function = self.fill(|to| Op::Copy { to, from: matches });
        let is_match = self.call(Callee::Value, vec![function, item]);
        self.take(is_match);
        self.op(Op::Branch { condition: is_match, otherwise: no_match });
        self.op(Op::Drop { slot: low });
        self.op(Op::Copy { to: low, from: middle });
        let one = self.word(ONE);
        self.move_by(low, BinaryOp::Add, one);
        self.op(Op::Drop { slot: middle });
        self.op(Op::Jump(next));
        self.op(Op::Label(no_match));
        self.take(middle);
        self.op(Op::Drop { slot: high });
        self.op(Op::Move { to: high, from: middle });
        self.op(Op::Jump(next));
        self.op(Op::Label(end));
        self.drop(high);
        self.drop(matches);
        if !list.is_kept {
            self.drop(list.slot);
        }
        Some(low)
    }

    fn middle(&mut self, low: Slot, high: Slot) -> Slot {
        let int = self.shared.context.int;
        let sum = self.typed_operation(
            BinaryOp::Add,
            Operands::Ints,
            Operand::kept(low),
            Operand::kept(high),
        );
        let one = self.word(ONE);
        let halve = self.shared.context.method(int, "shift_right");
        self.call(
            Callee::Native(Native { item: int, method: Some(halve), is_opened: false }),
            vec![sum, one],
        )
    }
}
