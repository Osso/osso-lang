//! A call from A to B with W(u) puts W on the outside. A method on B's receiver
//! therefore calls through W *back* to A's receiver. Follow the method arguments
//! over those reverse edges instead of constructing every possible wrapper stack.

use super::{Callee, Calls, Origin, Part, Relay, Shared, Span, Type, select};
use crate::check::error_params::is_open;
use std::collections::{BTreeMap, BTreeSet};

type Slot = (Origin, u32);

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Entry {
    root: Slot,
    layers: Vec<Vec<Type>>,
    body: Origin,
    args: Vec<Type>,
}

enum Destination {
    Parameter(Slot),
    Body(Origin, Vec<Type>),
    Never,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Vertex {
    Parameter(Slot),
    Layer(usize),
    Concrete(usize),
}

struct Chain {
    calls: MethodCalls,
    steps: Vec<(Vertex, Vertex, Vec<Type>, Span)>,
    entries: BTreeMap<Entry, Vec<(Origin, Span)>>,
}

impl Chain {
    /// A concrete entry ends this path. A parameter points to the next caller slot.
    fn record(
        &mut self,
        root: Slot,
        caller: (Origin, Span),
        (layers, destination): (Vec<Vec<Type>>, Destination),
    ) -> Option<Slot> {
        match destination {
            Destination::Never => None,
            Destination::Parameter(next) => {
                self.add_layers(root, next, layers, caller.1);
                Some(next)
            }
            Destination::Body(body, args) => {
                let entry = Entry { root, layers, body, args };
                self.entries.entry(entry).or_default().push(caller);
                None
            }
        }
    }

    /// Each layer forwards independently. Composing substitutions here would
    /// double the type at each layer of a method that passes (x, x).
    fn add_layers(&mut self, outer: Slot, inner: Slot, mut layers: Vec<Vec<Type>>, span: Span) {
        let last = layers.pop().expect("at least the identity transfer");
        let mut from = Vertex::Parameter(outer);
        for args in layers {
            let to = Vertex::Layer(self.steps.len());
            self.steps.push((from, to, args, span));
            from = to;
        }
        self.steps.push((from, Vertex::Parameter(inner), last, span));
    }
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
    install(graph, chain, sites[0].0);
}

/// A helper can feed several cycles and several slots. Number the nodes within
/// one cycle, restarting the slot map for each concrete implementation.
fn install(graph: &mut Calls, chain: Chain, (owner, _): Origin) {
    let mut indices = 0..;
    for (entry, callers) in chain.entries {
        let mut nodes = BTreeMap::new();
        let mut node = |vertex| {
            *nodes
                .entry(vertex)
                .or_insert_with(|| (owner, Some(Part::Forward(indices.next().unwrap()))))
        };
        for (source, supplied) in &chain.calls {
            let call = node(Vertex::Parameter((*source, 0)));
            for &(caller, span) in &callers {
                graph.edge(caller, (call, supplied.clone(), span));
            }
        }
        for (target, source, args, span) in &chain.steps {
            graph.edge(node(*target), (node(*source), args.clone(), *span));
        }
        let mut from = node(Vertex::Parameter(entry.root));
        let span = callers[0].1;
        for (index, args) in entry.layers.into_iter().enumerate() {
            let to = node(Vertex::Concrete(index));
            graph.edge(from, (to, args, span));
            from = to;
        }
        graph.edge(from, (entry.body, entry.args, span));
    }
}

fn trace(
    relay: &Relay,
    shared: &Shared,
    graph: &Calls,
    members: &BTreeSet<Origin>,
) -> Option<Chain> {
    let (method, calls) = method_calls(relay, shared, graph, members)?;
    let mut chain = Chain { calls, steps: Vec::new(), entries: BTreeMap::new() };
    let mut pending: Vec<Slot> = members.iter().map(|&member| (member, 0)).collect();
    let mut seen = BTreeSet::new();
    while let Some(slot @ (target, index)) = pending.pop() {
        if !seen.insert(slot) {
            continue;
        }
        for &(source, (ref args, span)) in graph.callers.get(&target).into_iter().flatten() {
            let receiver = &args[index as usize];
            let route = transfer(relay, shared, graph, receiver, method, source)?;
            pending.extend(chain.record(slot, (source, span), route));
        }
    }
    Some(chain)
}

type MethodCalls = Vec<(Origin, Vec<Type>)>;

fn method_calls<'a>(
    relay: &'a Relay,
    shared: &Shared,
    graph: &Calls,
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
        if graph.callers.get(&target)?.iter().any(|(_, (args, _))| args.len() != 1) {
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

/// A transparent wrapper's only obligation is its call on the inner receiver.
fn transfer(
    relay: &Relay,
    shared: &Shared,
    graph: &Calls,
    mut receiver: &Type,
    method: &Callee,
    source: Origin,
) -> Option<(Vec<Vec<Type>>, Destination)> {
    let mut layers = Vec::new();
    while let Type::Named(named) = receiver {
        if named.item == shared.builtin.never {
            return Some((layers, Destination::Never));
        }
        let (target, mut args) = select(shared, named, method)?;
        let body = (target, None);
        if !relay.slots.contains_key(&body) && !is_open(receiver) {
            args.truncate(args.len().checked_sub(method.type_args.len())?);
            args.extend(identity(method));
            return Some((layers, Destination::Body(body, args)));
        }
        let [inner] = named.args.as_ref() else { return None };
        if target.item != named.item || !graph.direct.contains(&body) {
            return None;
        }
        layers.push(wrapper_arguments(relay, body, named, method)?);
        receiver = inner;
    }
    let (Type::Param(index), None, None) = (receiver, source.0.method, source.1) else {
        return None;
    };
    if layers.is_empty() {
        layers.push(identity(method));
    }
    Some((layers, Destination::Parameter((source, *index))))
}

fn wrapper_arguments(
    relay: &Relay,
    body: Origin,
    named: &super::Named,
    method: &Callee,
) -> Option<Vec<Type>> {
    let [(0, call)] = relay.methods.get(&body)?.as_slice() else { return None };
    if !same_method(call, method)
        || call.type_args.iter().any(|ty| ty.any(&|t| *t == Type::Param(0)))
    {
        return None;
    }
    // The wrapper owns parameter zero. The method arguments start at one.
    let mut args = vec![Type::Named(named.clone())];
    args.extend(identity(method));
    Some(call.type_args.iter().map(|ty| ty.substitute(&args, None)).collect())
}
