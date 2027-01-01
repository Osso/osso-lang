//! A call from A to B with W(u) puts W on the outside. A method on B's receiver
//! therefore calls through W *back* to A's receiver. Follow the method arguments
//! over those reverse edges instead of constructing every possible wrapper stack.

use super::{Callee, Calls, Edge, Origin, Part, Relay, Shared, Span, Type, select};
use crate::check::error_params::is_open;
use std::collections::BTreeSet;

struct Chain {
    calls: MethodCalls,
    steps: Vec<(Origin, Edge)>,
    entries: Vec<(Origin, Origin, Edge)>,
}

pub(super) fn connect(
    relay: &mut Relay,
    shared: &Shared,
    graph: &mut Calls,
    sites: &[(Origin, usize)],
) {
    let members: BTreeSet<_> = sites.iter().map(|&(source, _)| source).collect();
    let Some(chain) = trace(relay, shared, graph, &members) else { return };
    for member in members {
        relay.slots.remove(&member);
    }
    // Do not let an implementation reached from one entry impose its error on another.
    for (index, (caller, root, edge)) in chain.entries.into_iter().enumerate() {
        let node = |origin: Origin| (origin.0, Some(Part::Forward(index)));
        for (source, args) in &chain.calls {
            graph.edge(caller, (node(*source), args.clone(), edge.2));
        }
        for (target, (source, args, span)) in &chain.steps {
            graph.edge(node(*target), (node(*source), args.clone(), *span));
        }
        graph.edge(node(root), edge);
    }
}

fn trace(
    relay: &Relay,
    shared: &Shared,
    graph: &Calls,
    members: &BTreeSet<Origin>,
) -> Option<Chain> {
    let (method, calls) = method_calls(relay, shared, members)?;
    let mut chain = Chain { calls, steps: Vec::new(), entries: Vec::new() };
    for &root in members {
        for (source, receiver, span) in inputs(graph, root, members)? {
            if is_open(receiver) {
                let args = transfer(relay, shared, graph, receiver, method)?;
                chain.steps.push((root, (source, args, span)));
            } else {
                let edge = terminal(relay, shared, receiver, method, span)?;
                chain.entries.push((source, root, edge));
            }
        }
    }
    Some(chain)
}

/// A bare parameter outside the cycle contributes no wrapper. Follow its slot
/// back to concrete calls, keeping the span where the receiver was supplied.
fn inputs<'a>(
    graph: &'a Calls,
    root: Origin,
    members: &BTreeSet<Origin>,
) -> Option<Vec<(Origin, &'a Type, Span)>> {
    let mut inputs = Vec::new();
    let mut pending = vec![(root, 0)];
    let mut seen = BTreeSet::new();
    while let Some((target, slot)) = pending.pop() {
        if !seen.insert((target, slot)) {
            continue;
        }
        for &(source, (ref args, span)) in graph.callers.get(&target).into_iter().flatten() {
            if target == root && args.len() != 1 {
                return None;
            }
            let receiver = &args[slot];
            if members.contains(&source) || !is_open(receiver) {
                inputs.push((source, receiver, span));
                continue;
            }
            let Type::Param(index) = receiver else { return None };
            if source.0.method.is_some() || source.1.is_some() {
                return None;
            }
            pending.push((source, *index as usize));
        }
    }
    Some(inputs)
}

type MethodCalls = Vec<(Origin, Vec<Type>)>;

fn method_calls<'a>(
    relay: &'a Relay,
    shared: &Shared,
    members: &BTreeSet<Origin>,
) -> Option<(&'a Callee, MethodCalls)> {
    let methods = |origin: &Origin| relay.methods.get(origin).into_iter().flatten();
    let (_, method) = members.iter().flat_map(methods).next()?;
    let signature = shared.signatures.of_type(method.item)?;
    if signature.methods[method.method? as usize].outer_generics != 0 {
        return None;
    }
    let mut calls = Vec::new();
    for &target in members {
        if target.0.method.is_some() || target.1.is_some() || relay.slots[&target].len() != 1 {
            return None;
        }
        if relay.forwards[&target].iter().any(|(next, _)| !members.contains(next)) {
            return None;
        }
        for (slot, call) in methods(&target) {
            if *slot != 0 || !same_method(call, method) || call.type_args.iter().any(is_open) {
                return None;
            }
            calls.push((target, call.type_args.clone()));
        }
    }
    Some((method, calls))
}

fn same_method(left: &Callee, right: &Callee) -> bool {
    left.item == right.item && left.method == right.method
}

fn identity(method: &Callee) -> Vec<Type> {
    (0..method.type_args.len() as u32).map(Type::Param).collect()
}

fn terminal(
    relay: &Relay,
    shared: &Shared,
    receiver: &Type,
    method: &Callee,
    span: Span,
) -> Option<Edge> {
    let Type::Named(named) = receiver else { return None };
    let (target, mut args) = select(shared, named, method)?;
    let body = (target, None);
    if relay.slots.contains_key(&body) {
        return None;
    }
    args.truncate(args.len().checked_sub(method.type_args.len())?);
    args.extend(identity(method));
    Some((body, args, span))
}

/// A transparent wrapper's only obligation is its call on the inner receiver.
fn transfer(
    relay: &Relay,
    shared: &Shared,
    graph: &Calls,
    receiver: &Type,
    method: &Callee,
) -> Option<Vec<Type>> {
    if *receiver == Type::Param(0) {
        return Some(identity(method));
    }
    let Type::Named(named) = receiver else { return None };
    let (target, _) = select(shared, named, method)?;
    let body = (target, None);
    if target.item != named.item
        || named.args.as_ref() != [Type::Param(0)]
        || !graph.direct.contains(&body)
    {
        return None;
    }
    let [(0, call)] = relay.methods.get(&body)?.as_slice() else { return None };
    if !same_method(call, method)
        || call.type_args.iter().any(|ty| ty.any(&|t| *t == Type::Param(0)))
    {
        return None;
    }
    // The wrapper owns parameter zero. The method arguments start at one.
    let mut args = vec![receiver.clone()];
    args.extend(identity(method));
    Some(call.type_args.iter().map(|ty| ty.substitute(&args, None)).collect())
}
