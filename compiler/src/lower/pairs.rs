//! `for (a, b) in left.zip(right)` and `for (index, item) in items.enumerate()`: compiled code goes
//! through the lists themselves and builds no list of tuples.

use super::cursor::Cursor;
use super::optional::method_call;
use super::{Builder, Loop, ZERO};
use crate::hir::{self, PatternKind};
use crate::ir::{Op, Slot};

/// What a loop takes together with each item.
enum Other {
    Items(Cursor),
    Index(Slot),
}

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
        let list_type = &list.ty;
        let list = self.value(list);
        let partner = is_zip.then(|| (self.value(&args[0].value), &args[0].value.ty));
        let items = self.cursor(list, list_type);
        let other = match partner {
            Some((partner, ty)) => Other::Items(self.cursor(partner, ty)),
            None => Other::Index(self.word(ZERO)),
        };

        let (next, end) = (self.label(), self.label());
        let (finished, is_shorter) = (self.label(), self.label());
        let depth = self.live.len();
        self.op(Op::Label(next));
        let item = self.next_item(&items, finished);
        match &other {
            Other::Items(other) => {
                let partner = self.next_item(other, is_shorter);
                self.bind_owned(first, item);
                self.bind_owned(second, partner);
            }
            Other::Index(index) => {
                let index = self.count_on(*index);
                self.bind_owned(first, index);
                self.bind_owned(second, item);
            }
        }
        self.for_body(body, Loop { next, end, result: None, depth });
        if is_zip {
            self.op(Op::Label(is_shorter));
            self.op(Op::Drop { slot: item });
        }
        self.op(Op::Label(finished));
        self.op(Op::Label(end));
        match &other {
            Other::Items(other) => self.drop_cursor(other),
            Other::Index(index) => self.drop(*index),
        }
        self.drop_cursor(&items);
        Some(self.unit())
    }
}
