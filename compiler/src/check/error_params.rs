//! A generic body can use a parameter as an error without exposing it in its signature.

use super::{
    BodyId, Checker, Diagnostic, HashMap, HashSet, ItemId, ModuleId, Named, Program, Shared,
    Signatures, Span, Type, conflicting_pairs, union_error,
};
use crate::hir::Callee;
use crate::types::union_members;
use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

type Group = Arc<[Type]>;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Parameter {
    Error(u32),
    Argument(u32),
    Compared(u32, u32),
    AgainstClosed(u32),
    AgainstNested(u32, u32),
}

type Expansions<K> = BTreeSet<(K, Arc<[Parameter]>, u32)>;
type Requirement<K> = (K, Group, Expansions<K>);

#[derive(Default)]
pub(super) struct Fields(HashMap<ItemId, Vec<Group>>);

impl Fields {
    /// A field can pass a parameter to a field of another type, including a recursive one.
    pub fn collect(program: &Program, signatures: &Signatures) -> Self {
        let mut graph = FieldUses::default();
        for module in program.ids() {
            for index in 0..program.module(module).tree.items.len() as u32 {
                let item = ItemId { module, index };
                let Some(sig) = signatures.of_type(item) else { continue };
                if !sig.generics.is_empty() {
                    graph.pending.extend(
                        collapsed_groups(&sig.collapsed_errors)
                            .map(|group| (item, group, Expansions::new())),
                    );
                    graph.add(item, sig.body.types());
                }
            }
        }
        graph.requirements()
    }

    pub fn contains(&self, item: ItemId) -> bool {
        self.0.contains_key(&item)
    }

    fn groups<'a>(&'a self, named: &'a Named) -> impl Iterator<Item = Vec<Type>> + 'a {
        self.0.get(&named.item).into_iter().flatten().map(|group| substitute(group, &named.args))
    }

    pub fn check(
        &self,
        named: &Named,
        span: Span,
        show: impl Fn(&Type) -> String,
    ) -> Option<Diagnostic> {
        self.groups(named).find_map(|group| substituted_error(&group, span, &show))
    }
}

#[derive(Default)]
struct FieldUses {
    pending: VecDeque<Requirement<ItemId>>,
    parents: Parents<ItemId, Arc<[Type]>>,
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
            Type::Union(errors) | Type::Fallible { errors, .. } if has_parameter(errors) => {
                self.pending.push_back((item, errors.clone(), Expansions::new()));
            }
            Type::Named(named) if named.args.iter().any(is_open) => {
                self.parents.entry(named.item).or_default().push((item, named.args.clone()));
            }
            _ => {}
        }
    }

    fn requirements(mut self) -> Fields {
        let mut found = Fields::default();
        // Report the nearest conflict first, not the first one in type sort order.
        let mut seen = HashSet::default();
        while let Some((item, group, expanded)) = self.pending.pop_front() {
            if !seen.insert((item, group.clone(), expanded.clone())) {
                continue;
            }
            found.0.entry(item).or_default().push(group.clone());
            for (parent, args) in self.parents.get(&item).into_iter().flatten() {
                let (members, expanded) = forward(&group, args, item, &expanded, || {
                    recursive(&self.parents, *parent, item)
                });
                if needs_forwarding(&members) {
                    self.pending.push_back((*parent, members.into(), expanded));
                }
            }
        }
        found
    }
}

#[derive(Default)]
pub(super) struct Uses {
    groups: BTreeSet<Group>,
    calls: Vec<(BodyId, Vec<Type>, Span)>,
}

fn collapsed_groups(indices: &[u32]) -> impl Iterator<Item = Group> {
    indices.iter().map(|&index| Group::from([Type::Param(index)]))
}

impl Uses {
    pub fn collapsed(&mut self, indices: &[u32]) {
        self.groups.extend(collapsed_groups(indices));
    }

    pub fn require(&mut self, ty: &Type, fields: &Fields) {
        match ty {
            Type::Union(errors) | Type::Fallible { errors, .. } if has_parameter(errors) => {
                self.groups.insert(errors.clone());
            }
            Type::Named(named) => {
                for group in fields.groups(named).filter(|group| needs_forwarding(group)) {
                    self.groups.insert(group.into());
                }
            }
            _ => {}
        }
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty() && self.calls.is_empty()
    }

