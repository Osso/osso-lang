//! `items.get(i)` that the program takes apart at once: the item has its own slot, and no `Option` is
//! made. This is so for a list, a map and for `bytes`.

use super::{Builder, FALSE, SOME, TRUE, ZERO};
use crate::hir::{self, ExprKind, Part};
use crate::ir::{Callee, Constant, Helper, Items, Label, Op, Operand, Slot};
use crate::types::Type;

pub(super) struct Get<'a> {
    collection: &'a hir::Expr,
    index: &'a hir::Expr,
    items: Items,
    has_floats: bool,
}

/// A read of an item whose operands are in slots. `Items::Other` is a map.
struct Read {
    items: Items,
    collection: Operand,
    index: Operand,
}

/// Where the value of an `Option` comes from.
enum Source {
    Item(Read),
    Option(Operand),
}

impl<'a> Builder<'_, 'a> {
    /// The parts of `items.get(i)`.
    pub(super) fn get_of(&self, expr: &'a hir::Expr) -> Option<Get<'a>> {
        let context = self.shared.context;
        let (collection, args) = method_call(expr, |callee| {
            [context.list, context.map, context.bytes].contains(&callee.item)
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
        self.live.extend([present, item]);
        self.parts.insert(value, vec![item]);
        self.present.insert(value, present);
        value
    }

    /// `option.unwrap_or(other)` and `option.or_error(other)`, or `None` for another expression. A simple
    /// `other` is made only when the value is missing.
    pub(super) fn or_other(&mut self, expr: &'a hir::Expr) -> Option<Slot> {
        let context = self.shared.context;
        let mut is_error = false;
        let (optional, args) = method_call(expr, |callee| {
            is_error = context.is_method(callee, "or_error");
            callee.item == context.option && (is_error || context.is_method(callee, "unwrap_or"))
        })?;
        let other = &args[0].value;
        let is_simple = self.is_simple(other);
        let source = self.source_of(optional, other);
        let early = (!is_simple).then(|| self.value(other));
        let result = self.slot();
        let (missing, end) = (self.label(), self.label());
        self.read_source(&source, result, missing);
        if let Some(other) = early {
            self.op(Op::Drop { slot: other });
        }
        self.op(Op::Jump(end));
        self.op(Op::Label(missing));
        let mut other = early.unwrap_or_else(|| self.value(other));
        if is_error {
            self.take(other);
            other = self.fill(|to| Op::Err { to, error: other });
        }
        self.move_to(result, other);
        self.op(Op::Label(end));
        self.drop_source(&source);
        self.live.push(result);
        Some(result)
    }

    /// The operands of an `Option`. A variable is not copied when `other` cannot change it.
    fn source_of(&mut self, optional: &'a hir::Expr, other: &'a hir::Expr) -> Source {
        let is_unchanged = self.changes_nothing(other);
        let Some(get) = self.get_of(optional) else {
            let kept = if is_unchanged { self.peek(optional) } else { None };
            return Source::Option(kept.map_or_else(|| self.value(optional).into(), Operand::kept));
        };
        let kept = if is_unchanged && self.changes_nothing(get.index) {
            self.peek(get.collection)
        } else {
            None
        };
        let collection = kept.map_or_else(|| self.value(get.collection).into(), Operand::kept);
        let index = self.value(get.index).into();
        Source::Item(Read { items: get.items, collection, index })
    }

    /// Fills `to` with the value, or continues at `missing`. It keeps the operands.
    fn read_source(&mut self, source: &Source, to: Slot, missing: Label) {
        match source {
            Source::Item(read) => self.read_item(read, to, missing),
            Source::Option(option) => {
                let record = option.slot;
                self.op(Op::IsVariant { value: record, variant: SOME, otherwise: missing });
                self.op(Op::Field { to, record, index: 0 });
            }
        }
    }

    fn drop_source(&mut self, source: &Source) {
        match source {
            Source::Item(read) => self.drop_operands(read),
            Source::Option(option) if !option.is_kept => self.drop(option.slot),
            Source::Option(_) => {}
        }
    }

    /// Whether nobody sees if this value is made or not: it cannot panic, wait or change a variable.
    fn is_simple(&self, expr: &hir::Expr) -> bool {
        match &expr.kind {
            ExprKind::Literal(_) | ExprKind::Local(_) => true,
            ExprKind::Convert { value, .. } => self.is_simple(value),
            ExprKind::Field { value, .. } => self.is_simple(value),
            ExprKind::Tuple(items) | ExprKind::List(items) => {
                items.iter().all(|item| self.is_simple(item))
            }
            ExprKind::Struct { spread: None, fields, .. } | ExprKind::Variant { fields, .. } => {
                fields.iter().all(|(_, value)| self.is_simple(value))
            }
            ExprKind::String(parts) => parts.iter().all(|part| match part {
                Part::Text(_) => true,
                Part::Value(value) => self.has_simple_text(&value.ty) && self.is_simple(value),
            }),
            _ => false,
        }
    }

    /// Whether the text of a value needs no function of the program.
    fn has_simple_text(&self, ty: &Type) -> bool {
        let context = self.shared.context;
        matches!(ty, Type::Named(named)
            if named.item == context.str || context.numbers.contains(&named.item))
    }

    /// Fills `to` with the item, or continues at `missing`. It keeps the operands, but not those of a
    /// map.
    fn read_item(&mut self, read: &Read, to: Slot, missing: Label) {
        if read.items == Items::Other {
            let args = [read.collection, read.index].map(|operand| self.owned(operand)).to_vec();
            let found = self.call(Callee::Helper(Helper::Find), args);
            self.op(Op::IsItem { value: found, otherwise: missing });
            return self.move_to(to, found);
        }
        let (items, collection, index) = (read.items, read.collection.slot, read.index.slot);
        self.op(Op::HasItem { items, collection, index, otherwise: missing });
        let (collection, index) = (Operand::kept(collection), Operand::kept(index));
        self.op(Op::Item { to, items, collection, index, is_peek: false });
    }

    fn owned(&mut self, operand: Operand) -> Slot {
        if operand.is_kept {
            self.fill(|to| Op::Copy { to, from: operand.slot })
        } else {
            operand.slot
        }
    }

    fn drop_operands(&mut self, read: &Read) {
        if read.items == Items::Other {
            return;
        }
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
