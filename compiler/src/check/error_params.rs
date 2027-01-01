//! A generic body can use a parameter as an error without exposing it in its signature.

use super::{
    BodyId, Checker, Diagnostic, HashMap, HashSet, ItemId, ModuleId, Named, Program, Shared,
    Signatures, Span, TraitQuery, Type, conflicting_pairs, union_error,
};
use crate::hir::{Arg, Callee, Expr, ExprKind};
use crate::signature::{FunctionSignature, Signature, invalid_error_type};
use crate::types::union_members;
use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

type Group = Arc<[Type]>;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Parameter {
    Error(u32),
    Supplied(Type),
    Argument(ItemId, u32),
    Compared(u32, u32),
    AgainstClosed(u32),
    AgainstNested(u32, Vec<(Vec<Position>, u32)>),
}

/// A position in the opposite type, never an entire path that could grow forever.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Position {
    Argument(ItemId, usize),
    Tuple(usize),
    Input(usize),
    Result,
    Success,
    Member,
}

#[derive(Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Parameters {
    members: BTreeSet<Parameter>,
    pairs: BTreeSet<(ItemId, PairComparisons)>,
}

type ComparisonSet = BTreeSet<(Vec<Position>, Parameter)>;

#[derive(Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct PairComparisons {
    direct: ComparisonSet,
    unions: Vec<ComparisonSet>,
}

#[derive(Default)]
struct Comparisons {
    path: Vec<Position>,
    pair: PairComparisons,
    argument_depths: HashMap<u32, usize>,
}

impl Comparisons {
    fn record(&mut self, parameter: Parameter) {
        self.pair.direct.insert((position_key(&self.path, 1), parameter));
    }
}

/// Preserve swaps and rotations without counting unbounded repetitions.
fn retain_first<T: Eq + std::hash::Hash + Clone>(entries: &mut Vec<T>) {
    let mut seen = HashSet::default();
    entries.retain(|entry| seen.insert(entry.clone()));
}

/// Keep one substitution intact. Only the earlier wrappers can grow without bound.
fn position_key(path: &[Position], depth: usize) -> Vec<Position> {
    let (outer, inner) = path.split_at(path.len().saturating_sub(depth));
    let mut key = outer.to_vec();
    retain_first(&mut key);
    key.extend_from_slice(inner);
    key
}

type Expansions<K> = BTreeSet<(K, Arc<Parameters>, u32)>;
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
                // The field that made an invalid error reports it. Further substitutions
                // cannot repair its outer type and may grow it without bound.
                if needs_forwarding(&members) && invalid_error_type(&members).is_none() {
                    self.pending.push_back((*parent, members.into(), expanded));
                }
            }
        }
        found
    }
}

/// A default is evaluated separately from its owner's body.
type Origin = (BodyId, Option<u32>);

#[derive(Default)]
pub(super) struct Uses {
    groups: BTreeSet<Group>,
    calls: Vec<(Origin, Vec<Type>, Span)>,
    ordered: BTreeSet<u32>,
    defaults: Vec<(Span, u32, Uses)>,
}

fn collapsed_groups(indices: &[u32]) -> impl Iterator<Item = Group> {
    indices.iter().map(|&index| Group::from([Type::Param(index)]))
}

impl Uses {
    pub fn default_expression(&mut self, index: u32, span: Span) {
        self.defaults.push((span, index, Self::default()));
    }

