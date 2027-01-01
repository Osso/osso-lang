//! Select generic methods by receiver declaration, not by full instantiation. Recursive
//! `relay(u, (x, 2))` keeps the same receiver even though the type of `x` keeps growing.

use super::{
    BodyId, Callee, Callers, Calls, HashMap, Named, Origin, Part, Shared, Span, Type,
    implementation,
};
use std::collections::BTreeMap;

mod branches;

type Receivers = BTreeMap<u32, Named>;
type Edge = (Origin, Vec<Type>, Span);

#[derive(Clone)]
struct Route {
    args: Vec<Type>,
    span: Span,
    cycle: Option<(Origin, usize)>,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Growth {
    Site(u32),
    Step(Origin),
}

#[derive(Default)]
pub(super) struct Relay {
    methods: HashMap<Origin, Vec<(u32, Callee)>>,
    /// The widest method argument list reached through each receiver slot.
    slots: BTreeMap<Origin, BTreeMap<u32, usize>>,
    forwards: HashMap<Origin, Vec<(Origin, Route)>>,
    nodes: HashMap<(Origin, Receivers), Origin>,
    pending: Vec<(Origin, Origin, Receivers, Span)>,
    composed: HashMap<Origin, BTreeMap<(Origin, Growth), usize>>,
}

/// Track only arguments that can select a method. Permutations of unrelated
/// arguments change substitutions on edges but not the receiver context.
fn collect(shared: &Shared, callers: &Callers, generic: Vec<(Origin, u32, Callee)>) -> Relay {
    let mut relay = Relay::default();
    let mut pending = Vec::new();
    for (origin, slot, method) in generic {
        pending.push((origin, slot, method.type_args.len()));
        let trait_ = shared.signatures.of_type(method.item).expect("a trait method");
        let signature = &trait_.methods[method.method.unwrap() as usize];
        let args = method.type_args.iter().skip(signature.outer_generics);
        for (param, arg) in signature.generics.iter().zip(args) {
            if let Type::Param(i) = arg
                && !param.bounds.is_empty()
            {
                pending.push((origin, *i, 1));
            }
        }
        relay.methods.entry(origin).or_default().push((slot, method));
    }
    // Each predecessor inherits the same width. Finish the widest routes first
    // so the first visit to a slot also gives its maximum.
    pending.sort_unstable_by_key(|&(_, _, width)| width);
    while let Some((callee, slot, width)) = pending.pop() {
        let slots = relay.slots.entry(callee).or_default();
        let std::collections::btree_map::Entry::Vacant(entry) = slots.entry(slot) else { continue };
        entry.insert(width);
        for (source, (args, _)) in callers.get(&callee).into_iter().flatten() {
            args[slot as usize].visit_until(&mut |ty| {
                if let Type::Param(i) = ty {
                    pending.push((*source, *i, width));
                }
                false
            });
        }
    }
    relay
}

fn routes(relay: &mut Relay, callers: &Callers) -> Vec<(Origin, Edge)> {
    let mut starts = Vec::new();
    for (&callee, slots) in &relay.slots {
        for (source, (args, span)) in callers.get(&callee).into_iter().flatten() {
            if slots.keys().any(|&i| matches!(args[i as usize], Type::Named(_))) {
                starts.push((*source, (callee, args.clone(), *span)));
            }
            // A fixed receiver starts its own route. Only a parameter can carry
            // a receiver from the caller around a recursive cycle.
            if slots.keys().any(|&i| super::super::is_open(&args[i as usize])) {
                let route = Route { args: args.clone(), span: *span, cycle: None };
                relay.forwards.entry(*source).or_default().push((callee, route));
            }
        }
    }
    starts
}

impl Relay {
    pub(super) fn start(
        shared: &Shared,
        graph: &mut Calls,
        generic: Vec<(Origin, u32, Callee)>,
    ) -> Self {
        let mut relay = collect(shared, &graph.callers, generic);
        let starts = routes(&mut relay, &graph.callers);
        relay.prepare_cycles(shared, graph);
        for (caller, edge) in starts {
            if relay.slots.contains_key(&edge.0) {
                relay.bind(graph, caller, &Receivers::new(), edge, None);
            }
        }
        relay
    }

    pub(super) fn enter(&mut self, graph: &mut Calls, caller: Origin, edge: &Edge) {
        if self.slots.contains_key(&edge.0) {
            self.bind(graph, caller, &Receivers::new(), edge.clone(), None);
        }
    }

    pub(super) fn advance(&mut self, shared: &Shared, graph: &mut Calls) -> bool {
        let Some((origin, node, receivers, span)) = self.pending.pop() else { return false };
        for (callee, route) in self.forwards.get(&origin).cloned().unwrap_or_default() {
            self.bind(graph, node, &receivers, (callee, route.args, route.span), route.cycle);
        }
        for (slot, method) in self.methods.get(&origin).cloned().unwrap_or_default() {
            let Some(receiver) = receivers.get(&slot) else { continue };
            let Some((target, args)) = select(shared, receiver, &method) else { continue };
            let body = (target, None);
            if self.slots.contains_key(&body) {
                self.bind(graph, node, &receivers, (body, args.clone(), span), None);
            }
            graph.edge(node, (body, args, span));
        }
        true
    }

