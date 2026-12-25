//! `items.slice(a..b)`: the runtime gets both ends, and no range is made. This is so for a list, `bytes`
//! and `str`.

use super::optional::method_call;
use super::{Builder, FALSE, TRUE};
use crate::hir::{self, ExprKind};
use crate::ir::{Callee, Helper, Slot};

impl<'a> Builder<'_, 'a> {
    /// The value of such a call, or `None` for another expression.
    pub(super) fn slice(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        let (items, args) = method_call(expr, |callee| {
            [context.list, context.bytes, context.str].contains(&callee.item)
                && context.is_method(callee, "slice")
        })?;
        let ExprKind::Range { start, end, inclusive } = &args[0].value.kind else { return None };
        let items = self.value(items);
        let start = self.value(start);
        let end = self.value(end);
        let inclusive = self.word(if *inclusive { TRUE } else { FALSE });
        self.at(expr.span);
        Some(self.call(Callee::Helper(Helper::Slice), vec![items, start, end, inclusive]))
    }
}