    /// Defaults have disjoint source ranges in declaration order. Local types and calls
    /// are resolved later, after checking all expressions in the same inference scope.
    pub fn at(&mut self, span: Span) -> &mut Self {
        let i = self.defaults.partition_point(|(range, _, _)| range.end <= span.start);
        if self
            .defaults
            .get(i)
            .is_some_and(|(range, _, _)| range.start <= span.start && span.end <= range.end)
        {
            &mut self.defaults[i].2
        } else {
            self
        }
    }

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
        self.groups.is_empty()
            && self.calls.is_empty()
            && self.ordered.is_empty()
            && self.defaults.iter().all(|(_, _, uses)| uses.is_empty())
    }

    pub fn expression(&mut self, checker: &Checker, expr: &Expr) {
        match &expr.kind {
            ExprKind::Function(callee) => self.call(checker, callee, None, expr.span),
            ExprKind::Call { callee, args, .. } => {
                self.call(checker, callee, Some(args), expr.span)
            }
            ExprKind::Struct { fields, .. } | ExprKind::Variant { fields, .. } => {
                self.field_defaults(expr, fields);
            }
            ExprKind::Binary { left, .. } => self.order(checker.shared, &left.ty, expr.span),
            ExprKind::For { values, iterate: Some(trait_), .. } => {
                self.iterate(checker, &values.ty, trait_, values.span);
            }
            _ => unreachable!("not a use site"),
        }
    }

    fn order(&mut self, shared: &Shared, ty: &Type, span: Span) {
        match ty {
            Type::Param(index) => {
                self.ordered.insert(*index);
            }
            Type::Tuple(parts) => {
                for part in parts.iter() {
                    self.order(shared, part, span);
                }
            }
            Type::Named(owner) if !owner.args.is_empty() => {
                // A user type declares `Ord` and its method on the type itself.
                if let Some(&index) = shared.methods.get(&(owner.item, "compare")) {
                    let id = BodyId { item: owner.item, method: Some(index as u32) };
                    self.calls.push(((id, None), owner.args.to_vec(), span));
                }
            }
            _ => {}
        }
    }

    fn iterate(&mut self, checker: &Checker, receiver: &Type, trait_: &Named, span: Span) {
        let Type::Named(owner) = receiver else { return };
        if owner.args.is_empty() {
            return;
        }
        let callee = Callee {
            item: trait_.item,
            method: Some(0),
            type_args: trait_.args.to_vec(),
            implementer: Some(receiver.clone()),
        };
        self.call(checker, &callee, None, span);
    }

    fn field_defaults(&mut self, expr: &Expr, fields: &[(u32, Expr)]) {
        let Type::Named(record) = &expr.ty else { return };
        if record.args.is_empty() {
            return;
        }
        for (_, field) in fields {
            if let ExprKind::Default { item, index } = field.kind {
                let id = BodyId { item, method: None };
                self.calls.push(((id, Some(index)), record.args.to_vec(), expr.span));
            }
        }
    }

    /// The prelude's native sort and extrema operations order their `Ord` argument.
    fn native_orders(
        &mut self,
        shared: &Shared,
        signature: &FunctionSignature,
        args: &[Type],
        span: Span,
    ) {
        let args = args.iter().skip(signature.outer_generics);
        for (generic, arg) in signature.generics.iter().zip(args) {
            if generic.bounds.iter().any(|bound| bound.item == shared.builtin.ord) {
                self.order(shared, arg, span);
            }
        }
    }

    fn call(&mut self, checker: &Checker, callee: &Callee, supplied: Option<&[Arg]>, span: Span) {
        let signature = checker.callee_signature(callee);
        let ord = checker.builtin().ord;
        if callee.item == ord
            && let Some(receiver) = &callee.implementer
        {
            self.order(checker.shared, receiver, span);
            return;
        }
        if !signature.has_body && callee.item.module == ord.module {
            self.native_orders(checker.shared, signature, &callee.type_args, span);
        }
        let id = BodyId { item: callee.item, method: callee.method };
        // A trait supplies the defaults even when an implementation supplies the body.
        if let Some(args) = supplied
            && !callee.type_args.is_empty()
            && args.len() < signature.params.len()
        {
            let mut supplied = vec![false; signature.params.len()];
            for arg in args {
                supplied[arg.param as usize] = true;
            }
            for (i, param) in signature.params.iter().enumerate() {
                if param.has_default && !supplied[i] {
                    self.calls.push(((id, Some(i as u32)), callee.type_args.clone(), span));
                }
            }
        }
        if let Some((body, args)) = implementation(checker.shared, callee, signature) {
            if !args.is_empty() {
                self.calls.push(((body, None), args, span));
            }
        } else if signature.has_body && !callee.type_args.is_empty() {
            self.calls.push(((id, None), callee.type_args.clone(), span));
        }
    }
}

