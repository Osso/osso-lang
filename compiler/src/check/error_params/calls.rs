//! A call through a type parameter selects a method when a caller supplies the receiver.

use super::{
    BTreeSet, BodyId, Checker, HashMap, HashSet, Origin, Parents, Shared, Span, TraitQuery, Type,
    Uses, implementation,
};

type Callers = Parents<Origin, (Vec<Type>, Span)>;
type Dispatch = BTreeSet<(u32, BodyId)>;

#[derive(Default)]
pub(super) struct Calls {
    callers: Callers,
    dispatch: HashMap<Origin, Dispatch>,
    pending: Vec<(Origin, BodyId, Type, Span)>,
}

impl Calls {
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
        for (callee, args, span) in calls {
            for &(index, method) in self.dispatch.get(&callee).into_iter().flatten() {
                self.pending.push((caller, method, args[index as usize].clone(), span));
            }
            self.callers.entry(callee).or_default().push((caller, (args, span)));
        }
    }

    pub(super) fn resolve(mut self, shared: &Shared) -> Callers {
        let mut seen = HashSet::default();
        while let Some((caller, method, ty, span)) = self.pending.pop() {
            if !seen.insert((caller, method, ty.clone(), span)) {
                continue;
            }
            let mut uses = Uses::default();
            uses.select(shared, method, &ty, span);
            self.add(caller, uses.dispatch, uses.calls);
        }
        self.callers
    }
}

impl Uses {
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
        let trait_ = shared.signatures.of_type(method.item).expect("a trait method");
        let signature = &trait_.methods[method.method.unwrap() as usize];
        if let Some((body, args)) = implementation(shared, method.item, receiver, signature) {
            if !args.is_empty() {
                self.calls.push(((body, None), args, span));
            }
        } else if signature.has_body && signature.outer_generics != 0 {
            let checker = Checker::new(shared, receiver.item.module, None);
            let candidates = checker.trait_candidates(ty, TraitQuery::Trait(method.item));
            if let Some(bound) = candidates.iter().find(|bound| bound.item == method.item) {
                self.calls.push(((method, None), bound.args.to_vec(), span));
            }
        }
    }
}
