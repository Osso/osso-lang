//! Moves a value out of a variable or a record at its last use, so a change of it needs no copy.
//!
//! Both passes go backwards through the code and keep a set of what the code after an operation still
//! uses. A set is a word with a bit for each member.

use crate::ir::{Function, Op, Slot};
use std::ops::Range;

/// What lowering knows about the values of a function.
#[derive(Default)]
pub struct Kept {
    /// Variables with a number or a bool, which have no storage to copy, or with a resource, which
    /// must stay open to the end of its scope.
    pub variables: Vec<Slot>,
    /// Operations of a condition that can fail. The report shows the variables.
    pub conditions: Vec<Range<usize>>,
    /// The `Op::Field` operations that can take the value of the field.
    pub fields: Vec<usize>,
}

impl Kept {
    fn is_condition(&self, index: usize) -> bool {
        self.conditions.iter().any(|range| range.contains(&index))
    }
}

/// Changes each copy of a variable that nothing uses again to `Op::Take`, and each read of a field to
/// `Op::TakeField`.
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
        for index in last_copies(function, group) {
            if let Op::Copy { to, from } = function.code[index]
                && !kept.is_condition(index)
            {
                function.code[index] = Op::Take { to, from };
            }
        }
    }
    take_fields(function, kept);
}

/// The copies of these variables with no use after them.
fn last_copies(function: &Function, variables: &[Slot]) -> Vec<usize> {
    let mut members = vec![0; function.slots as usize];
    for (bit, slot) in variables.iter().enumerate() {
        members[slot.0 as usize] = 1 << bit;
    }
    // A use of an address or of a borrowed value is a use of the variable that it comes from.
    for op in function.code.iter().filter(|op| op.fills_address()) {
        if let Some(to) = op.fills() {
            members[to.0 as usize] |= used_by(op, &members);
        }
    }
    find_backwards(function, |op, after| {
        let uses = used_by(op, &members);
        if let Op::Drop { .. } = op {
            return (after & !uses, false);
        }
        // A new value ends the old one, but a new address says nothing about it.
        let filled = op.fills().filter(|_| !op.fills_address());
        let before = after & !filled.map_or(0, |to| members[to.0 as usize]) | uses;
        (before, matches!(op, Op::Copy { .. }) && uses & !after != 0)
    })
}

fn take_fields(function: &mut Function, kept: &Kept) {
    let can_take = |index: &usize| match function.code[*index] {
        Op::Field { record, index: field, .. } if !kept.is_condition(*index) => {
            (field < u64::BITS).then_some((record, field))
        }
        _ => None,
    };
    let fields: Vec<_> = kept.fields.iter().filter_map(can_take).collect();
    let Some(width) = fields.iter().map(|(_, field)| field + 1).max() else { return };
    let mut records: Vec<_> = fields.iter().map(|(record, _)| *record).collect();
    records.dedup();
    let mut last_reads = Vec::new();
    let mut is_done = vec![false; function.slots as usize];
    while let Some(first) = records.iter().position(|record| !is_done[record.0 as usize]) {
        let tracked = Tracked::new(function, &records[first..], width, &mut is_done);
        last_reads.extend(find_backwards(function, |op, after| tracked.before(op, after)));
    }
    for index in last_reads {
        if let Op::Field { to, record, index: field } = function.code[index]
            && kept.fields.binary_search(&index).is_ok()
            && !kept.is_condition(index)
        {
            function.code[index] = Op::TakeField { to, record, index: field };
        }
    }
}

/// What a slot has to do with the tracked records.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Other,
    Record,
    /// It holds the address of a whole record.
    RecordAddress,
    FieldAddress,
}

/// The fields of some records, also after `Op::Take` moved a record to another slot. Each slot with a
/// record has `width` bits, one for each field. Nothing asks about later fields.
struct Tracked {
    width: u32,
    roles: Vec<Role>,
    /// For each slot: the bits that a use of its value or address uses.
    members: Vec<u64>,
}

impl Tracked {
    /// Tracks as many of the records as there are bits, and marks them in `is_done`.
    fn new(function: &Function, records: &[Slot], width: u32, is_done: &mut [bool]) -> Self {
        let count = function.slots as usize;
        let mut tracked = Self { width, roles: vec![Role::Other; count], members: vec![0; count] };
        let mut free = u64::BITS / width;
        for record in records {
            if free > 0 && !std::mem::replace(&mut is_done[record.0 as usize], true) {
                free -= 1;
                tracked.add_record(*record, free);
            }
        }
        for op in &function.code {
            match op {
                Op::Take { to, from }
                    if free > 0
                        && tracked.role(*from) == Role::Record
                        && tracked.role(*to) == Role::Other =>
                {
                    free -= 1;
                    tracked.add_record(*to, free);
                }
                _ if op.fills_address() => tracked.add_address(op),
                _ => {}
            }
        }
        tracked
    }

