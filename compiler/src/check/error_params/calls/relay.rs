//! Select generic methods by receiver declaration, not by full instantiation. Recursive
//! `relay(u, (x, 2))` keeps the same receiver even though the type of `x` keeps growing.

use super::{
    BodyId, Callee, Callers, Calls, HashMap, Named, Origin, Part, Shared, Span, Type,
    implementation,
};
use std::collections::BTreeMap;

type Receivers = BTreeMap<u32, Named>;
type Edge = (Origin, Vec<Type>, Span);

#[derive(Default)]
struct Relay {
    methods: HashMap<Origin, Vec<(u32, Callee)>>,
    forwards: HashMap<Origin, Vec<Edge>>,
    nodes: HashMap<(Origin, Receivers), Origin>,
    pending: Vec<(Origin, Origin, Receivers, Span)>,
}

fn collect(callers: &Callers, generic: Vec<(Origin, u32, Callee)>) -> (Relay, Vec<(Origin, Edge)>) {
    let mut relay = Relay::default();
    let mut pending = Vec::new();
    for (origin, slot, method) in generic {
        relay.methods.entry(origin).or_default().push((slot, method));
        pending.push(origin);
    }
    // Only functions on a path to a generic method need receiver contexts.
    while let Some(callee) = pending.pop() {
        if relay.forwards.contains_key(&callee) {
            continue;
        }
        relay.forwards.insert(callee, Vec::new());
        for (source, _) in callers.get(&callee).into_iter().flatten() {
            pending.push(*source);
        }
    }
    let mut starts = Vec::new();
    for (&callee, edges) in callers.iter() {
        if !relay.forwards.contains_key(&callee) {
            continue;
        }
        for (source, (args, span)) in edges {
            let edge = (callee, args.clone(), *span);
            if args.iter().any(|arg| matches!(arg, Type::Named(_))) {
                starts.push((*source, edge.clone()));
            }
            if let Some(out) = relay.forwards.get_mut(source) {
                out.push(edge);
            }
        }
    }
    (relay, starts)
}

pub(super) fn connect(shared: &Shared, graph: &mut Calls, generic: Vec<(Origin, u32, Callee)>) {
    if generic.is_empty() {
        return;
    }
    let (mut relay, starts) = collect(&graph.callers, generic);
    for (caller, edge) in starts {
        relay.bind(graph, caller, &Receivers::new(), edge);
    }
    while let Some((origin, node, receivers, span)) = relay.pending.pop() {
        for edge in relay.forwards[&origin].clone() {
            relay.bind(graph, node, &receivers, edge);
        }
        for (slot, method) in relay.methods.get(&origin).cloned().unwrap_or_default() {
            let Some(receiver) = receivers.get(&slot) else { continue };
            let Some((target, args)) = select(shared, receiver, &method) else { continue };
            let body = (target, None);
            if relay.forwards.contains_key(&body) {
                relay.bind(graph, node, &receivers, (body, args.clone(), span));
            }
            graph.edge(node, (body, args, span));
        }
    }
}

impl Relay {
    fn bind(&mut self, graph: &mut Calls, caller: Origin, known: &Receivers, edge: Edge) {
        let (callee, mut args, span) = edge;
        let mut receivers = Receivers::new();
        for i in 0..args.len() {
            let receiver = match &args[i] {
                Type::Named(named) => named.clone(),
                Type::Param(index) if known.contains_key(index) => known[index].clone(),
                _ => continue,
            };
            receivers.insert(i as u32, project(&receiver, &mut args));
        }
        if receivers.is_empty() {
            return;
        }
        let index = self.nodes.len();
        let node = *self.nodes.entry((callee, receivers.clone())).or_insert_with(|| {
            let node = (callee.0, Some(Part::Relay(index)));
            self.pending.push((callee, node, receivers, span));
            node
        });
        graph.edge(caller, (node, args, span));
    }
}

/// Preserve the declared receiver shape for exact impl targets and nested receivers.
/// Only open parts get slots. Do not expand parameters inside a constructed receiver:
/// a recursive wrapper could otherwise build an unlimited chain of nested types.
fn project(receiver: &Named, args: &mut Vec<Type>) -> Named {
    let parts = receiver.args.iter().map(|part| {
        if !super::super::is_open(part) {
            return part.clone();
        }
        if let Type::Named(named) = part {
            return Type::Named(project(named, args));
        }
        let index = args.len() as u32;
        args.push(part.clone());
        Type::Param(index)
    });
    Named { item: receiver.item, args: parts.collect() }
}

fn select(shared: &Shared, receiver: &Named, method: &Callee) -> Option<(BodyId, Vec<Type>)> {
    if receiver.item == shared.builtin.never {
        return None;
    }
    let trait_ = shared.signatures.of_type(method.item)?;
    let signature = &trait_.methods[method.method.unwrap() as usize];
    let (owner, mut args) = implementation(shared, method.item, receiver, signature)?;
    if owner.method.is_some() {
        args.extend_from_slice(&method.type_args[signature.outer_generics..]);
        Some((owner, args))
    } else if signature.has_body {
        Some((BodyId { item: method.item, method: method.method }, method.type_args.clone()))
    } else {
        None
    }
}
