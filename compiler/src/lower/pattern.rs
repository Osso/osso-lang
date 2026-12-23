//! Patterns in two passes: `test` finds out whether the value matches and leaves no new values, and
//! `bind` then declares the variables.

use super::{Builder, FALSE, TRUE};
use crate::ast::{BinaryOp, Literal};
use crate::hir::{Pattern, PatternKind};
use crate::ir::{Constant, Label, Op, Slot};
use crate::literal;
use crate::types::Type;

impl<'a> Builder<'_, 'a> {
    /// Continues when `value` matches, otherwise jumps to `failed`. Both keep `value`.
    pub(super) fn test(&mut self, pattern: &'a Pattern, value: Slot, failed: Label) {
        match &pattern.kind {
            PatternKind::Wildcard | PatternKind::Binding(_) => {}
            PatternKind::Literal(Some(Literal::Bool(wanted))) => {
                let variant = u32::from(*wanted);
                self.op(Op::IsVariant { value, variant, otherwise: failed });
            }
            PatternKind::Literal(literal) => {
                let text = pattern.span.text(self.shared.source);
                let constant = match literal {
                    Some(literal) => literal::constant(*literal, &text.replace(' ', "")),
                    None => {
                        let text = &text[1..text.len() - 1];
                        let bytes = literal::decode(text, true).expect("the checker checked it");
                        let text = String::from_utf8(bytes).expect("the checker checked it");
                        Constant::Str(text.into())
                    }
                };
                self.compare(value, BinaryOp::Eq, constant, failed);
            }
            PatternKind::Range { start, end } => {
                for (operator, limit) in [(BinaryOp::GreaterEq, start), (BinaryOp::LessEq, end)] {
                    let text = limit.text(self.shared.source).replace(' ', "");
                    let constant = literal::constant(Literal::Int, &text);
                    self.compare(value, operator, constant, failed);
                }
            }
            PatternKind::Variant { variant, fields } => {
                self.op(Op::IsVariant { value, variant: *variant, otherwise: failed });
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

    fn compare(&mut self, value: Slot, operator: BinaryOp, constant: Constant, failed: Label) {
        let left = self.fill(|to| Op::Copy { to, from: value });
        let right = self.literal(constant);
        let equal = self.operation(operator, left, right);
        self.take(equal);
        self.op(Op::Branch { condition: equal, otherwise: failed });
    }

    fn test_fields(&mut self, fields: &'a [Pattern], record: Slot, failed: Label) {
        for (index, field) in fields.iter().enumerate() {
            if always_matches(field) {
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
        for (index, field) in fields.iter().enumerate() {
            let index = index as u32;
            if let PatternKind::Binding(local) = field.kind {
                let to = self.variable(local);
                self.op(Op::Field { to, record, index });
                self.live.push(to);
            } else if has_variables(field) {
                let part = self.fill(|to| Op::Field { to, record, index });
                self.bind(field, part);
                self.drop(part);
            }
        }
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
