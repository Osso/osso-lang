//! A generic body can use a parameter as an error without exposing it in its signature.

use super::{
    BodyId, Checker, Diagnostic, HashMap, HashSet, ItemId, ModuleId, Named, Program, Shared,
    Signatures, Span, Type, invalid_error_type, union_error,
};
use crate::hir::Callee;
use crate::types::union_members;
use std::collections::BTreeSet;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Fields(HashMap<ItemId, BTreeSet<usize>>);

impl Fields {
    /// A field can pass a parameter to a field of another type, including a recursive one.
    /// Follow parameter positions without expanding recursive types.
    pub fn collect(program: &Program, signatures: &Signatures) -> Self {
        let mut graph = FieldUses::default();
        for module in program.ids() {
            for index in 0..program.module(module).tree.items.len() as u32 {
                let item = ItemId { module, index };
                let Some(sig) = signatures.of_type(item) else { continue };
                if !sig.generics.is_empty() {
                    graph.add(item, sig.body.types());
                }
            }
        }
        graph.requirements()
    }

    pub fn arguments<'a>(&'a self, named: &'a Named) -> impl Iterator<Item = &'a Type> {
        self.0.get(&named.item).into_iter().flatten().filter_map(|&i| named.args.get(i))
    }

    pub fn check(&self, named: &Named, span: Span) -> Option<Diagnostic> {
        self.arguments(named).find_map(|arg| invalid_error_type(std::slice::from_ref(arg), span))
    }
}

type FieldParam = (ItemId, usize);

#[derive(Default)]
struct FieldUses {
    pending: Vec<FieldParam>,
    parents: HashMap<FieldParam, Vec<FieldParam>>,
}

impl FieldUses {
    fn add(&mut self, item: ItemId, fields: Vec<&Type>) {
        for field in fields {
            field.visit_until(&mut |ty| {
                self.record(item, ty);
                false
            });
        }
    }

    fn record(&mut self, item: ItemId, ty: &Type) {
        match ty {
            Type::Union(errors) | Type::Fallible { errors, .. } => {
                self.pending.extend(params(errors).map(|(_, param)| (item, param)));
            }
            Type::Named(named) => {
                for (index, param) in params(&named.args) {
                    let parents = self.parents.entry((named.item, index)).or_default();
                    parents.push((item, param));
                }
            }
            _ => {}
        }
    }

    fn requirements(mut self) -> Fields {
        let mut found = Fields::default();
        while let Some((item, index)) = self.pending.pop() {
            if found.0.entry(item).or_default().insert(index) {
                self.pending.extend(self.parents.remove(&(item, index)).unwrap_or_default());
            }
        }
        found
    }
}

fn params(args: &[Type]) -> impl Iterator<Item = (usize, usize)> {
    args.iter().enumerate().filter_map(|(index, ty)| match ty {
        Type::Param(param) => Some((index, *param as usize)),
        _ => None,
    })
}

#[derive(Default)]
pub(super) struct Uses {
    groups: BTreeSet<Arc<[Type]>>,
    calls: Vec<(BodyId, Vec<Type>, Span)>,
}

impl Uses {
    pub fn require(&mut self, ty: &Type, fields: &Fields) {
        match ty {
            Type::Union(errors) | Type::Fallible { errors, .. } if has_parameter(errors) => {
                self.groups.insert(errors.clone());
            }
            Type::Named(named) => {
                for arg in fields.arguments(named) {
                    if let Type::Param(_) = arg {
                        self.groups.insert([arg.clone()].into());
                    }
                }
            }
            _ => {}
        }
    }

    pub fn call(&mut self, callee: &Callee, span: Span) {
        if !callee.type_args.is_empty() {
            let id = BodyId { item: callee.item, method: callee.method };
            self.calls.push((id, callee.type_args.clone(), span));
        }
    }
}

fn has_parameter(group: &[Type]) -> bool {
    group.iter().any(|ty| matches!(ty, Type::Param(_)))
}

type Callers = HashMap<BodyId, Vec<(BodyId, Vec<Type>, Span)>>;

/// An edge is recursive if its callee can call its caller in turn.
fn recursive(callers: &Callers, caller: BodyId, callee: BodyId) -> bool {
    let mut pending = vec![caller];
    let mut seen = HashSet::default();
    while let Some(body) = pending.pop() {
        if body == callee {
            return true;
        }
        if seen.insert(body)
            && let Some(edges) = callers.get(&body)
        {
            pending.extend(edges.iter().map(|edge| edge.0));
        }
    }
    false
}

/// A recursive call can grow E<T> into E<List<T>>, E<List<List<T>>> and so on.
fn expands_open_type(member: &Type, args: &[Type]) -> bool {
    matches!(member, Type::Named(_))
        && member.any(&|ty| {
            let Type::Param(i) = ty else { return false };
            let arg = &args[*i as usize];
            !matches!(arg, Type::Param(_)) && arg.any(&|part| matches!(part, Type::Param(_)))
        })
}

fn forward(group: &[Type], args: &[Type], recursive: impl Fn() -> bool) -> Vec<Type> {
    let members = group.iter().filter(|ty| !expands_open_type(ty, args) || !recursive());
    union_members(members.map(|ty| ty.substitute(args, None)).collect())
}

/// Keep parameters of one union together. Errors in separate results need not be distinguishable.
pub(super) fn check(shared: &Shared, uses: Vec<(BodyId, Uses)>) -> Vec<(ModuleId, Diagnostic)> {
    let mut pending = Vec::new();
    let mut callers = HashMap::default();
    for (caller, uses) in uses {
        pending.extend(uses.groups.into_iter().map(|group| (caller, group)));
        for (callee, args, span) in uses.calls {
            callers.entry(callee).or_insert_with(Vec::new).push((caller, args, span));
        }
    }
    let mut errors = Vec::new();
    let mut reported = HashSet::default();
    let mut seen = HashSet::default();
    while let Some((callee, group)) = pending.pop() {
        if !seen.insert((callee, group.clone())) {
            continue;
        }
        for (caller, args, span) in callers.get(&callee).into_iter().flatten() {
            let members = forward(&group, args, || recursive(&callers, *caller, callee));
            let module = caller.item.module;
            let show = |ty: &Type| Checker::new(shared, module, &[], None).show(ty);
            if reported.contains(&(module, *span)) {
                continue;
            }
            if let Some(error) = union_error(&members, *span, show) {
                reported.insert((module, *span));
                errors.push((module, error));
            } else if has_parameter(&members) {
                pending.push((*caller, members.into()));
            }
        }
    }
    errors.sort_by_key(|(module, error)| (module.0, error.span.start));
    errors
}