/// The selected body uses the receiver's implementation parameters, not the trait's.
fn implementation(
    shared: &Shared,
    callee: &Callee,
    signature: &FunctionSignature,
) -> Option<(BodyId, Vec<Type>)> {
    let Type::Named(receiver) = callee.implementer.as_ref()? else { return None };
    let candidates = shared.candidates(receiver, TraitQuery::Trait(callee.item));
    // The candidate list includes child traits. Each parent has its own implementation.
    let direct = candidates.iter().find_map(|&item| {
        let Signature::Impl { generics, implemented, target: Type::Named(target), methods } =
            shared.signatures.get(item)
        else {
            return None;
        };
        (implemented.item == callee.item).then_some((item, methods, target, generics.len()))
    });
    let (item, methods, mut args) = if let Some((item, methods, target, count)) = direct {
        (item, methods, target.arguments_for(receiver, count)?)
    } else {
        let owner = shared.signatures.of_type(receiver.item)?;
        (receiver.item, &owner.methods, receiver.args.to_vec())
    };
    let index = methods.iter().position(|method| method.name == signature.name)?;
    args.extend_from_slice(&callee.type_args[signature.outer_generics..]);
    Some((BodyId { item, method: Some(index as u32) }, args))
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

/// A bare parameter can become any error. Named errors must share a declaration.
fn compare_errors(left: &[Type], right: &[Type], found: &mut Comparisons) {
    // Two nested unions can have the same compressed path. Keep each set of
    // comparisons separate so a larger, stable set cannot hide a changing one.
    let outer = std::mem::take(&mut found.pair.direct);
    for a in left {
        for b in right {
            comparisons(a, b, Position::Member, found);
        }
    }
    let group = std::mem::replace(&mut found.pair.direct, outer);
    if !group.is_empty() {
        found.pair.unions.push(group);
    }
}

fn compare_named(a: &Named, b: &Named, found: &mut Comparisons) {
    compare_parts(&a.args, &b.args, |n| Position::Argument(a.item, n), found);
}

fn compare_traits(left: &[Named], right: &[Named], found: &mut Comparisons) {
    for a in left {
        for b in right.iter().filter(|b| a.item == b.item) {
            compare_named(a, b, found);
        }
    }
}

/// A step can move `B` from one position to another even under a common wrapper.
fn compare_parameter(i: u32, other: &Type, found: &mut Comparisons) {
    let mut path = Vec::new();
    // A swap can leave the same set of compressed paths. Keep the first
    // occurrence of each (path, parameter) in traversal order.
    let mut nested = Vec::new();
    nested_positions(other, &mut path, &mut |positions, j| {
        let depth = found.argument_depths.get(&j).copied().unwrap_or(1);
        nested.push((position_key(positions, depth), j));
    });
    retain_first(&mut nested);
    found.record(if nested.is_empty() {
        Parameter::AgainstClosed(i)
    } else {
        Parameter::AgainstNested(i, nested)
    });
}

fn named_positions(named: &Named, mut record: impl FnMut(Position, &Type)) {
    for (n, arg) in named.args.iter().enumerate() {
        record(Position::Argument(named.item, n), arg);
    }
}

fn nested_positions(ty: &Type, path: &mut Vec<Position>, visit: &mut impl FnMut(&[Position], u32)) {
    let mut record = |position, child: &Type| {
        path.push(position);
        nested_positions(child, path, visit);
        path.pop();
    };
    match ty {
        Type::Named(named) => named_positions(named, record),
        Type::Tuple(items) => {
            for (n, item) in items.iter().enumerate() {
                record(Position::Tuple(n), item);
            }
        }
        Type::Function { params, result } => {
            for (n, param) in params.iter().enumerate() {
                record(Position::Input(n), param);
            }
            record(Position::Result, result);
        }
        Type::Param(j) => visit(path, *j),
        Type::Fallible { value, errors } => {
            record(Position::Success, value);
            for error in errors.iter() {
                record(Position::Member, error);
            }
        }
        Type::Union(items) => {
            for item in items.iter() {
                record(Position::Member, item);
            }
        }
        Type::Traits(traits) => {
            for named in traits.iter() {
                named_positions(named, &mut record);
            }
        }
        Type::SelfType | Type::Variable(_) | Type::Unknown => {}
    }
}

/// In E<(A, C)> | E<(B, C)>, C occurs but only A and B must agree.
fn comparisons(left: &Type, right: &Type, at: Position, found: &mut Comparisons) {
    found.path.push(at);
    match (left, right) {
        (Type::Param(a), Type::Param(b)) => {
            // A | B vs A | B | C and C | A vs A | B | C have the same distinct
            // pairs. Self-pairs identify which members occur on both sides.
            if a != b || at == Position::Member {
                found.record(Parameter::Compared(*a.min(b), *a.max(b)));
            }
        }
        (Type::Param(i), other) | (other, Type::Param(i)) => {
            compare_parameter(*i, other, found);
        }
        (Type::Named(a), Type::Named(b)) if a.item == b.item => compare_named(a, b, found),
        (Type::Tuple(a), Type::Tuple(b)) if a.len() == b.len() => {
            compare_parts(a, b, Position::Tuple, found)
        }
        (Type::Function { params: a, result: x }, Type::Function { params: b, result: y })
            if a.len() == b.len() =>
        {
            comparisons(x, y, Position::Result, found);
            compare_parts(a, b, Position::Input, found);
        }
        (Type::Fallible { value: x, errors: a }, Type::Fallible { value: y, errors: b }) => {
            comparisons(x, y, Position::Success, found);
            compare_errors(a, b, found);
        }
        (Type::Union(a), Type::Union(b)) => compare_errors(a, b, found),
        // Substitution can collapse a union to a single member.
        (Type::Union(members), single) | (single, Type::Union(members)) => {
            compare_errors(members, std::slice::from_ref(single), found);
        }
        (Type::Traits(a), Type::Traits(b)) => compare_traits(a, b, found),
        _ => {}
    }
    found.path.pop();
}

fn compare_parts(
    left: &[Type],
    right: &[Type],
    position: impl Fn(usize) -> Position,
    found: &mut Comparisons,
) {
    for (n, (a, b)) in left.iter().zip(right).enumerate() {
        comparisons(a, b, position(n), found);
    }
}

/// The declared edge is finite even when repeatedly applying it grows the type.
fn argument_depths(args: &[Type]) -> HashMap<u32, usize> {
    let mut depths = HashMap::default();
    for arg in args {
        nested_positions(arg, &mut Vec::new(), &mut |path, i| {
            let depth = depths.entry(i).or_insert(1);
            *depth = path.len().max(*depth);
        });
    }
    depths
}

/// X | E<A> can become E<List<B>> | E<List<A>>. Even if A keeps growing, a change
/// from B to C can still expose a conflict.
fn parameters(group: &[Type], args: &[Type]) -> Arc<Parameters> {
    let mut found = Parameters::default();
    for member in group {
        if let Type::Param(i) = member {
            // Permuting the arguments of bare members leaves their union unchanged.
            found.members.insert(Parameter::Error(*i));
            found.members.insert(Parameter::Supplied(args[*i as usize].clone()));
            continue;
        }
        if let Type::Named(error) = member {
            member.visit_until(&mut |part| {
                if let Type::Param(i) = part {
                    found.members.insert(Parameter::Argument(error.item, *i));
                }
                false
            });
        }
    }
    // An unchanged pair can contain every comparison of a second pair that is still changing.
    let mut current = Comparisons { argument_depths: argument_depths(args), ..Default::default() };
    for (item, [left, right]) in conflicting_pairs(group) {
        comparisons(left, right, Position::Member, &mut current);
        retain_first(&mut current.pair.unions);
        found.pairs.insert((item, std::mem::take(&mut current.pair)));
    }
    Arc::new(found)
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
    let peers = std::cell::LazyCell::new(|| parameters(group, args));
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
    if uses.iter().all(|(_, uses)| {
        uses.groups.is_empty()
            && uses.defaults.iter().all(|(_, _, default)| default.groups.is_empty())
    }) {
        return Vec::new();
    }
    let origins = uses.into_iter().flat_map(|(body, mut uses)| {
        let defaults = std::mem::take(&mut uses.defaults);
        std::iter::once(((body, None), uses))
            .chain(defaults.into_iter().map(move |(_, i, uses)| ((body, Some(i)), uses)))
    });
    let mut pending = Vec::new();
    let mut graph = Calls::default();
    for (caller, uses) in origins {
        pending.extend(uses.groups.into_iter().map(|group| (caller, group, Expansions::new())));
        graph.add(caller, uses.ordered, uses.calls);
    }
    graph.resolve_orders(shared);
    propagate(shared, pending, &graph.callers)
}

/// A comparison through `T: Ord` selects a method only after a caller supplies `T`.
/// Each new edge must see earlier demands, and each new demand must see earlier edges.
#[derive(Default)]
struct Calls {
    callers: Parents<Origin, (Vec<Type>, Span)>,
    ordered: Vec<(Origin, u32)>,
    resolved: HashMap<Origin, BTreeSet<u32>>,
    comparisons: Vec<(Origin, Type, Span)>,
}

impl Calls {
    fn add(
        &mut self,
        caller: Origin,
        ordered: BTreeSet<u32>,
        calls: Vec<(Origin, Vec<Type>, Span)>,
    ) {
        self.ordered.extend(ordered.into_iter().map(|index| (caller, index)));
        for (callee, args, span) in calls {
            for &index in self.resolved.get(&callee).into_iter().flatten() {
                self.comparisons.push((caller, args[index as usize].clone(), span));
            }
            self.callers.entry(callee).or_default().push((caller, (args, span)));
        }
    }

    fn resolve_orders(&mut self, shared: &Shared) {
        let mut seen = HashSet::default();
        while let Some((callee, index)) = self.ordered.pop() {
            if !self.resolved.entry(callee).or_default().insert(index) {
                continue;
            }
            for (caller, (args, span)) in self.callers.get(&callee).into_iter().flatten() {
                self.comparisons.push((*caller, args[index as usize].clone(), *span));
            }
            while let Some((caller, ty, span)) = self.comparisons.pop() {
                let mut uses = Uses::default();
                uses.order(shared, &ty, span);
                if seen.insert((caller, ty, span)) {
                    self.add(caller, uses.ordered, uses.calls);
                }
            }
        }
    }
}

/// Substitution leaves parameter indices in the caller's scope, owner first.
fn show_in_caller(shared: &Shared, caller: BodyId, ty: &Type) -> String {
    let mut checker = Checker::new(shared, caller.item.module, None);
    let (outer, methods) = match shared.signatures.get(caller.item) {
        Signature::Function(function) => (&function.generics[..], &[][..]),
        Signature::Type(owner) => (&owner.generics[..], &owner.methods[..]),
        Signature::Impl { generics, methods, .. } => (&generics[..], &methods[..]),
        _ => return checker.show(ty),
    };
    let inner = caller.method.map_or(&[][..], |i| &methods[i as usize].generics[..]);
    checker.generics.to_mut().names.extend(outer.iter().chain(inner).map(|g| g.name.as_ref()));
    checker.show(ty)
}

fn propagate(
    shared: &Shared,
    mut pending: Vec<Requirement<Origin>>,
    callers: &Parents<Origin, (Vec<Type>, Span)>,
) -> Vec<(ModuleId, Diagnostic)> {
    let mut errors = Vec::new();
    let mut reported = HashSet::default();
    let mut seen = HashSet::default();
    while let Some((callee, group, expanded)) = pending.pop() {
        if !seen.insert((callee, group.clone(), expanded.clone())) {
            continue;
        }
        for (caller, (args, span)) in callers.get(&callee).into_iter().flatten() {
            let module = caller.0.item.module;
            if reported.contains(&(module, *span)) {
                continue;
            }
            let (members, expanded) =
                forward(&group, args, callee, &expanded, || recursive(callers, *caller, callee));
            let show = |ty: &Type| show_in_caller(shared, caller.0, ty);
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