    fn bind(
        &mut self,
        graph: &mut Calls,
        caller: Origin,
        known: &Receivers,
        edge: Edge,
        cycle: Option<(Origin, usize)>,
    ) {
        let (callee, mut args, span) = edge;
        let mut composed = self.composed.get(&caller).cloned().unwrap_or_default();
        // Equivalent calls keep their own spans and substitutions, not separate depth budgets.
        let (growth, limit) = match cycle {
            Some((source, width)) => (Growth::Step(source), width),
            None => (Growth::Site(span.start), 1),
        };
        let site = (callee, growth);
        let depth = composed.get(&site).copied().unwrap_or(0);
        let compose = !known.is_empty() && depth < limit;
        let (receivers, grew) = bind_receivers(&self.slots[&callee], &mut args, known, compose);
        if receivers.is_empty() {
            return;
        }
        let index = self.nodes.len();
        let node = *self.nodes.entry((callee, receivers.clone())).or_insert_with(|| {
            let node = (callee.0, Some(Part::Relay(index)));
            if grew {
                composed.insert(site, depth + 1);
            }
            if !composed.is_empty() {
                self.composed.insert(node, composed);
            }
            self.pending.push((callee, node, receivers, span));
            node
        });
        graph.edge(caller, (node, args, span));
    }

    /// One forwarding method can shift an error by one argument per layer.
    fn prepare_cycles(&mut self, shared: &Shared, graph: &mut Calls) {
        let groups = crate::check::components(&self.forwards);
        let mut cycles = HashMap::<_, Vec<_>>::default();
        for (&source, edges) in &self.forwards {
            for (index, (target, _)) in edges.iter().enumerate() {
                if groups[&source] == groups[target] {
                    cycles.entry(groups[&source]).or_default().push((source, index));
                }
            }
        }
        for sites in cycles.into_values() {
            if !self.linear_growth(&sites) {
                branches::connect(self, shared, graph, &sites);
                continue;
            }
            for (source, index) in sites {
                let width = *self.slots[&source].values().next().unwrap();
                self.forwards.get_mut(&source).unwrap()[index].1.cycle = Some((source, width));
            }
        }
    }

    /// A single receiver transition per source fixes the order of wrappers. With
    /// branches, one wrapper still gives only one receiver shape per depth.
    fn linear_growth(&self, sites: &[(Origin, usize)]) -> bool {
        let mut transitions = HashMap::default();
        let mut wrappers = super::HashSet::default();
        let mut branches = false;
        for &(source, index) in sites {
            let (target, route) = &self.forwards[&source][index];
            let (from, to) = (&self.slots[&source], &self.slots[target]);
            if from.len() != 1 || to.len() != 1 {
                return false;
            }
            let slot = *to.keys().next().unwrap() as usize;
            let (part, wrapper) = match &route.args[slot] {
                Type::Named(named) if named.args.len() == 1 => {
                    wrappers.insert(named.item);
                    (&named.args[0], Some(named.item))
                }
                ty => (ty, None),
            };
            if !matches!(part, Type::Param(i) if from.contains_key(i)) {
                return false;
            }
            if wrapper.is_none() && source == *target {
                continue;
            }
            let step = (*target, wrapper);
            branches |= *transitions.entry(source).or_insert(step) != step;
        }
        !branches || wrappers.len() <= 1
    }
}

fn bind_receivers(
    slots: &BTreeMap<u32, usize>,
    args: &mut Vec<Type>,
    known: &Receivers,
    compose: bool,
) -> (Receivers, bool) {
    let mut receivers = Receivers::new();
    let mut grew = false;
    for &i in slots.keys() {
        let receiver = match &args[i as usize] {
            Type::Named(named) if compose => {
                let bound = bind_parts(named, known);
                grew |= &bound != named;
                bound
            }
            Type::Named(named) => named.clone(),
            Type::Param(index) if known.contains_key(index) => known[index].clone(),
            _ => continue,
        };
        receivers.insert(i, project(&receiver, args));
    }
    (receivers, grew)
}

/// Substitute known receiver declarations without expanding unrelated arguments.
fn bind_parts(receiver: &Named, known: &Receivers) -> Named {
    let parts = receiver.args.iter().map(|ty| match ty {
        Type::Param(i) if known.contains_key(i) => Type::Named(known[i].clone()),
        Type::Named(named) => Type::Named(bind_parts(named, known)),
        _ => ty.clone(),
    });
    Named { item: receiver.item, args: parts.collect() }
}

/// Preserve exact impl targets and nested receivers. Only open parts get slots.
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
