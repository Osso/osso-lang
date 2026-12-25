//! `value == Some(x)` compares the variant and then its fields, without a new value for the right side.

use super::{Builder, FALSE, Numbers, TRUE};
use crate::ast::BinaryOp;
use crate::hir::{self, ExprKind};
use crate::ir::{Label, Op, Operand, Slot};

/// The right side after all its parts are calculated.
enum Wanted {
    Value(Operand, Numbers),
    Variant(u32, Vec<(u32, Wanted)>),
}

impl<'a> Builder<'_, 'a> {
    /// `left == right` or `left != right`, where `right` is a variant with fields.
    pub(super) fn variant_equality(
        &mut self,
        operator: BinaryOp,
        left: &'a hir::Expr,
        right: &'a hir::Expr,
    ) -> Slot {
        let depth = self.live.len();
        let keeps = self.changes_nothing(right);
        let value = match self.get_of(left) {
            Some(get) => self.matched_get(&get),
            None => self.part(left, keeps).slot,
        };
        // All parts come first: one of them can panic or change something, also when the variant differs.
        let wanted = self.wanted(right, keeps);
        let (differs, end) = (self.label(), self.label());
        self.test_wanted(value, &wanted, differs);
        let result = self.slot();
        let (same, other) = if operator == BinaryOp::Eq { (TRUE, FALSE) } else { (FALSE, TRUE) };
        self.op(Op::Word { to: result, word: same });
        self.op(Op::Jump(end));
        self.op(Op::Label(differs));
        self.op(Op::Word { to: result, word: other });
        self.op(Op::Label(end));
        self.drop_to(depth);
        self.live.push(result);
        result
    }

    /// The value of an expression. It can stay in its variable when nothing later changes it.
    fn part(&mut self, expr: &'a hir::Expr, keeps: bool) -> Operand {
        let kept = if keeps { self.peek(expr) } else { None };
        Operand::kept(kept.unwrap_or_else(|| self.value(expr)))
    }

    fn wanted(&mut self, expr: &'a hir::Expr, keeps: bool) -> Wanted {
        if let ExprKind::Variant { variant, fields, .. } = &expr.kind {
            let fields = fields.iter().map(|(index, field)| (*index, self.wanted(field, keeps)));
            return Wanted::Variant(*variant, fields.collect());
        }
        Wanted::Value(self.part(expr, keeps), self.numbers(&expr.ty))
    }

    fn test_wanted(&mut self, value: Slot, wanted: &Wanted, differs: Label) {
        match wanted {
            Wanted::Value(operand, numbers) => {
                let value = Operand::kept(value);
                let equal = self.typed_operation(BinaryOp::Eq, *numbers, value, *operand);
                self.take(equal);
                self.op(Op::Branch { condition: equal, otherwise: differs });
            }
            Wanted::Variant(variant, fields) => {
                self.test_variant(value, *variant, differs);
                for (index, field) in fields {
                    if let Some(parts) = self.parts.get(&value) {
                        self.test_wanted(parts[*index as usize], field, differs);
                        continue;
                    }
                    let part = self.slot();
                    self.op(Op::PeekField { to: part, record: value, index: *index });
                    self.test_wanted(part, field, differs);
                }
            }
        }
    }
}
