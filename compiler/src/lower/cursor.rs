//! `for` over the items of a `std` collection.

use super::{Builder, Loop, ONE, ZERO};
use crate::ast::BinaryOp;
use crate::hir;
use crate::ir::{Callee, Helper, Items, Label, Op, Operand, Slot};
use crate::types::Type;

/// The position of a loop in a collection.
pub(super) enum Cursor {
    /// Compiled code reads each item of a list, or each byte, at its index.
    Index { items: Items, collection: Slot, index: Slot, has_numbers: bool },
    /// The runtime gives each item of another collection.
    Iterator(Slot),
}

impl<'a> Builder<'_, 'a> {
    pub(super) fn for_items(
        &mut self,
        pattern: &'a hir::Pattern,
        values: &'a hir::Expr,
        body: &'a hir::Expr,
    ) -> Slot {
        let cursor = self.loop_cursor(values);
        let (next, end, finished) = (self.label(), self.label(), self.label());
        let depth = self.live.len();
        self.op(Op::Label(next));
        let item = self.next_item(&cursor, finished);
        self.bind_owned(pattern, item);
        self.for_body(body, Loop { next, end, result: None, depth });
        self.op(Op::Label(finished));
        self.op(Op::Label(end));
        self.drop_cursor(&cursor);
        self.unit()
    }

    /// A direct `chars()` loop can iterate the original text instead of making a list.
    pub(super) fn loop_cursor(&mut self, values: &'a hir::Expr) -> Cursor {
        let source = self.chars_source(values).unwrap_or(values);
        let collection = self.value(source);
        self.cursor(collection, &source.ty)
    }

    /// Takes the collection.
    pub(super) fn cursor(&mut self, collection: Slot, ty: &Type) -> Cursor {
        let context = self.shared.context;
        let items = context.items(ty);
        if items == Items::Other {
            return Cursor::Iterator(self.call(Callee::Helper(Helper::Iterate), vec![collection]));
        }
        let has_numbers = match ty {
            Type::Named(list) if items == Items::List => context.is_number(&list.args[0]),
            _ => true,
        };
        Cursor::Index { items, collection, index: self.word(ZERO), has_numbers }
    }

    /// The next item. At `finished`, its slot has no value.
    pub(super) fn next_item(&mut self, cursor: &Cursor, finished: Label) -> Slot {
        let item = self.read_cursor(cursor, finished);
        if let Cursor::Index { index, .. } = *cursor {
            let one = self.word(ONE);
            self.move_by(index, BinaryOp::Add, one);
        }
        item
    }

    /// An indexed cursor leaves the increment to the caller so `enumerate` can use its index.
    pub(super) fn read_cursor(&mut self, cursor: &Cursor, finished: Label) -> Slot {
        match *cursor {
            Cursor::Index { items, collection, index, has_numbers } => {
                self.op(Op::HasItem { items, collection, index, otherwise: finished });
                self.fill(|to| {
                    if !has_numbers {
                        return Op::TakeItem { to, list: collection, index };
                    }
                    let (collection, index) = (Operand::kept(collection), Operand::kept(index));
                    Op::Item { to, items, collection, index, is_peek: false }
                })
            }
            Cursor::Iterator(iterator) => {
                let address = self.address_of(iterator);
                let item = self.call(Callee::Helper(Helper::Next), vec![address]);
                self.op(Op::IsItem { value: item, otherwise: finished });
                item
            }
        }
    }

    pub(super) fn drop_cursor(&mut self, cursor: &Cursor) {
        match *cursor {
            Cursor::Index { collection, index, .. } => {
                self.drop(index);
                self.drop(collection);
            }
            Cursor::Iterator(iterator) => self.drop(iterator),
        }
    }
}
