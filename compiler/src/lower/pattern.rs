//! Patterns in two passes: `test` finds out whether the value matches and leaves no new values, and
//! `bind` then declares the variables.

use super::{Builder, FALSE, SOME, TRUE};
use crate::ast::BinaryOp;
use crate::hir::{Pattern, PatternKind};
use crate::ir::{Constant, Label, Op, Operand, Operands, Slot};
use crate::types::Type;

impl<'a> Builder<'_, 'a> {
    /// Continues when `value` matches, otherwise jumps to `failed`. Both keep `value`.
    pub(super) fn test(&mut self, pattern: &'a Pattern, value: Slot, failed: Label) {
        match &pattern.kind {
            PatternKind::Wildcard | PatternKind::Binding(_) => {}
            PatternKind::Literal(Constant::Bool(wanted)) => {
                let variant = u32::from(*wanted);
                self.op(Op::IsVariant { value, variant, otherwise: failed });
            }
            PatternKind::Literal(wanted) => {
                self.compare(value, BinaryOp::Eq, wanted.clone(), failed);
            }
            PatternKind::Range { start, end } => {
                for (operator, limit) in [(BinaryOp::GreaterEq, start), (BinaryOp::LessEq, end)] {
                    self.compare(value, operator, limit.clone(), failed);
                }
            }
            PatternKind::Variant { variant, fields } => {
                self.test_variant(value, *variant, failed);
                self.test_fields(fields, value, failed);
            }
            PatternKind::Product(fields) => self.test_fields(fields, value, failed),
            PatternKind::Ok(inner) => {
                self.op(Op::IsOk { value, otherwise: failed });
                self.test(inner, value, failed);
            }
            PatternKind::Err(inner) => {
                let is_error = self.label();
                self.op(Op::IsOk { value, otherwise: is_error });
                self.op(Op::Jump(failed));
                self.op(Op::Label(is_error));
                self.test_fields(std::slice::from_ref(inner), value, failed);
            }
            PatternKind::Member { pattern: inner, .. } => {
                let Type::Named(named) = &inner.ty else {
                    unreachable!("the checker allows only declared types as errors")
                };
                self.op(Op::IsType { value, item: named.item, otherwise: failed });
                self.test(inner, value, failed);
            }
            PatternKind::Or(choices) => {
                let matches = self.label();
                for choice in choices {
                    let next = self.label();
                    self.test(choice, value, next);
                    self.op(Op::Jump(matches));
                    self.op(Op::Label(next));
                }
                self.op(Op::Jump(failed));
                self.op(Op::Label(matches));
            }
        }
    }

    pub(super) fn test_variant(&mut self, value: Slot, variant: u32, failed: Label) {
        let (value, variant) = match self.present.get(&value) {
            Some(present) => (*present, u32::from(variant == SOME)),
            None => (value, variant),
        };
        self.op(Op::IsVariant { value, variant, otherwise: failed });
    }

    fn compare(&mut self, value: Slot, operator: BinaryOp, constant: Constant, failed: Label) {
        let (operands, right) = match constant {
            Constant::Str(_) => (Operands::Texts, Operand::kept(self.peek_constant(constant))),
            _ => (Operands::Unknown, self.literal(constant).into()),
        };
        let equal = self.typed_operation(operator, operands, Operand::kept(value), right);
        self.take(equal);
        self.op(Op::Branch { condition: equal, otherwise: failed });
    }

    fn test_fields(&mut self, fields: &'a [Pattern], record: Slot, failed: Label) {
        for (index, field) in fields.iter().enumerate() {
            if always_matches(field) {
                continue;
            }
            if let Some(parts) = self.parts.get(&record) {
                self.test(field, parts[index], failed);
                continue;
            }
            let (no_match, end) = (self.label(), self.label());
            let part = self.fill(|to| Op::Field { to, record, index: index as u32 });
            self.test(field, part, no_match);
            self.op(Op::Drop { slot: part });
            self.op(Op::Jump(end));
            self.op(Op::Label(no_match));
            self.drop(part);
            self.op(Op::Jump(failed));
            self.op(Op::Label(end));
        }
    }

    /// Declares the variables of a pattern that matches. `value` stays in its slot.
    pub(super) fn bind(&mut self, pattern: &'a Pattern, value: Slot) {
        match &pattern.kind {
            PatternKind::Wildcard | PatternKind::Literal(_) | PatternKind::Range { .. } => {}
            PatternKind::Binding(local) => {
                let to = self.variable(*local);
                self.op(Op::Copy { to, from: value });
                self.live.push(to);
            }
            PatternKind::Variant { fields, .. } | PatternKind::Product(fields) => {
                self.bind_fields(fields, value);
            }
            PatternKind::Ok(inner) | PatternKind::Member { pattern: inner, .. } => {
                self.bind(inner, value);
            }
            PatternKind::Err(inner) => self.bind_fields(std::slice::from_ref(inner), value),
            PatternKind::Or(choices) => self.bind_choice(choices, value),
        }
    }

    fn bind_fields(&mut self, fields: &'a [Pattern], record: Slot) {
        if let Some(parts) = self.parts.get(&record).cloned() {
            fields.iter().zip(parts).for_each(|(field, part)| self.bind(field, part));
            return;
        }
        for (index, field) in fields.iter().enumerate() {
            let index = index as u32;
            if let PatternKind::Binding(local) = field.kind {
                let to = self.variable(local);
                self.can_take_field(&field.ty);
                self.op(Op::Field { to, record, index });
                self.live.push(to);
            } else if has_variables(field) {
                self.can_take_field(&field.ty);
                let part = self.fill(|to| Op::Field { to, record, index });
                self.bind(field, part);
                self.drop(part);
            }
        }
    }

    /// Declares the variables of a pattern that matches as the parts of the value at `address`.
    pub(super) fn bind_in_place(&mut self, pattern: &'a Pattern, address: Slot) {
        match &pattern.kind {
            PatternKind::Wildcard | PatternKind::Literal(_) | PatternKind::Range { .. } => {}
            PatternKind::Binding(local) => {
                self.variables.insert(*local, address);
                self.by_address.push(*local);
            }
            PatternKind::Variant { fields, .. } | PatternKind::Product(fields) => {
                self.bind_fields_in_place(fields, address);
            }
            PatternKind::Ok(inner) | PatternKind::Member { pattern: inner, .. } => {
                self.bind_in_place(inner, address);
            }
            PatternKind::Err(inner) => {
                self.bind_fields_in_place(std::slice::from_ref(inner), address);
            }
            PatternKind::Or(choices) => self.bind_choice_in_place(choices, address),
        }
    }

    fn bind_fields_in_place(&mut self, fields: &'a [Pattern], record: Slot) {
        for (index, field) in fields.iter().enumerate() {
            if has_variables(field) {
                let to = self.slot();
                self.op(Op::FieldAddress { to, record, index: index as u32 });
                self.bind_in_place(field, to);
            }
        }
    }

    /// As `bind_choice`, but the shared slots get addresses.
    fn bind_choice_in_place(&mut self, choices: &'a [Pattern], address: Slot) {
        let mut locals = Vec::new();
        variables(&choices[0], &mut locals);
        if locals.is_empty() {
            return;
        }
        let end = self.label();
        let shared: Vec<_> = locals.iter().map(|_| self.slot()).collect();
        for choice in choices {
            let next = self.label();
            let value = self.peek_at(address);
            self.test(choice, value, next);
            self.bind_in_place(choice, address);
            for (local, to) in locals.iter().zip(&shared) {
                self.op(Op::CopyAddress { to: *to, from: self.variables[local] });
            }
            self.op(Op::Jump(end));
            self.op(Op::Label(next));
        }
        // One of the choices matches, because `test` accepted the whole pattern.
        self.op(Op::Unreachable);
        self.op(Op::Label(end));
        self.variables.extend(locals.into_iter().zip(shared));
    }

    /// All choices fill the same variables, so each path moves its values to shared slots.
    fn bind_choice(&mut self, choices: &'a [Pattern], value: Slot) {
        if !choices.iter().any(has_variables) {
            return;
        }
        let end = self.label();
        let depth = self.live.len();
        let mut locals = Vec::new();
        variables(&choices[0], &mut locals);
        let shared: Vec<_> = locals.iter().map(|_| self.slot()).collect();
        for choice in choices {
            let next = self.label();
            self.test(choice, value, next);
            self.bind(choice, value);
            for (local, to) in locals.iter().zip(&shared) {
                let from = self.variables[local];
                self.move_to(*to, from);
            }
            debug_assert_eq!(self.live.len(), depth);
            self.op(Op::Jump(end));
            self.op(Op::Label(next));
        }
        // One of the choices matches, because `test` accepted the whole pattern.
        self.op(Op::Unreachable);
        self.op(Op::Label(end));
        for (local, slot) in locals.iter().zip(shared) {
            self.variables.insert(*local, slot);
            self.live.push(slot);
        }
    }
}

