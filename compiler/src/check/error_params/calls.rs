//! A comparison through `T: Ord` selects a method only after a caller supplies `T`.

use super::{BTreeSet, HashMap, HashSet, Origin, Parents, Shared, Span, Type, Uses};

type Callers = Parents<Origin, (Vec<Type>, Span)>;

#[derive(Default)]
pub(super) struct Calls {
    callers: Callers,
    ordered: HashMap<Origin, BTreeSet<u32>>,
    pending: Vec<(Origin, Type, Span)>,
}

impl Calls {
    /// Each new edge must see earlier demands, and each new demand must see earlier edges.
    pub(super) fn add(
        &mut self,
        caller: Origin,
        ordered: BTreeSet<u32>,
        calls: Vec<(Origin, Vec<Type>, Span)>,
    ) {
        for index in ordered {
            if !self.ordered.entry(caller).or_default().insert(index) {
                continue;
            }
            for (source, (args, span)) in self.callers.get(&caller).into_iter().flatten() {
                self.pending.push((*source, args[index as usize].clone(), *span));
            }
        }
        for (callee, args, span) in calls {
            for &index in self.ordered.get(&callee).into_iter().flatten() {
                self.pending.push((caller, args[index as usize].clone(), span));
            }
            self.callers.entry(callee).or_default().push((caller, (args, span)));
        }
    }

    pub(super) fn resolve_orders(mut self, shared: &Shared) -> Callers {
        let mut seen = HashSet::default();
        while let Some((caller, ty, span)) = self.pending.pop() {
            let mut uses = Uses::default();
            uses.order(shared, &ty, span);
            if seen.insert((caller, ty, span)) {
                self.add(caller, uses.ordered, uses.calls);
            }
        }
        self.callers
    }
}
