//! `for (a, b) in left.zip(right)` and `for (index, item) in items.enumerate()`: compiled code goes
//! through the lists themselves and builds no list of tuples.

use super::optional::method_call;
use super::{Builder, Loop, ZERO};
use crate::hir::{self, PatternKind};
use crate::ir::{Callee, Helper, Op, Slot};

impl<'a> Builder<'_, 'a> {
    /// Lowers such a loop, or gives `None` for another one.
    pub(super) fn for_pairs(
        &mut self,
        pattern: &'a hir::Pattern,
        values: &'a hir::Expr,
        body: &'a hir::Expr,
    ) -> Option<Slot> {
        let PatternKind::Product(fields) = &pattern.kind else { return None };
        let [first, second] = &fields[..] else { return None };
        let context = self.shared.context;
        let mut is_zip = false;
        let (list, args) = method_call(values, |callee| {
            is_zip = callee.item == context.list && context.is_method(callee, "zip");
            is_zip || callee.item == context.list && context.is_method(callee, "enumerate")
        })?;
        let list = self.value(list);
        // The other list, or the index of the next item.
        let other = if is_zip { self.value(&args[0].value) } else { self.word(ZERO) };
        let items = self.call(Callee::Helper(Helper::Iterate), vec![list]);
        let other =
            if is_zip { self.call(Callee::Helper(Helper::Iterate), vec![other]) } else { other };

        let (next, end) = (self.label(), self.label());
        let (finished, is_shorter) = (self.label(), self.label());
        let depth = self.live.len();
        self.op(Op::Label(next));
        let item = self.next_item(items, finished);
        if is_zip {
            let partner = self.next_item(other, is_shorter);
            self.bind_owned(first, item);
            self.bind_owned(second, partner);
        } else {
            let index = self.count_on(other);
            self.bind_owned(first, index);
            self.bind_owned(second, item);
        }
        self.for_body(body, Loop { next, end, result: None, depth });
        if is_zip {
            self.op(Op::Label(is_shorter));
            self.op(Op::Drop { slot: item });
        }
        self.op(Op::Label(finished));
        self.op(Op::Label(end));
        self.drop(other);
        self.drop(items);
        Some(self.unit())
    }

    fn next_item(&mut self, iterator: Slot, finished: crate::ir::Label) -> Slot {
        let address = self.address_of(iterator);
        let item = self.call(Callee::Helper(Helper::Next), vec![address]);
        self.op(Op::IsItem { value: item, otherwise: finished });
        item
    }
}
