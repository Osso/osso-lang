//! Select generic methods by receiver declaration, not by full instantiation. Recursive
//! `relay(u, (x, 2))` keeps the same receiver even though the type of `x` keeps growing.

use super::{
    BodyId, Callee, Callers, Calls, HashMap, Named, Origin, Part, Shared, Span, Type,
    implementation,
};
use std::collections::{BTreeMap, BTreeSet};

type Receivers = BTreeMap<u32, Named>;
type Edge = (Origin, Vec<Type>, Span);

#[derive(Default)]
struct Relay {
    methods: HashMap<Origin, Vec<(u32, Callee)>>,
    slots: BTreeMap<Origin, BTreeSet<u32>>,
    forwards: HashMap<Origin, Vec<Edge>>,
    nodes: HashMap<(Origin, Receivers), Origin>,
    pending: Vec<(Origin, Origin, Receivers, Span)>,
}

/// Track only arguments that can select a method. Permutations of unrelated
/// arguments change substitutions on edges but not the receiver context.
fn collect(shared: &Shared, callers: &Callers, generic: Vec<(Origin, u32, Callee)>) -> Relay {
    let mut relay = Relay::default();
    let mut pending = Vec::new();
    for (origin, slot, method) in generic {
        pending.push((origin, slot));
        let trait_ = shared.signatures.of_type(method.item).expect("a trait method");
        let signature = &trait_.methods[method.method.unwrap() as usize];
        let args = method.type_args.iter().skip(signature.outer_generics);
        for (param, arg) in signature.generics.iter().zip(args) {
            if let Type::Param(i) = arg
                && !param.bounds.is_empty()
            {
                pending.push((origin, *i));
            }
        }
        relay.methods.entry(origin).or_default().push((slot, method));
    }
    while let Some((callee, slot)) = pending.pop() {
        if !relay.slots.entry(callee).or_default().insert(slot) {
            continue;
        }
        for (source, (args, _)) in callers.get(&callee).into_iter().flatten() {
            if let Type::Param(i) = args[slot as usize] {
                pending.push((*source, i));
            }
        }
    }
    relay
}

fn routes(relay: &mut Relay, callers: &Callers) -> Vec<(Origin, Edge)> {
    let mut starts = Vec::new();
    for (&callee, slots) in &relay.slots {
        for (source, (args, span)) in callers.get(&callee).into_iter().flatten() {
            let edge = (callee, args.clone(), *span);
            if slots.iter().any(|&i| matches!(args[i as usize], Type::Named(_))) {
                starts.push((*source, edge.clone()));
            }
            if relay.slots.contains_key(source) {
                relay.forwards.entry(*source).or_default().push(edge);
            }
        }
    }
    starts
}

pub(super) fn connect(shared: &Shared, graph: &mut Calls, generic: Vec<(Origin, u32, Callee)>) {
    if generic.is_empty() {
        return;
    }
    let mut relay = collect(shared, &graph.callers, generic);
    for (caller, edge) in routes(&mut relay, &graph.callers) {
        relay.bind(graph, caller, &Receivers::new(), edge);
    }
    while let Some((origin, node, receivers, span)) = relay.pending.pop() {
        for edge in relay.forwards.get(&origin).cloned().unwrap_or_default() {
            relay.bind(graph, node, &receivers, edge);
        }
        for (slot, method) in relay.methods.get(&origin).cloned().unwrap_or_default() {
            let Some(receiver) = receivers.get(&slot) else { continue };
            let Some((target, args)) = select(shared, receiver, &method) else { continue };
            let body = (target, None);
            if relay.slots.contains_key(&body) {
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
        for &i in &self.slots[&callee] {
            let receiver = match &args[i as usize] {
                Type::Named(named) => named.clone(),
                Type::Param(index) if known.contains_key(index) => known[index].clone(),
                _ => continue,
            };
            receivers.insert(i, project(&receiver, &mut args));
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
