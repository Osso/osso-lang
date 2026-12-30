//! Direct slices pass both bounds to the runtime without constructing a range.

use super::optional::method_call;
use super::{Builder, FALSE, TRUE};
use crate::hir::{self, ExprKind};
use crate::ir::{Callee, Helper, Slot};

impl<'a> Builder<'_, 'a> {
    /// A prefix or slice of `text.chars()` joined with `""` needs only the original text.
    pub(super) fn character_part(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        let (part, args) = method_call(expr, |callee| {
            callee.item == context.list && context.is_method(callee, "join")
        })?;
        if !matches!(&args[0].value.kind, ExprKind::String(parts) if parts.is_empty()) {
            return None;
        }
        if let Some((chars, args)) = method_call(part, |callee| {
            callee.item == context.list && context.is_method(callee, "take")
        }) {
            let text = self.value(self.chars_source(chars)?);
            let count = self.value(&args[0].value);
            self.span = expr.span;
            return Some(self.call(Callee::Helper(Helper::CharacterPrefix), vec![text, count]));
        }
        self.direct_slice(part, Helper::CharacterSlice)
    }

    pub(super) fn slice_char_count(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let text = self.text_source(expr, "char_count")?;
        self.direct_slice(text, Helper::SliceCharCount)
    }

    pub(super) fn direct_slice(&mut self, expr: &'a hir::Expr, helper: Helper) -> Option<Slot> {
        let context = self.shared.context;
        let (items, args) = method_call(expr, |callee| {
            [context.list, context.bytes, context.str].contains(&callee.item)
                && context.is_method(callee, "slice")
        })?;
        let ExprKind::Range { start, end, inclusive } = &args[0].value.kind else { return None };
        let source = match helper {
            Helper::CharacterSlice => self.chars_source(items)?,
            _ => items,
        };
        let items = self.value(source);
        let start = self.value(start);
        let end = self.value(end);
        let inclusive = self.word(if *inclusive { TRUE } else { FALSE });
        self.span = expr.span;
        Some(self.call(Callee::Helper(helper), vec![items, start, end, inclusive]))
    }
}
