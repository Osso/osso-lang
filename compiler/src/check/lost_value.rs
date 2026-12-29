//! Statements and ends of blocks that calculate a value and lose it, such as `items.sorted_by(key);`.

use super::Checker;
use crate::ast::BinaryOp;
use crate::diagnostic::Diagnostic;
use crate::effect::{Facts, has_no_effect};
use crate::hir::{Callee, Expr, ExprKind};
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
        if has_value && !is_literal && has_no_effect(self, statement) {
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

    pub(super) fn callee_signature(&self, callee: &Callee) -> &FunctionSignature {
        let method = callee.method.unwrap_or(0) as usize;
        match self.shared.signatures.get(callee.item) {
            Signature::Function(signature) => signature,
            Signature::Type(signature) => &signature.methods[method],
            Signature::Impl { methods, .. } => &methods[method],
            _ => unreachable!("a callee is a function or a method"),
        }
    }
}

impl Facts for Checker<'_> {
    fn signature(&self, callee: &Callee) -> &FunctionSignature {
        self.callee_signature(callee)
    }

    /// It does not look into declared types.
    fn can_hold_function(&self, ty: &Type) -> bool {
        self.inference.resolve(ty).any(&|ty| matches!(ty, Type::Function { .. }))
    }
}

fn is_place(expr: &Expr) -> bool {
    matches!(expr.root().kind, ExprKind::Local(_))
}
