//! Expressions that only calculate a value: nobody sees whether they run, except by a panic or the time.

use crate::hir::{Arg, Callee, Expr, ExprKind, Part};
use crate::signature::FunctionSignature;
use crate::types::Type;

pub trait Facts {
    fn signature(&self, callee: &Callee) -> &FunctionSignature;
    /// Whether a value of this type is a function or can have one in it.
    fn can_hold_function(&self, ty: &Type) -> bool;
}

/// Whether the expression certainly changes nothing: all its calls are to `pure` functions without
/// `mut` parameters.
pub fn has_no_effect(facts: &impl Facts, expr: &Expr) -> bool {
    let one = |expr: &Expr| has_no_effect(facts, expr);
    let fields = |fields: &[(u32, Expr)]| fields.iter().all(|(_, value)| one(value));
    match &expr.kind {
        ExprKind::Literal(_)
        | ExprKind::Local(_)
        | ExprKind::Const(_)
        | ExprKind::Default { .. }
        | ExprKind::Length
        | ExprKind::Function(_)
        | ExprKind::Closure { .. } => true,
        ExprKind::Struct { spread, fields: own, .. } => {
            spread.as_deref().is_none_or(one) && fields(own)
        }
        ExprKind::Variant { fields: own, .. } => fields(own),
        ExprKind::String(parts) => parts.iter().all(|part| match part {
            Part::Text(_) => true,
            // `show` gets the value.
            Part::Value(value) => argument_has_no_effect(facts, value),
        }),
        ExprKind::Tuple(items) | ExprKind::List(items) => items.iter().all(one),
        ExprKind::Map(entries) => entries.iter().all(|(key, value)| one(key) && one(value)),
        ExprKind::Not(value)
        | ExprKind::Negate(value)
        | ExprKind::Ok(value)
        | ExprKind::Err(value)
        | ExprKind::Field { value, .. }
        | ExprKind::Convert { value, .. } => one(value),
        // `compare` gets both values.
        ExprKind::Binary { left, right, .. } => {
            argument_has_no_effect(facts, left) && argument_has_no_effect(facts, right)
        }
        ExprKind::Index { value: left, index: right }
        | ExprKind::Range { start: left, end: right, .. } => one(left) && one(right),
        ExprKind::Call { callee, receiver, args } => {
            let signature = facts.signature(callee);
            signature.pure
                && signature.receiver != Some(true)
                && receiver
                    .as_deref()
                    .is_none_or(|receiver| argument_has_no_effect(facts, receiver))
                && args.iter().all(|Arg { mutable, value, .. }| {
                    !mutable && argument_has_no_effect(facts, value)
                })
        }
        _ => false,
    }
}

/// The function can call a closure that it gets.
fn argument_has_no_effect(facts: &impl Facts, value: &Expr) -> bool {
    match &value.kind {
        ExprKind::Closure { body, .. } => has_no_effect(facts, body),
        ExprKind::Function(callee) => facts.signature(callee).pure,
        _ => !facts.can_hold_function(&value.ty) && has_no_effect(facts, value),
    }
}
