//! Drops the value of a variable after its last use when a later operation could change something in
//! place. The change then needs no copy, because the variable does not share the storage any more.
//!
//! Without such an operation, the drop at the end of the scope is enough.

use crate::ir::{Function, Op, Position, Slot, Slots};
use crate::last_use::{Kept, used_by};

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

pub fn drop_after_last_use(function: &mut Function, kept: &Kept) {
    let addresses = addresses(function);
    if !function.code.iter().any(|op| can_change(op, &addresses)) {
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
        drops.extend(places(function, group, &addresses, kept));
    }
    if !drops.is_empty() {
        insert(function, drops);
    }
}

/// The slots that hold an address.
fn addresses(function: &Function) -> Slots {
    let mut addresses = Slots::new(function.slots);
    function.address_params.iter().for_each(|slot| addresses.insert(*slot));
    for op in function.code.iter().filter(|op| op.fills_address()) {
        op.fills().into_iter().for_each(|to| addresses.insert(to));
    }
    addresses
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
    let mut own = vec![0; function.slots as usize];
    for (bit, slot) in variables.iter().enumerate() {
        own[slot.0 as usize] = 1 << bit;
    }
    // A use of an address or of a borrowed value is a use of the variable that it comes from.
    let mut members = own.clone();
    for op in function.code.iter().filter(|op| op.fills_address()) {
        if let Some(to) = op.fills() {
            members[to.0 as usize] |= used_by(op, &members);
        }
    }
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
    let mut at_label = vec![Ahead::default(); function.labels as usize];
    loop {
        let mut found = Vec::new();
        // The variables that a jump to a label still needs before it.
        let mut needed = vec![0; function.labels as usize];
        let mut is_stable = true;
        let mut after = Ahead::default();
        for (index, op) in function.code.iter().enumerate().rev() {
            if !op.falls_through() {
                after = Ahead::default();
            }
            let next = after;
            if let Some(label) = op.target() {
                after = after.or(at_label[label.0 as usize]);
            }
            let ahead = before(op, after);
            if let Some(label) = op.target() {
                let there = at_label[label.0 as usize].useless();
                needed[label.0 as usize] |= there & !ahead.useless();
            }
            if let Op::Label(label) = op {
                is_stable &= at_label[label.0 as usize] == ahead;
                at_label[label.0 as usize] = ahead;
            }
            let empty = empty_after(&function.code, index).map_or(0, |slot| own[slot.0 as usize]);
            found.push((index, next.useless() & !ahead.useless() & !empty));
            after = ahead;
        }
        if is_stable {
            for (index, set) in &mut found {
                if let Op::Label(label) = function.code[*index] {
                    *set |= needed[label.0 as usize];
                }
            }
            return found
                .into_iter()
                .flat_map(|(index, set)| {
                    let index = kept.end_of_condition(index).unwrap_or(index);
                    let bits = (0..variables.len()).filter(move |bit| set & (1 << bit) != 0);
                    bits.map(move |bit| (index, variables[bit]))
                })
                .collect();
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
    let mut positions = std::mem::take(&mut function.positions).into_iter().peekable();
    let code = std::mem::take(&mut function.code);
    for (index, op) in code.into_iter().enumerate() {
        let is_here = |position: &Position| position.operation as usize == index;
        while let Some(mut position) = positions.next_if(is_here) {
            position.operation = function.code.len() as u32;
            function.positions.push(position);
        }
        function.code.push(op);
        while let Some((_, from)) = drops.next_if(|(after, _)| *after == index) {
            let to = Slot(function.slots);
            function.slots += 1;
            function.code.extend([Op::Take { to, from }, Op::Drop { slot: to }]);
        }
    }
}
