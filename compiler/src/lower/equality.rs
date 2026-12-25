//! `value == Some(x)` and `value == Point { x, y }` compare the variant and then each field, without a
//! new value for the right side.

use super::{Builder, FALSE, Operands, TRUE};
use crate::ast::BinaryOp;
use crate::hir::{self, ExprKind};
use crate::ir::{Label, Op, Operand, Slot};

/// The right side after all its parts are calculated.
enum Wanted {
    Value(Operand, Operands),
    /// A variant, or a struct or tuple, which has no variant to compare.
    Fields(Option<u32>, Vec<(u32, Wanted)>),
}

pub(super) fn has_written_fields(expr: &hir::Expr) -> bool {
    match &expr.kind {
        ExprKind::Variant { fields, .. } | ExprKind::Struct { spread: None, fields, .. } => {
            !fields.is_empty()
        }
        ExprKind::Tuple(items) => !items.is_empty(),
        _ => false,
    }
}

impl<'a> Builder<'_, 'a> {
    /// `left == right` or `left != right`, where `right` has its fields written.
    pub(super) fn equality_of_fields(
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
        let (variant, fields) = match &expr.kind {
            ExprKind::Variant { variant, fields, .. } => (Some(*variant), fields),
            ExprKind::Struct { spread: None, fields, .. } => (None, fields),
            ExprKind::Tuple(items) => {
                let items = (0..).zip(items).map(|(index, item)| (index, self.wanted(item, keeps)));
                return Wanted::Fields(None, items.collect());
            }
            _ => return Wanted::Value(self.part(expr, keeps), self.known_operands(&expr.ty)),
        };
        let fields = fields.iter().map(|(index, field)| (*index, self.wanted(field, keeps)));
        Wanted::Fields(variant, fields.collect())
    }

    fn test_wanted(&mut self, value: Slot, wanted: &Wanted, differs: Label) {
        match wanted {
            Wanted::Value(operand, operands) => {
                let value = Operand::kept(value);
                let equal = self.typed_operation(BinaryOp::Eq, *operands, value, *operand);
                self.take(equal);
                self.op(Op::Branch { condition: equal, otherwise: differs });
            }
            Wanted::Fields(variant, fields) => {
                if let Some(variant) = variant {
                    self.test_variant(value, *variant, differs);
                }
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
