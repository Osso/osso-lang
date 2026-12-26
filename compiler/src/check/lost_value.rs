//! Statements and ends of blocks that calculate a value and lose it, such as `items.sorted_by(key);`.

use super::Checker;
use crate::ast::BinaryOp;
use crate::diagnostic::Diagnostic;
use crate::hir::{Arg, Callee, Expr, ExprKind, Part};
use crate::signature::{FunctionSignature, Signature};
use crate::types::Type;

struct Failure {
    module: &'static str,
    functions: &'static [&'static str],
    value: &'static str,
    check: &'static str,
}

const FAILURES: [Failure; 2] = [
    Failure {
        module: "std::process",
        functions: &["status", "output"],
        value: "exit code of the program",
        check: "check it with `status()? == 0`, or with `output()?.is_success()`",
    },
    Failure {
        module: "std::http",
        functions: &["send", "get"],
        value: "status of the response",
        check: "check it with `is_success()`, because 404 and 500 are responses too",
    },
];

impl Checker<'_> {
    /// Reports a statement that certainly changes nothing. The value of one with an effect, such as
    /// `items.pop();`, can be lost. A literal is good too: in `_ => 0` it says "nothing".
    pub(super) fn reject_lost_value(&mut self, statement: &Expr) {
        let ty = self.inference.resolve(&statement.ty);
        let has_value = ty != Type::unit()
            && !matches!(ty, Type::Unknown | Type::Fallible { .. })
            && !self.is_never(&ty);
        if let Some(failure) = self.failure_in_value(statement) {
            let message = format!("the {} is lost, so nobody sees a failure", failure.value);
            let help =
                format!("{}; if a failure does not matter, write `let _ = ...;`", failure.check);
            self.report(Diagnostic::new("E0457", statement.span, message).help(help));
            return;
        }
        let is_literal = matches!(statement.kind, ExprKind::Literal(_));
        if has_value && !is_literal && self.has_no_effect(statement) {
            let message = "this value is lost, and the statement changes nothing";
            let help = self.help_for_lost_value(statement, &ty);
            self.report(Diagnostic::new("E0455", statement.span, message).help(help));
        }
    }

    /// For a program or a server that answers, a failure is a part of the value and not an error.
    fn failure_in_value(&self, statement: &Expr) -> Option<&'static Failure> {
        let call = match &statement.kind {
            ExprKind::Try(call) => call,
            _ => statement,
        };
        let ExprKind::Call { callee, .. } = &call.kind else { return None };
        let module = &*self.shared.program.module(callee.item.module).source.name;
        let function = &*self.callee_signature(callee).name;
        FAILURES
            .iter()
            .find(|failure| failure.module == module && failure.functions.contains(&function))
    }

    fn help_for_lost_value(&self, statement: &Expr, ty: &Type) -> String {
        match &statement.kind {
            ExprKind::Binary { operator: BinaryOp::Eq, left, .. } if is_place(left) => {
                "to assign, write `=` in place of `==`".into()
            }
            ExprKind::Call { callee, receiver: Some(receiver), .. } => {
                let name = &self.callee_signature(callee).name;
                let place = self.text(receiver.span);
                if is_place(receiver) && self.inference.resolve(&receiver.ty) == *ty {
                    format!(
                        "`{name}` does not change `{place}`, it gives a new value: write `{place} = {};`, or `let` with a new name",
                        self.text(statement.span)
                    )
                } else {
                    format!("`{name}` only gives a value: use it, or remove the call")
                }
            }
            ExprKind::Function(callee) => {
                format!("to call the function, write `{}(...)`", self.callee_signature(callee).name)
            }
            _ => "use the value, or remove it".into(),
        }
    }

    fn has_no_effect(&self, expr: &Expr) -> bool {
        let all = |items: &[Expr]| items.iter().all(|item| self.has_no_effect(item));
        match &expr.kind {
            ExprKind::Literal(_)
            | ExprKind::Local(_)
            | ExprKind::Const(_)
            | ExprKind::Function(_)
            | ExprKind::Closure { .. } => true,
            ExprKind::Struct { spread, fields, .. } => {
                spread.as_ref().is_none_or(|spread| self.has_no_effect(spread))
                    && fields.iter().all(|(_, value)| self.has_no_effect(value))
            }
            ExprKind::Variant { fields, .. } => {
                fields.iter().all(|(_, value)| self.has_no_effect(value))
            }
            ExprKind::String(parts) => parts.iter().all(|part| match part {
                Part::Text(_) => true,
                Part::Value(value) => self.has_no_effect(value),
            }),
            ExprKind::Tuple(items) | ExprKind::List(items) => all(items),
            ExprKind::Not(value)
            | ExprKind::Negate(value)
            | ExprKind::Field { value, .. }
            | ExprKind::Convert { value, .. } => self.has_no_effect(value),
            ExprKind::Binary { left, right, .. } => {
                self.has_no_effect(left) && self.has_no_effect(right)
            }
            ExprKind::Index { value, index } => {
                self.has_no_effect(value) && self.has_no_effect(index)
            }
            ExprKind::Call { callee, receiver, args } => {
                let signature = self.callee_signature(callee);
                signature.pure
                    && signature.receiver != Some(true)
                    && receiver.as_ref().is_none_or(|receiver| self.has_no_effect(receiver))
                    && args.iter().all(|arg| self.argument_has_no_effect(arg))
            }
            _ => false,
        }
    }

    /// The function can call a closure that it gets.
    fn argument_has_no_effect(&self, arg: &Arg) -> bool {
        let is_function = matches!(self.inference.resolve(&arg.value.ty), Type::Function { .. });
        match &arg.value.kind {
            _ if arg.mutable => false,
            ExprKind::Closure { body, .. } => self.has_no_effect(body),
            ExprKind::Function(callee) => self.callee_signature(callee).pure,
            _ => !is_function && self.has_no_effect(&arg.value),
        }
    }

    fn callee_signature(&self, callee: &Callee) -> &FunctionSignature {
        let method = callee.method.unwrap_or(0) as usize;
        match self.shared.signatures.get(callee.item) {
            Signature::Function(signature) => signature,
            Signature::Type(signature) => &signature.methods[method],
            Signature::Impl { methods, .. } => &methods[method],
            _ => unreachable!("a callee is a function or a method"),
        }
    }
}

fn is_place(expr: &Expr) -> bool {
    matches!(expr.root().kind, ExprKind::Local(_))
}
