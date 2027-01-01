//! Method type arguments belong to the call inside the generic function. The receiver's
//! arguments belong to its caller. Keep both on edges, not in an expanding worklist key.

use super::{
    BodyId, Callee, Callers, HashMap, HashSet, Origin, Part, Shared, Span, Type, implementation,
};

type Slot = (Origin, u32);

#[derive(Default)]
struct Routes {
    forwards: HashMap<Slot, Vec<(Slot, Vec<Type>)>>,
    entries: Vec<(Origin, Slot, Vec<Type>, Span)>,
}

/// Follow only calls that pass this receiver. The same wrapper may pass other types
/// to the same trait method. They must not inherit this receiver's requirements.
fn routes(callers: &Callers, start: Slot) -> Routes {
    let mut found = Routes::default();
    let mut pending = vec![start];
    let mut seen = HashSet::default();
    while let Some(slot @ (origin, index)) = pending.pop() {
        if !seen.insert(slot) {
            continue;
        }
        for (caller, (args, span)) in callers.get(&origin).into_iter().flatten() {
            match &args[index as usize] {
                Type::Param(i) => {
                    let source = (*caller, *i);
                    found.forwards.entry(source).or_default().push((slot, args.clone()));
                    pending.push(source);
                }
                Type::Named(_) => found.entries.push((*caller, slot, args.clone(), *span)),
                _ => {}
            }
        }
    }
    found
}

pub(super) fn connect(shared: &Shared, callers: &mut Callers, generic: Vec<(Origin, u32, Callee)>) {
    let mut next = 0;
    for (origin, slot, method) in generic {
        let start = (origin, slot);
        let Routes { forwards, entries } = routes(callers, start);
        let trait_ = shared.signatures.of_type(method.item).expect("a trait method");
        let signature = &trait_.methods[method.method.unwrap() as usize];
        let mut paths = HashMap::default();
        for (caller, entry, mut args, span) in entries {
            let Type::Named(receiver) = &args[entry.1 as usize] else { unreachable!() };
            if receiver.item == shared.builtin.never {
                continue;
            }
            let Some((owner, mut extra)) = implementation(shared, method.item, receiver, signature)
            else {
                continue;
            };
            let (target, types) = if owner.method.is_some() {
                (owner, &method.type_args[signature.outer_generics..])
            } else if signature.has_body {
                extra.clear();
                (BodyId { item: method.item, method: method.method }, &method.type_args[..])
            } else {
                continue;
            };
            let path = paths.entry(target).or_insert_with(|| Path {
                start,
                target,
                types,
                width: extra.len(),
                nodes: HashMap::default(),
            });
            let node = path.link(entry, args.len(), span, &forwards, callers, &mut next);
            args.extend(extra);
            callers.entry(node).or_default().push((caller, (args, span)));
        }
    }
}

/// One finite copy of the forwarding graph per selected body. Append the owner's
/// slots after the original parameters so existing type expressions need no renaming.
struct Path<'a> {
    start: Slot,
    target: BodyId,
    types: &'a [Type],
    width: usize,
    nodes: HashMap<Slot, Origin>,
}

impl Path<'_> {
    fn link(
        &mut self,
        entry: Slot,
        arity: usize,
        span: Span,
        forwards: &HashMap<Slot, Vec<(Slot, Vec<Type>)>>,
        callers: &mut Callers,
        next: &mut usize,
    ) -> Origin {
        let mut pending = Vec::new();
        let mut intern = |slot: Slot, count, pending: &mut Vec<_>| {
            *self.nodes.entry(slot).or_insert_with(|| {
                let ((body, _), _) = slot;
                let node = (body, Some(Part::Relay(*next)));
                *next += 1;
                pending.push((slot, count, node));
                node
            })
        };
        let root = intern(entry, arity, &mut pending);
        while let Some((slot, count, node)) = pending.pop() {
            let extra = || (count..count + self.width).map(|i| Type::Param(i as u32));
            if slot == self.start {
                let args = extra().chain(self.types.iter().cloned()).collect();
                callers.entry((self.target, None)).or_default().push((node, (args, span)));
            }
            for (dest, types) in forwards.get(&slot).into_iter().flatten() {
                let callee = intern(*dest, types.len(), &mut pending);
                let args = types.iter().cloned().chain(extra()).collect();
                callers.entry(callee).or_default().push((node, (args, span)));
            }
        }
        root
    }
}