fn always_matches(pattern: &Pattern) -> bool {
    match &pattern.kind {
        PatternKind::Wildcard | PatternKind::Binding(_) => true,
        PatternKind::Product(fields) => fields.iter().all(always_matches),
        _ => false,
    }
}

/// Whether a variable of the pattern gets the whole value.
pub(super) fn binds_whole(pattern: &Pattern) -> bool {
    match &pattern.kind {
        PatternKind::Binding(_) => true,
        PatternKind::Or(choices) => choices.iter().any(binds_whole),
        _ => false,
    }
}

fn has_variables(pattern: &Pattern) -> bool {
    let mut found = Vec::new();
    variables(pattern, &mut found);
    !found.is_empty()
}

fn variables(pattern: &Pattern, found: &mut Vec<crate::hir::LocalId>) {
    match &pattern.kind {
        PatternKind::Wildcard | PatternKind::Literal(_) | PatternKind::Range { .. } => {}
        PatternKind::Binding(local) => found.push(*local),
        PatternKind::Variant { fields, .. } | PatternKind::Product(fields) => {
            fields.iter().for_each(|field| variables(field, found));
        }
        PatternKind::Ok(inner)
        | PatternKind::Err(inner)
        | PatternKind::Member { pattern: inner, .. } => variables(inner, found),
        // Every choice has the same variables.
        PatternKind::Or(choices) => variables(&choices[0], found),
    }
}

/// `true` and `false` have the variant that `Value::bool` gives them.
const _: () = assert!(TRUE >> 2 & 1 == 1 && FALSE >> 2 & 1 == 0);
