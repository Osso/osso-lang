//! A generic body can use a parameter as an error without exposing it in its signature.

use super::{
    BodyId, Diagnostic, HashMap, HashSet, ItemId, ModuleId, Named, Program, Signatures, Span, Type,
    invalid_error_type,
};
use crate::hir::Callee;

#[derive(Default)]
pub(super) struct Fields(HashMap<ItemId, Vec<usize>>);

impl Fields {
    /// A field can pass a parameter to a field of another type, including a recursive one.
    /// Follow parameter positions without expanding recursive types.
    pub fn collect(program: &Program, signatures: &Signatures) -> Self {
        let mut open = Vec::new();
        for module in program.ids() {
            for index in 0..program.module(module).tree.items.len() as u32 {
                let item = ItemId { module, index };
                let Some(sig) = signatures.of_type(item) else { continue };
                if !sig.generics.is_empty() {
                    let fields = sig.body.types();
                    for param in 0..sig.generics.len() {
                        open.push((item, param, fields.clone()));
                    }
                }
            }
        }
        let mut found = Self::default();
        loop {
            let before = open.len();
            open.retain(|(item, param, fields)| {
                let parameter = Type::Param(*param as u32);
                let required = |ty: &Type| match ty {
                    Type::Union(errors) | Type::Fallible { errors, .. } => {
                        errors.contains(&parameter)
                    }
                    Type::Named(named) => found.arguments(named).any(|arg| *arg == parameter),
                    _ => false,
                };
                let needs_error = fields.iter().any(|field| field.any(&required));
                if needs_error {
                    found.0.entry(*item).or_default().push(*param);
                }
                !needs_error
            });
            if before == open.len() {
                return found;
            }
        }
    }

    pub fn arguments<'a>(&'a self, named: &'a Named) -> impl Iterator<Item = &'a Type> {
        self.0.get(&named.item).into_iter().flatten().filter_map(|&i| named.args.get(i))
    }

    pub fn check(&self, named: &Named, span: Span) -> Option<Diagnostic> {
        self.arguments(named).find_map(|arg| invalid_error_type(std::slice::from_ref(arg), span))
    }
}

#[derive(Default)]
pub(super) struct Uses {
    params: Vec<u32>,
    arguments: Vec<(BodyId, u32, Type, Span)>,
}

impl Uses {
    pub fn require(&mut self, ty: &Type, fields: &Fields) {
        let mut add = |error: &Type| {
            if let Type::Param(index) = error
                && !self.params.contains(index)
            {
                self.params.push(*index);
            }
        };
        match ty {
            Type::Union(errors) | Type::Fallible { errors, .. } => errors.iter().for_each(add),
            Type::Named(named) => fields.arguments(named).for_each(&mut add),
            _ => {}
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
