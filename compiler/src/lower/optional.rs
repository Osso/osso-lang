//! `items.get(i)` that the program takes apart at once: the item has its own slot, and no `Option` is
//! made. This is so for a list and for `bytes`.

use super::{Builder, FALSE, TRUE, ZERO};
use crate::hir::{self, ExprKind};
use crate::ir::{Constant, Items, Label, Op, Operand, Slot};
use crate::types::Type;

pub(super) struct Get<'a> {
    collection: &'a hir::Expr,
    index: &'a hir::Expr,
    items: Items,
    has_floats: bool,
}

/// A read of an item whose operands are in slots.
struct Read {
    items: Items,
    collection: Operand,
    index: Operand,
}

impl<'a> Builder<'_, 'a> {
    /// The parts of `items.get(i)`.
    pub(super) fn get_of(&self, expr: &'a hir::Expr) -> Option<Get<'a>> {
        let context = self.shared.context;
        let (collection, args) = method_call(expr, |callee| {
            (callee.item == context.list || callee.item == context.bytes)
                && context.is_method(callee, "get")
        })?;
        let Type::Named(option) = &expr.ty else { unreachable!("`get` gives an `Option`") };
        Some(Get {
            collection,
            index: &args[0].value,
            items: context.items(&collection.ty),
            has_floats: self.is_float(&option.args[0]),
        })
    }

    /// The value of a `match` or a `let`, as `matched_value` gives it: `parts` has the slot of the item,
    /// and `present` the slot that says whether there is one.
    pub(super) fn matched_get(&mut self, get: &Get<'a>) -> Slot {
        let (collection, index) = self.operands(get.collection, get.index);
        let read = Read { items: get.items, collection, index };
        let (value, item, present) = (self.slot(), self.slot(), self.slot());
        let (missing, end) = (self.label(), self.label());
        self.read_item(&read, item, missing);
        self.op(Op::Word { to: present, word: TRUE });
        self.op(Op::Jump(end));
        self.op(Op::Label(missing));
        // Each path fills the slot, because its drop does not look at `present`.
        self.op(if get.has_floats {
            Op::Constant { to: item, constant: Constant::Float(0_f64.to_bits()) }
        } else {
            Op::Word { to: item, word: ZERO }
        });
        self.op(Op::Word { to: present, word: FALSE });
        self.op(Op::Label(end));
        self.drop_operands(&read);
        self.live.push(item);
        self.parts.insert(value, vec![item]);
        self.present.insert(value, present);
        value
    }

    /// `items.get(i).unwrap_or(other)`, or `None` for another expression.
    pub(super) fn get_or(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        let (optional, args) = method_call(expr, |callee| {
            callee.item == context.option && context.is_method(callee, "unwrap_or")
        })?;
        let get = self.get_of(optional)?;
        let other = &args[0].value;
        let kept = if self.changes_nothing(get.index) && self.changes_nothing(other) {
            self.peek(get.collection)
        } else {
            None
        };
        let collection = kept.map_or_else(|| self.value(get.collection).into(), Operand::kept);
        let index = self.value(get.index).into();
        let read = Read { items: get.items, collection, index };
        // `get` changes nothing and cannot panic, so nobody sees that `other` comes before it.
        let other = self.value(other);
        let result = self.slot();
        let (missing, end) = (self.label(), self.label());
        self.read_item(&read, result, missing);
        self.op(Op::Drop { slot: other });
        self.op(Op::Jump(end));
        self.op(Op::Label(missing));
        self.move_to(result, other);
        self.op(Op::Label(end));
        self.drop_operands(&read);
        self.live.push(result);
        Some(result)
    }

    /// Fills `to` with the item, or continues at `missing`. It keeps the operands.
    fn read_item(&mut self, read: &Read, to: Slot, missing: Label) {
        let (items, collection, index) = (read.items, read.collection.slot, read.index.slot);
        self.op(Op::HasItem { items, collection, index, otherwise: missing });
        let (collection, index) = (Operand::kept(collection), Operand::kept(index));
        self.op(Op::Item { to, items, collection, index, is_peek: false });
    }

    fn drop_operands(&mut self, read: &Read) {
        for operand in [read.index, read.collection] {
            if !operand.is_kept {
                self.drop(operand.slot);
            }
        }
    }
}

/// The receiver and the arguments of a method call that `is_wanted` accepts.
pub(super) fn method_call(
    expr: &hir::Expr,
    is_wanted: impl FnOnce(&hir::Callee) -> bool,
) -> Option<(&hir::Expr, &[hir::Arg])> {
    match &expr.kind {
        ExprKind::Call { callee, receiver: Some(receiver), args } if is_wanted(callee) => {
            Some((receiver, args))
        }
        _ => None,
    }
}
