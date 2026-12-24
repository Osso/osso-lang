//! Moves a value out of a variable at its last use, so a change of the value needs no copy.

use crate::ir::{Function, Op, Slot};
use std::ops::Range;

/// The parts of a function that must keep the values of its variables.
#[derive(Default)]
pub struct Kept {
    /// Variables with a number or a bool, which have no storage to copy, or with a resource, which
    /// must stay open to the end of its scope.
    pub variables: Vec<Slot>,
    /// Operations of a condition that can fail. The report shows the variables.
    pub conditions: Vec<Range<usize>>,
}

/// Changes each copy of a variable that nothing uses again to `Op::Take`.
pub fn take_at_last_use(function: &mut Function, kept: &Kept) {
    let mut can_take = vec![true; function.slots as usize];
    for slot in kept.variables.iter().chain(&function.address_params) {
        can_take[slot.0 as usize] = false;
    }
    let mut variables = Vec::new();
    for op in &function.code {
        match op {
            Op::Copy { from, .. } if std::mem::take(&mut can_take[from.0 as usize]) => {
                variables.push(*from);
            }
            _ if op.fills_address() => {
                op.fills().into_iter().for_each(|to| can_take[to.0 as usize] = false);
            }
            _ => {}
        }
    }
    for group in variables.chunks(u64::BITS as usize) {
        for index in last_uses(function, group) {
            let is_condition = kept.conditions.iter().any(|range| range.contains(&index));
            if let Op::Copy { to, from } = function.code[index]
                && !is_condition
            {
                function.code[index] = Op::Take { to, from };
            }
        }
    }
}

/// The copies of these variables with no use after them. A set of variables is a word with a bit for
/// each one.
fn last_uses(function: &Function, variables: &[Slot]) -> Vec<usize> {
    let mut members = vec![0u64; function.slots as usize];
    for (bit, slot) in variables.iter().enumerate() {
        members[slot.0 as usize] = 1 << bit;
    }
    let used_by = |op: &Op, members: &[u64]| {
        let mut set = 0;
        op.visit_uses(|slot| set |= members[slot.0 as usize]);
        set
    };
    let mut is_known = vec![false; function.labels as usize];
    let mut has_loop = false;
    for op in &function.code {
        // A use of an address or of a borrowed value is a use of the variable that it comes from.
        if op.fills_address()
            && let Some(to) = op.fills()
        {
            members[to.0 as usize] |= used_by(op, &members);
        }
        if let Op::Label(label) = op {
            is_known[label.0 as usize] = true;
        }
        has_loop |= op.target().is_some_and(|label| is_known[label.0 as usize]);
    }
    let mut used_after = vec![0u64; function.labels as usize];
    // A jump back can add a use to the code before it, so a loop needs another round.
    loop {
        let mut found = Vec::new();
        let mut is_stable = true;
        let mut used = 0;
        for (index, op) in function.code.iter().enumerate().rev() {
            let uses = used_by(op, &members);
            match op {
                Op::Drop { .. } => used &= !uses,
                Op::Label(label) => {
                    let known = &mut used_after[label.0 as usize];
                    is_stable &= *known == used;
                    *known = used;
                }
                Op::Copy { .. } if uses & !used != 0 => {
                    found.push(index);
                    used |= uses;
                }
                _ => {
                    if !op.falls_through() {
                        used = 0;
                    }
                    if let Some(label) = op.target() {
                        used |= used_after[label.0 as usize];
                    }
                    // A new value ends the old one, but a new address says nothing about it.
                    if let Some(to) = op.fills()
                        && !op.fills_address()
                    {
                        used &= !members[to.0 as usize];
                    }
                    used |= uses;
                }
            }
        }
        if is_stable || !has_loop {
            return found;
        }
    }
}
