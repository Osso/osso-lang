//! Drops the value of a variable after its last use when a later operation could change something in
//! place. The change then needs no copy, because the variable does not share the storage any more.
//!
//! Without such an operation, the drop at the end of the scope is enough.

use crate::ir::{Function, Op, Position, Slot, Slots};
use crate::last_use::{Kept, include_borrows, used_by, variable_bits};

/// What the code after a point does with each variable. A set is a word with a bit for each variable.
#[derive(Clone, Copy, Default, PartialEq)]
struct Ahead {
    /// The end of the scope drops the variable, so it has a value here.
    drops: u64,
    uses: u64,
    /// A change comes before that drop.
    changes: u64,
}

impl Ahead {
    fn or(self, other: Self) -> Self {
        Self {
            drops: self.drops | other.drops,
            uses: self.uses | other.uses,
            changes: self.changes | other.changes,
        }
    }

    fn without(self, ended: u64) -> Self {
        Self {
            drops: self.drops & !ended,
            uses: self.uses & !ended,
            changes: self.changes & !ended,
        }
    }

    /// The variables whose value only stands in the way of a change.
    fn useless(self) -> u64 {
        self.drops & self.changes & !self.uses
    }
}

pub fn drop_after_last_use(function: &mut Function, kept: &Kept, addresses: &Slots) {
    if !function.code.iter().any(|op| can_change(op, addresses)) {
        return;
    }
    let mut can_drop = Slots::new(function.slots);
    for op in &function.code {
        if let Op::Drop { slot } = op {
            can_drop.insert(*slot);
        }
    }
    kept.variables.iter().for_each(|slot| can_drop.remove(*slot));
    let named = function.names.iter().map(|(slot, _)| *slot);
    let variables: Vec<_> = named.filter(|slot| can_drop.contains(*slot)).collect();
    let mut drops = Vec::new();
    for group in variables.chunks(u64::BITS as usize) {
        drops.extend(places(function, group, addresses, kept));
    }
    if !drops.is_empty() {
        insert(function, drops);
    }
}

/// Whether the operation can change a list, a map, a text or a record in its place.
fn can_change(op: &Op, addresses: &Slots) -> bool {
    match op {
        Op::FieldAddress { .. } | Op::ItemAddress { .. } => true,
        Op::Call { args, .. } => args.iter().any(|slot| addresses.contains(*slot)),
        _ => false,
    }
}

/// The variables to drop, each with the operation that the drop follows.
fn places(
    function: &Function,
    variables: &[Slot],
    addresses: &Slots,
    kept: &Kept,
) -> Vec<(usize, Slot)> {
    let own = variable_bits(function, variables);
    let mut members = own.clone();
    include_borrows(function, &mut members);
    let before = |op: &Op, after: Ahead| {
        if let Op::Drop { slot } = op {
            let own = own[slot.0 as usize];
            let ahead = after.without(own);
            return Ahead { drops: ahead.drops | own, ..ahead };
        }
        let mut ahead = after.without(op.fills().map_or(0, |to| own[to.0 as usize]));
        if can_change(op, addresses) {
            ahead.changes |= ahead.drops;
        }
        ahead.uses |= used_by(op, &members);
        ahead
    };
    let found = find_drops(function, &own, before);
    let mut drops = Vec::new();
    for (index, mut set) in found {
        let index = kept.end_of_condition(index).unwrap_or(index);
        while set != 0 {
            drops.push((index, variables[set.trailing_zeros() as usize]));
            set &= set - 1;
        }
    }
    drops
}

fn find_drops(
    function: &Function,
    own: &[u64],
    before: impl Fn(&Op, Ahead) -> Ahead,
) -> Vec<(usize, u64)> {
    let mut at_label = vec![Ahead::default(); function.labels as usize];
    loop {
        let mut found = Vec::new();
        // The variables that a jump to a label still needs before it.
        let mut needed = vec![0; function.labels as usize];
        let mut read = vec![false; function.labels as usize];
        let mut is_stable = true;
        let mut after = Ahead::default();
        for (index, op) in function.code.iter().enumerate().rev() {
            if !op.falls_through() {
                after = Ahead::default();
            }
            let next = after;
            if let Some(label) = op.target() {
                read[label.0 as usize] = true;
                after = after.or(at_label[label.0 as usize]);
            }
            let ahead = before(op, after);
            if let Some(label) = op.target() {
                let there = at_label[label.0 as usize].useless();
                needed[label.0 as usize] |= there & !ahead.useless();
            }
            if let Op::Label(label) = op {
                // Only a jump already visited by this scan could have used the old state.
                is_stable &= !read[label.0 as usize] || at_label[label.0 as usize] == ahead;
                at_label[label.0 as usize] = ahead;
            }
            let empty = empty_after(&function.code, index).map_or(0, |slot| own[slot.0 as usize]);
            let drops = next.useless() & !ahead.useless() & !empty;
            if drops != 0 || matches!(op, Op::Label(_)) {
                found.push((index, drops));
            }
            after = ahead;
        }
        if is_stable {
            include_jump_drops(&function.code, &mut found, &needed);
            return found;
        }
    }
}

fn include_jump_drops(code: &[Op], found: &mut [(usize, u64)], needed: &[u64]) {
    for (index, set) in found {
        if let Op::Label(label) = code[*index] {
            *set |= needed[label.0 as usize];
        }
    }
}

/// The variable that certainly has no storage after this operation.
fn empty_after(code: &[Op], index: usize) -> Option<Slot> {
    match code[index] {
        Op::Take { from, .. } => Some(from),
        Op::Move { to, from } => match code[..index].last()? {
            Op::Tag { to: filled, .. } | Op::Word { to: filled, .. } if *filled == from => Some(to),
            _ => None,
        },
        _ => None,
    }
}

/// The variable then holds `()`, so the drop at the end of its scope does nothing.
fn insert(function: &mut Function, mut drops: Vec<(usize, Slot)>) {
    drops.sort_unstable_by_key(|(index, slot)| (*index, slot.0));
    let mut drops = drops.into_iter().peekable();
    let mut positions = function.positions.iter_mut().peekable();
    let code = std::mem::take(&mut function.code);
    function.code.reserve_exact(code.len() + 2 * drops.len());
    for (index, op) in code.into_iter().enumerate() {
        let is_here = |position: &&mut Position| position.operation as usize == index;
        while let Some(position) = positions.next_if(is_here) {
            position.operation = function.code.len() as u32;
        }
        function.code.push(op);
        while let Some((_, from)) = drops.next_if(|(after, _)| *after == index) {
            let to = Slot(function.slots);
            function.slots += 1;
            function.code.extend([Op::Take { to, from }, Op::Drop { slot: to }]);
        }
    }
}
