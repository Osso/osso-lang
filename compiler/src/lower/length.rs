//! `items.len()` and `items.is_empty()`: compiled code reads the length from the object. This is so for a
//! list, `bytes` and `str`.

use super::optional::method_call;
use super::{Builder, ZERO};
use crate::ast::BinaryOp;
use crate::hir;
use crate::ir::{Callee, Helper, Items, Op, Operands, Slot};

impl<'a> Builder<'_, 'a> {
    fn list_length_without_list(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        if let Some(text) = self.chars_source(expr) {
            let method = context.method(context.str, "char_count");
            let text = self.value(text);
            return Some(self.call(context.code(context.str, Some(method)), vec![text]));
        }
        let (source, args) = method_call(expr, |callee| {
            [context.str, context.bytes].contains(&callee.item)
                && context.is_method(callee, "split")
        })?;
        let source = self.value(source);
        let separator = self.value(&args[0].value);
        self.span = expr.span;
        Some(self.call(Callee::Helper(Helper::SplitLength), vec![source, separator]))
    }

    /// The value of such a call, or `None` for another expression.
    pub(super) fn length(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        let mut items = Items::Other;
        let mut is_test = false;
        let (value, _) = method_call(expr, |callee| {
            let name;
            (items, name) = if callee.item == context.list {
                (Items::List, "len")
            } else if callee.item == context.bytes {
                (Items::Bytes, "len")
            } else if callee.item == context.str {
                (Items::Text, "byte_len")
            } else {
                return false;
            };
            is_test = context.is_method(callee, "is_empty");
            is_test || context.is_method(callee, name)
        })?;
        if items == Items::List
            && !is_test
            && let Some(length) = self.list_length_without_list(value)
        {
            return Some(length);
        }
        let collection = self.operand(value);
        // In `x.slice(..x.len() - 1)` the receiver already holds x. Read its length there,
        // so the receiver can take x at its last use. The range start is a literal word.
        let previous = self.code.iter().rev().find(|op| !matches!(op, Op::Word { .. }));
        let source = match previous {
            Some(Op::Copy { from, to }) if *from == collection.slot => *to,
            _ => collection.slot,
        };
        let length = self.fill(|to| Op::Length { to, items, collection: source });
        if !collection.is_kept {
            self.drop(collection.slot);
        }
        if !is_test {
            return Some(length);
        }
        let zero = self.word(ZERO);
        self.at(expr.span);
        Some(self.typed_operation(BinaryOp::Eq, Operands::Ints, length, zero))
    }
}
