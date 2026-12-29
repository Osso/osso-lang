//! A generic body can use a parameter as an error without exposing it in its signature.

use super::{BodyId, Diagnostic, HashMap, HashSet, ModuleId, Span, Type, invalid_error_type};
use crate::hir::Callee;

#[derive(Default)]
pub(super) struct Uses {
    params: Vec<u32>,
    arguments: Vec<(BodyId, u32, Type, Span)>,
}

impl Uses {
    pub fn require(&mut self, ty: &Type) {
        let (Type::Union(errors) | Type::Fallible { errors, .. }) = ty else { return };
        for error in errors.iter() {
            if let Type::Param(index) = error
                && !self.params.contains(index)
            {
                self.params.push(*index);
            }
        }
    }

    pub fn call(&mut self, callee: &Callee, span: Span) {
        let id = BodyId { item: callee.item, method: callee.method };
        for (index, arg) in callee.type_args.iter().enumerate() {
            let args = match arg {
                Type::Union(members) => members.as_ref(),
                _ => std::slice::from_ref(arg),
            };
            for ty in args {
                if !matches!(ty, Type::Named(_)) {
                    self.arguments.push((id, index as u32, ty.clone(), span));
                }
            }
        }
    }
}

/// Walk from each error parameter to the arguments supplied for it. Following parameter
/// positions instead of expanding whole bodies terminates even for recursive generic calls.
pub(super) fn check(uses: Vec<(BodyId, Uses)>) -> Vec<(ModuleId, Diagnostic)> {
    let mut pending = Vec::new();
    let mut callers = HashMap::default();
    for (caller, uses) in uses {
        pending.extend(uses.params.into_iter().map(|index| (caller, index)));
        for (callee, index, ty, span) in uses.arguments {
            callers.entry((callee, index)).or_insert_with(Vec::new).push((caller, ty, span));
        }
    }
    let mut errors = Vec::new();
    let mut reported = HashSet::default();
    while let Some(param) = pending.pop() {
        for (caller, arg, span) in callers.remove(&param).unwrap_or_default() {
            if let Type::Param(index) = arg {
                pending.push((caller, index));
            } else if let Some(error) = invalid_error_type(&[arg], span)
                && reported.insert((caller.item.module, span))
            {
                errors.push((caller.item.module, error));
            }
        }
    }
    errors.sort_by_key(|(module, error)| (module.0, error.span.start));
    errors
}
