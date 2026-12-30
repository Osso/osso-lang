//! `items.slice(a..b)`: the runtime gets both ends, and no range is made. This is so for a list, `bytes`
//! and `str`.

use super::optional::method_call;
use super::{Builder, FALSE, TRUE};
use crate::hir::{self, ExprKind};
use crate::ir::{Callee, Helper, Slot};

impl<'a> Builder<'_, 'a> {
    /// `text.chars().take(n).join("")` is a prefix in scalars, not bytes.
    pub(super) fn character_prefix(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        let (prefix, args) = method_call(expr, |callee| {
            callee.item == context.list && context.is_method(callee, "join")
        })?;
        if !matches!(&args[0].value.kind, ExprKind::String(parts) if parts.is_empty()) {
            return None;
        }
        let (chars, args) = method_call(prefix, |callee| {
            callee.item == context.list && context.is_method(callee, "take")
        })?;
        let text = self.value(self.chars_source(chars)?);
        let count = self.value(&args[0].value);
        self.at(expr.span);
        Some(self.call(Callee::Helper(Helper::CharacterPrefix), vec![text, count]))
    }

    /// A direct slice with a range expression.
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