    pub fn call(&mut self, checker: &Checker, callee: &Callee, span: Span) {
        if callee.type_args.is_empty() {
            return;
        }
        // A declaration with no body or default expressions cannot add local requirements.
        let signature = checker.callee_signature(callee);
        if !signature.has_body && !signature.params.iter().any(|param| param.has_default) {
            return;
        }
        let id = BodyId { item: callee.item, method: callee.method };
        self.calls.push((id, callee.type_args.clone(), span));
    }
}

fn has_parameter(group: &[Type]) -> bool {
    group.iter().any(|ty| matches!(ty, Type::Param(_)))
}

fn is_open(ty: &Type) -> bool {
    ty.any(&|part| matches!(part, Type::Param(_)))
}

fn needs_forwarding(group: &[Type]) -> bool {
    has_parameter(group) || has_open_conflict(group)
}

fn has_open_conflict(group: &[Type]) -> bool {
    conflicting_pairs(group).next().is_some() && group.iter().any(is_open)
}

/// After an intermediate substitution E<A> and E<B> may still become identical.
/// Check closed conflicts now, and keep the full group for callers further up.
fn substituted_error(
    group: &[Type],
    span: Span,
    show: impl Fn(&Type) -> String,
) -> Option<Diagnostic> {
    if has_open_conflict(group) {
        let known = group.iter().filter(|ty| !matches!(ty, Type::Named(_)) || !is_open(ty));
        return union_error(&known.cloned().collect::<Vec<_>>(), span, show);
    }
    union_error(group, span, show)
}

type Parents<K, A> = HashMap<K, Vec<(K, A)>>;

/// An edge is recursive if its destination can reach its source.
fn recursive<K: Copy + Eq + std::hash::Hash, A>(
    callers: &Parents<K, A>,
    caller: K,
    callee: K,
) -> bool {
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
fn expanding_parameters(member: &Type, args: &[Type]) -> BTreeSet<u32> {
    let mut indices = BTreeSet::new();
    if !matches!(member, Type::Named(_)) {
        return indices;
    }
    member.visit_until(&mut |ty| {
        let Type::Param(i) = ty else { return false };
        let arg = &args[*i as usize];
        if !matches!(arg, Type::Param(_)) && is_open(arg) {
            indices.insert(*i);
        }
        false
    });
    indices
}

fn substitute(group: &[Type], args: &[Type]) -> Vec<Type> {
    union_members(group.iter().map(|ty| ty.substitute(args, None)).collect())
}

/// Record each parameter and report whether the type is open.
fn record_parameters(ty: &Type, mut record: impl FnMut(u32)) -> bool {
    let mut open = false;
    ty.visit_until(&mut |part| {
        if let Type::Param(i) = part {
            open = true;
            record(*i);
        }
        false
    });
    open
}

/// Substitution can reorder errors and traits. Match by declaration, not by index.
fn compare_declarations<'a>(
    left: impl Iterator<Item = &'a Named>,
    right: impl Iterator<Item = &'a Named> + Clone,
    found: &mut BTreeSet<Parameter>,
) {
    for a in left {
        for b in right.clone().filter(|b| a.item == b.item) {
            compare_parts(&a.args, &b.args, found);
        }
    }
}

fn compare_errors(left: &[Type], right: &[Type], found: &mut BTreeSet<Parameter>) {
    if let ([a], [b]) = (left, right) {
        return comparisons(a, b, found);
    }
    fn named(ty: &Type) -> Option<&Named> {
        if let Type::Named(name) = ty { Some(name) } else { None }
    }
    compare_declarations(left.iter().filter_map(named), right.iter().filter_map(named), found);
}

/// In E<(A, C)> | E<(B, C)>, C occurs but only A and B must agree.
fn comparisons(left: &Type, right: &Type, found: &mut BTreeSet<Parameter>) {
    let (left, right) = match (left, right) {
        (Type::Param(a), Type::Param(b)) => {
            if a != b {
                found.insert(Parameter::Compared(*a.min(b), *a.max(b)));
            }
            return;
        }
        (Type::Param(i), other) | (other, Type::Param(i)) => {
            // A can have to equal int, List<B>, then List<C> on successive edges.
            let open = record_parameters(other, |j| {
                found.insert(Parameter::AgainstNested(*i, j));
            });
            if !open {
                found.insert(Parameter::AgainstClosed(*i));
            }
            return;
        }
        (Type::Named(a), Type::Named(b)) if a.item == b.item => (&a.args, &b.args),
        (Type::Tuple(a), Type::Tuple(b)) if a.len() == b.len() => (a, b),
        (Type::Function { params: a, result: x }, Type::Function { params: b, result: y })
            if a.len() == b.len() =>
        {
            comparisons(x, y, found);
            (a, b)
        }
        (Type::Fallible { value: x, errors: a }, Type::Fallible { value: y, errors: b }) => {
            comparisons(x, y, found);
            return compare_errors(a, b, found);
        }
        (Type::Union(a), Type::Union(b)) => return compare_errors(a, b, found),
        (Type::Traits(a), Type::Traits(b)) => {
            return compare_declarations(a.iter(), b.iter(), found);
        }
        _ => return,
    };
    compare_parts(left, right, found);
}

