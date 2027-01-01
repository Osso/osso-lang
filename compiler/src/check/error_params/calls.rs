//! A call through a type parameter selects a method when a caller supplies the receiver.

use super::{
    BTreeSet, BodyId, FunctionSignature, HashMap, HashSet, ItemId, Named, Origin, Parents, Part,
    Shared, Signature, Span, TraitQuery, Type, Uses,
};

mod relay;

use super::Callee;

type Callers = Parents<Origin, (Vec<Type>, Span)>;
type Dispatch = BTreeSet<(u32, BodyId)>;

#[derive(Default)]
pub(super) struct Calls {
    callers: Callers,
    dispatch: HashMap<Origin, Dispatch>,
    pending: Vec<(Origin, BodyId, Type, Span)>,
    generic: Vec<(Origin, u32, Callee)>,
    direct: HashSet<Origin>,
}

impl Calls {
    pub(super) fn record(&mut self, caller: Origin, uses: Uses) -> BTreeSet<super::Group> {
        let forwards = !uses.generic_methods.is_empty() && uses.calls.is_empty();
        if forwards && uses.groups.is_empty() && uses.dispatch.is_empty() {
            self.direct.insert(caller);
        }
        self.generic
            .extend(uses.generic_methods.into_iter().map(|(slot, callee)| (caller, slot, callee)));
        self.add(caller, uses.dispatch, uses.calls);
        uses.groups
    }

    /// Each new edge must see earlier demands, and each new demand must see earlier edges.
    pub(super) fn add(
        &mut self,
        caller: Origin,
        dispatch: Dispatch,
        calls: Vec<(Origin, Vec<Type>, Span)>,
    ) {
        for (index, method) in dispatch {
            if !self.dispatch.entry(caller).or_default().insert((index, method)) {
                continue;
            }
            for (source, (args, span)) in self.callers.get(&caller).into_iter().flatten() {
                self.pending.push((*source, method, args[index as usize].clone(), *span));
            }
        }
        for call in calls {
            self.edge(caller, call);
        }
    }

    fn edge(&mut self, caller: Origin, (callee, args, span): (Origin, Vec<Type>, Span)) {
        for &(index, method) in self.dispatch.get(&callee).into_iter().flatten() {
            self.pending.push((caller, method, args[index as usize].clone(), span));
        }
        self.callers.entry(callee).or_default().push((caller, (args, span)));
    }

    pub(super) fn resolve(mut self, shared: &Shared) -> Callers {
        let mut seen = HashSet::default();
        let mut adapters = HashSet::default();
        let generic = std::mem::take(&mut self.generic);
        self.drain(shared, &mut seen, &mut adapters, &mut relay::Relay::default());
        if !generic.is_empty() {
            let mut relay = relay::Relay::start(shared, &mut self, generic);
            // Both cycle construction and ordinary relay steps can queue dispatches.
            loop {
                self.drain(shared, &mut seen, &mut adapters, &mut relay);
                if !relay.advance(shared, &mut self) {
                    break;
                }
            }
        }
        self.callers
    }

    fn drain(
        &mut self,
        shared: &Shared,
        seen: &mut HashSet<(Origin, BodyId, Type, Span)>,
        adapters: &mut HashSet<Origin>,
        relay: &mut relay::Relay,
    ) {
        while let Some((caller, method, ty, span)) = self.pending.pop() {
            if !seen.insert((caller, method, ty.clone(), span)) {
                continue;
            }
            let mut uses = Uses::default();
            uses.select(shared, method, &ty, span);
            for edge in &uses.calls {
                relay.enter(self, caller, edge);
                let target = edge.0;
                if let (method, Some(Part::Adapter(owner))) = target
                    && adapters.insert(target)
                {
                    let args = default_arguments(shared, owner, method.item);
                    self.add(target, Dispatch::new(), vec![((method, None), args, span)]);
                }
            }
            self.add(caller, uses.dispatch, uses.calls);
        }
    }
}

impl Uses {
    pub(super) fn order(&mut self, shared: &Shared, ty: &Type, span: Span) {
        match ty {
            Type::Param(index) => {
                let compare = BodyId { item: shared.builtin.ord, method: Some(0) };
                self.dispatch.insert((*index, compare));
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

    fn select(&mut self, shared: &Shared, method: BodyId, ty: &Type, span: Span) {
        if method.item == shared.builtin.ord {
            self.order(shared, ty, span);
            return;
        }
        if let Type::Param(index) = ty {
            self.dispatch.insert((*index, method));
            return;
        }
        let Type::Named(receiver) = ty else { return };
        // `Never` satisfies every bound without declaring or invoking any method.
        if receiver.item == shared.builtin.never {
            return;
        }
        let trait_ = shared.signatures.of_type(method.item).expect("a trait method");
        let signature = &trait_.methods[method.method.unwrap() as usize];
        let Some((body, args)) = implementation(shared, method.item, receiver, signature) else {
            return;
        };
        if body.method.is_some() {
            if !args.is_empty() {
                self.calls.push(((body, None), args, span));
            }
        } else if signature.has_body && signature.outer_generics != 0 {
            self.calls.push(((method, Some(Part::Adapter(body.item))), args, span));
        }
    }
}

/// Return the implementing declaration and its arguments. A missing method means
/// that the declaration uses the trait's default body.
pub(super) fn implementation(
    shared: &Shared,
    trait_id: ItemId,
    receiver: &Named,
    signature: &FunctionSignature,
) -> Option<(BodyId, Vec<Type>)> {
    let candidates = shared.candidates(receiver, TraitQuery::Trait(trait_id));
    // The candidate list includes child traits. Each parent has its own implementation.
    let direct = candidates.iter().find_map(|&item| {
        let Signature::Impl { generics, implemented, target: Type::Named(target), methods } =
            shared.signatures.get(item)
        else {
            return None;
        };
        (implemented.item == trait_id).then_some((item, methods, target, generics.len()))
    });
    let (item, methods, args) = if let Some((item, methods, target, count)) = direct {
        (item, methods, target.arguments_for(receiver, count)?)
    } else {
        let owner = shared.signatures.of_type(receiver.item)?;
        (receiver.item, &owner.methods, receiver.args.to_vec())
    };
    let method = methods.iter().position(|method| method.name == signature.name).map(|i| i as u32);
    Some((BodyId { item, method }, args))
}

/// Use declaration parameters, never a growing receiver such as `Wrap<Wrap<T>>`.
/// The checker already verified conditional impl bounds in the caller's scope.
fn default_arguments(shared: &Shared, owner: ItemId, trait_id: ItemId) -> Vec<Type> {
    let ty = match shared.signatures.get(owner) {
        Signature::Impl { implemented, .. } => return implemented.args.to_vec(),
        Signature::Type(ty) => ty,
        _ => unreachable!("a receiver type or its implementation"),
    };
    let args = (0..ty.generics.len() as u32).map(Type::Param).collect();
    let named = Named { item: owner, args };
    let receiver = Type::Named(named.clone());
    let traits = ty.traits.iter().map(|t| t.substitute(&named.args, Some(&receiver))).collect();
    let parents = shared.signatures.expand_parents(
        traits,
        Some(trait_id),
        |t: &Named| t.item,
        |t, parent| parent.substitute(&t.args, None),
    );
    parents
        .into_iter()
        .find(|t| t.item == trait_id)
        .expect("the receiver declares the trait")
        .args
        .to_vec()
}