    fn add_record(&mut self, slot: Slot, position: u32) {
        self.roles[slot.0 as usize] = Role::Record;
        self.members[slot.0 as usize] =
            u64::MAX >> (u64::BITS - self.width) << (position * self.width);
    }

    fn add_address(&mut self, op: &Op) {
        let Some(to) = op.fills() else { return };
        self.members[to.0 as usize] = self.uses(op);
        self.roles[to.0 as usize] = match op {
            Op::AddressOf { slot, .. } if self.role(*slot) == Role::Record => Role::RecordAddress,
            Op::FieldAddress { record, .. } if self.role(*record) == Role::RecordAddress => {
                Role::FieldAddress
            }
            _ => Role::Other,
        };
    }

    fn role(&self, slot: Slot) -> Role {
        self.roles[slot.0 as usize]
    }

    fn members(&self, slot: Slot) -> u64 {
        self.members[slot.0 as usize]
    }

    fn uses(&self, op: &Op) -> u64 {
        match op {
            Op::Field { record, index, .. }
            | Op::PeekField { record, index, .. }
            | Op::FieldAddress { record, index, .. }
                if matches!(self.role(*record), Role::Record | Role::RecordAddress) =>
            {
                let all = self.members(*record);
                if *index < self.width { all & (1 << (all.trailing_zeros() + index)) } else { 0 }
            }
            _ => used_by(op, &self.members),
        }
    }

    /// What the code from this operation on uses, and whether it is the last use of a field.
    fn before(&self, op: &Op, after: u64) -> (u64, bool) {
        match op {
            Op::Drop { slot } => (after & !self.members(*slot), false),
            // To know a place is no use of its value.
            Op::AddressOf { to, .. } | Op::FieldAddress { to, .. }
                if self.role(*to) != Role::Other =>
            {
                (after, false)
            }
            Op::Store { address, value } if self.role(*address) == Role::FieldAddress => {
                (after & !self.members(*address) | self.members(*value), false)
            }
            Op::Take { to, from }
                if self.role(*from) == Role::Record && self.role(*to) == Role::Record =>
            {
                let (old, new) = (self.members(*from), self.members(*to));
                let fields = (after & new) >> new.trailing_zeros() << old.trailing_zeros();
                (after & !new & !old | fields, false)
            }
            _ => {
                let uses = self.uses(op);
                let filled = op.fills().filter(|to| self.role(*to) == Role::Record);
                let before = after & !filled.map_or(0, |to| self.members(to)) | uses;
                let reads_record =
                    matches!(op, Op::Field { record, .. } if self.role(*record) == Role::Record);
                (before, reads_record && uses & !after != 0)
            }
        }
    }
}

/// Every member that the operation uses.
fn used_by(op: &Op, members: &[u64]) -> u64 {
    let mut set = 0;
    op.visit_uses(|slot| set |= members[slot.0 as usize]);
    set
}

/// The operations that `step` finds. It gets the set of what the code after an operation uses, and
/// gives the set of what the code from the operation on uses.
fn find_backwards(function: &Function, step: impl Fn(&Op, u64) -> (u64, bool)) -> Vec<usize> {
    let mut at_label = vec![0; function.labels as usize];
    loop {
        let mut found = Vec::new();
        let mut is_stable = true;
        let mut used = 0;
        for (index, op) in function.code.iter().enumerate().rev() {
            if !op.falls_through() {
                used = 0;
            }
            if let Some(label) = op.target() {
                used |= at_label[label.0 as usize];
            }
            let (before, is_found) = step(op, used);
            used = before;
            if is_found {
                found.push(index);
            }
            if let Op::Label(label) = op {
                is_stable &= at_label[label.0 as usize] == used;
                at_label[label.0 as usize] = used;
            }
        }
        // A jump back can add a use to the code before it, so a loop needs another round.
        if is_stable || !has_loop(function) {
            return found;
        }
    }
}

fn has_loop(function: &Function) -> bool {
    let mut is_known = vec![false; function.labels as usize];
    function.code.iter().any(|op| {
        if let Op::Label(label) = op {
            is_known[label.0 as usize] = true;
        }
        op.target().is_some_and(|label| is_known[label.0 as usize])
    })
}