fn compare_parts(left: &[Type], right: &[Type], found: &mut BTreeSet<Parameter>) {
    for (a, b) in left.iter().zip(right) {
        comparisons(a, b, found);
    }
}

/// X | E<A> can become E<List<B>> | E<List<A>>. Even if A keeps growing, a change
/// from B to C can still expose a conflict. Keep the set finite by ignoring nesting depth.
fn parameters(group: &[Type]) -> Arc<[Parameter]> {
    let mut found = BTreeSet::new();
    for member in group {
        if let Type::Param(i) = member {
            found.insert(Parameter::Error(*i));
            continue;
        }
        record_parameters(member, |i| {
            found.insert(Parameter::Argument(i));
        });
    }
    for [left, right] in conflicting_pairs(group) {
        comparisons(left, right, &mut found);
    }
    found.into_iter().collect()
}

/// Stop repeated growth only with the same parameters and comparisons.
fn forward<K: Copy + Ord>(
    group: &[Type],
    args: &[Type],
    owner: K,
    expanded: &Expansions<K>,
    recursive: impl FnOnce() -> bool,
) -> (Vec<Type>, Expansions<K>) {
    let mut next = expanded.clone();
    let mut members = Vec::new();
    let on_cycle = std::cell::LazyCell::new(recursive);
    let peers = std::cell::LazyCell::new(|| parameters(group));
    for member in group {
        let growth = expanding_parameters(member, args);
        if !growth.is_empty() && *on_cycle {
            let key = |i| (owner, Arc::clone(&peers), i);
            if growth.iter().any(|&i| expanded.contains(&key(i))) {
                continue;
            }
            next.extend(growth.into_iter().map(key));
        }
        members.push(member.substitute(args, None));
    }
    (union_members(members), next)
}

/// Keep parameters of one union together. Errors in separate results need not be distinguishable.
pub(super) fn check(shared: &Shared, uses: Vec<(BodyId, Uses)>) -> Vec<(ModuleId, Diagnostic)> {
    if uses.iter().all(|(_, uses)| uses.groups.is_empty()) {
        return Vec::new();
    }
    let mut pending = Vec::new();
    let mut callers = HashMap::default();
    for (caller, uses) in uses {
        pending.extend(uses.groups.into_iter().map(|group| (caller, group, Expansions::new())));
        for (callee, args, span) in uses.calls {
            callers.entry(callee).or_insert_with(Vec::new).push((caller, (args, span)));
        }
    }
    propagate(shared, pending, &callers)
}

fn propagate(
    shared: &Shared,
    mut pending: Vec<Requirement<BodyId>>,
    callers: &Parents<BodyId, (Vec<Type>, Span)>,
) -> Vec<(ModuleId, Diagnostic)> {
    let mut errors = Vec::new();
    let mut reported = HashSet::default();
    let mut seen = HashSet::default();
    while let Some((callee, group, expanded)) = pending.pop() {
        if !seen.insert((callee, group.clone(), expanded.clone())) {
            continue;
        }
        for (caller, (args, span)) in callers.get(&callee).into_iter().flatten() {
            let module = caller.item.module;
            if reported.contains(&(module, *span)) {
                continue;
            }
            let (members, expanded) =
                forward(&group, args, callee, &expanded, || recursive(callers, *caller, callee));
            let show = |ty: &Type| Checker::new(shared, module, &[], None).show(ty);
            if let Some(error) = substituted_error(&members, *span, show) {
                reported.insert((module, *span));
                errors.push((module, error));
            } else if needs_forwarding(&members) {
                pending.push((*caller, members.into(), expanded));
            }
        }
    }
    errors.sort_by_key(|(module, error)| (module.0, error.span.start));
    errors
}
