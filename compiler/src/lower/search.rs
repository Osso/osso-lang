//! Search loops in the caller let release code replace a call with the code of the predicate.

use super::optional::{MISSING, method_call};
use super::{Builder, ONE, ZERO};
use crate::ast::BinaryOp;
use crate::hir;
use crate::ir::{Callee, Items, Native, Op, Operand, Operands, Slot};

impl<'a> Builder<'_, 'a> {
    /// `bytes.all` stops at the first false result, `bytes.any` at the first true one.
    pub(super) fn byte_test(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        let mut all = false;
        let (data, args) = method_call(expr, |callee| {
            all = context.is_method(callee, "all");
            callee.item == context.bytes && (all || context.is_method(callee, "any"))
        })?;
        let index = self.search_bytes(data, &args[0].value, all);
        let missing = self.label();
        self.op(Op::IsItem { value: index, otherwise: missing });
        self.drop(index);
        Some(self.test_result(!all, missing))
    }

    /// The index that stops the search, or the opened word for `None`.
    pub(super) fn search_bytes(
        &mut self,
        data: &'a hir::Expr,
        test: &'a hir::Expr,
        all: bool,
    ) -> Slot {
        let collection = self.value(data);
        let test = self.value(test);
        let index = self.word(ZERO);
        let (next, advance, exhausted, found) =
            (self.label(), self.label(), self.label(), self.label());
        let items = Items::Bytes;
        self.op(Op::Label(next));
        self.op(Op::HasItem { items, collection, index, otherwise: exhausted });
        let byte = self.fill(|to| Op::Item {
            to,
            items,
            collection: Operand::kept(collection),
            index: Operand::kept(index),
            is_peek: false,
        });
        let function = self.fill(|to| Op::Copy { to, from: test });
        let condition = self.call(Callee::Value, vec![function, byte]);
        self.take(condition);
        self.op(Op::Branch { condition, otherwise: if all { found } else { advance } });
        if !all {
            self.op(Op::Jump(found));
        }
        self.op(Op::Label(advance));
        let one = self.word(ONE);
        self.move_by(index, BinaryOp::Add, one);
        self.op(Op::Jump(next));
        self.op(Op::Label(exhausted));
        self.op(Op::Drop { slot: index });
        self.op(Op::Word { to: index, word: MISSING });
        self.op(Op::Label(found));
        self.drop(test);
        self.drop(collection);
        index
    }

    /// The value of `items.partition_point(...)`, or `None` for another expression.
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
