//! Search loops in the caller let release code replace a call with the code of the predicate.

use super::optional::method_call;
use super::{Builder, ONE, ZERO};
use crate::ast::BinaryOp;
use crate::hir;
use crate::ir::{Callee, Items, Label, Native, Op, Operand, Operands, Slot};

#[derive(Clone, Copy)]
pub(super) struct Search<'a> {
    call: &'a hir::Expr,
    data: &'a hir::Expr,
    test: &'a hir::Expr,
    result: ResultOfSearch,
}

#[derive(Clone, Copy, PartialEq)]
enum ResultOfSearch {
    Index,
    Item,
    FirstFailure,
}

impl<'a> Builder<'_, 'a> {
    pub(super) fn optional_search(&self, call: &'a hir::Expr) -> Option<Search<'a>> {
        let context = self.shared.context;
        let mut result = ResultOfSearch::Index;
        let (data, args) = method_call(call, |callee| {
            if callee.item == context.list && context.is_method(callee, "find") {
                result = ResultOfSearch::Item;
                return true;
            }
            [context.bytes, context.list].contains(&callee.item)
                && context.is_method(callee, "position")
        })?;
        Some(Search { call, data, test: &args[0].value, result })
    }

    /// `count` visits every item. `all` stops at the first false result, `any` at the first true one.
    pub(super) fn predicate_test(&mut self, call: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        if let Some((data, args)) = method_call(call, |callee| {
            callee.item == context.list && context.is_method(callee, "count")
        }) {
            return Some(self.count_matches(data, &args[0].value));
        }
        let mut all = false;
        let (data, args) = method_call(call, |callee| {
            all = context.is_method(callee, "all");
            [context.bytes, context.list].contains(&callee.item)
                && (all || context.is_method(callee, "any"))
        })?;
        if let Some(text) = self.chars_source(data) {
            let outer = std::mem::replace(&mut self.span, call.span);
            let result = self.test_characters(text, &args[0].value, all);
            self.span = outer;
            return Some(result);
        }
        let result = if all { ResultOfSearch::FirstFailure } else { ResultOfSearch::Index };
        let missing = self.label();
        let index = self.search(Search { call, data, test: &args[0].value, result }, missing);
        self.drop(index);
        Some(self.test_result(!all, missing))
    }

    fn test_characters(&mut self, text: &'a hir::Expr, matches: &'a hir::Expr, all: bool) -> Slot {
        let collection = self.value(text);
        let cursor = self.cursor(collection, &text.ty);
        let test = self.value(matches);
        let (next, exhausted, stop) = (self.label(), self.label(), self.label());
        self.op(Op::Label(next));
        let item = self.next_item(&cursor, exhausted);
        self.branch_unless_match(test, item, if all { stop } else { next });
        self.op(Op::Jump(if all { next } else { stop }));
        self.op(Op::Label(stop));
        let result = self.test_result(!all, exhausted);
        self.drop(test);
        self.drop_cursor(&cursor);
        result
    }

    fn count_matches(&mut self, data: &'a hir::Expr, matches: &'a hir::Expr) -> Slot {
        let cursor = self.loop_cursor(data);
        let test = self.value(matches);
        let total = self.word(ZERO);
        let (next, end) = (self.label(), self.label());
        self.op(Op::Label(next));
        let item = self.next_item(&cursor, end);
        self.branch_unless_match(test, item, next);
        let one = self.word(ONE);
        self.move_by(total, BinaryOp::Add, one);
        self.op(Op::Jump(next));
        self.op(Op::Label(end));
        self.drop_cursor(&cursor);
        self.drop(test);
        total
    }

    fn branch_unless_match(&mut self, test: Slot, item: Slot, otherwise: Label) {
        let function = self.fill(|to| Op::Copy { to, from: test });
        let condition = self.call(Callee::Value, vec![function, item]);
        self.take(condition);
        self.op(Op::Branch { condition, otherwise });
    }

    /// Keep the receiver intact while the callback runs. `find` reads the matching item again.
    pub(super) fn search(&mut self, search: Search<'a>, missing: Label) -> Slot {
        let outer = std::mem::replace(&mut self.span, search.call.span);
        let items = self.shared.context.items(&search.data.ty);
        let collection = self.value(search.data);
        let test = self.value(search.test);
        let all = search.result == ResultOfSearch::FirstFailure;
        let index = self.word(ZERO);
        let (next, advance, exhausted, found) =
            (self.label(), self.label(), self.label(), self.label());
        self.op(Op::Label(next));
        self.op(Op::HasItem { items, collection, index, otherwise: exhausted });
        let read = |to| Op::Item {
            to,
            items,
            collection: Operand::kept(collection),
            index: Operand::kept(index),
            is_peek: false,
        };
        let item = self.fill(read);
        self.branch_unless_match(test, item, if all { found } else { advance });
        if !all {
            self.op(Op::Jump(found));
        }
        self.op(Op::Label(advance));
        let one = self.word(ONE);
        self.move_by(index, BinaryOp::Add, one);
        self.op(Op::Jump(next));
        self.op(Op::Label(exhausted));
        for slot in [index, test, collection] {
            self.op(Op::Drop { slot });
        }
        self.op(Op::Jump(missing));
        self.op(Op::Label(found));
        let result = if search.result == ResultOfSearch::Item {
            let value = self.fill(read);
            self.drop(index);
            value
        } else {
            index
        };
        self.drop(test);
        self.drop(collection);
        self.span = outer;
        result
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
        self.branch_unless_match(matches, item, no_match);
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
