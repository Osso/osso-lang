//! Moves a value out of a variable or a record at its last use, so a change of it needs no copy.
//!
//! Both passes go backwards through the code and keep a set of what the code after an operation still
//! uses. A set is a word with a bit for each member.

use crate::early_drop::drop_after_last_use;
use crate::ir::{Function, Label, Op, Slot, Slots};
use crate::same_place::reuse_addresses;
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
        self.end_of_condition(index).is_some()
    }

    /// The last operation of the condition that has this operation. When it passes, the code goes on
    /// after it.
    pub fn end_of_condition(&self, index: usize) -> Option<usize> {
        let condition = self.conditions.iter().find(|range| range.contains(&index))?;
        Some(condition.end - 1)
    }
}

/// Find candidate moves and the address operations needed by the later passes in one scan.
pub fn optimize_ownership(function: &mut Function, kept: &Kept) {
    let mut can_take = vec![true; function.slots as usize];
    for slot in &kept.variables {
        can_take[slot.0 as usize] = false;
    }
    let mut addresses = None;
    let mut mark_address = |slot: Slot, can_take: &mut [bool]| {
        can_take[slot.0 as usize] = false;
        addresses.get_or_insert_with(|| Slots::new(function.slots)).insert(slot);
    };
    for &slot in &function.address_params {
        mark_address(slot, &mut can_take);
    }
    let mut variables = Vec::new();
    let mut places = 0;
    for op in &function.code {
        match op {
            Op::Copy { from, .. } if std::mem::take(&mut can_take[from.0 as usize]) => {
                variables.push(*from);
            }
            _ if op.fills_address() => {
                if matches!(op, Op::ItemAddress { is_list: true, .. } | Op::FieldAddress { .. }) {
                    places += 1;
                }
                mark_address(op.fills().expect("an address has a destination"), &mut can_take);
            }
            _ => {}
        }
    }
    take_variables(function, kept, &variables, addresses.is_some());
    take_fields(function, kept);
    if let Some(addresses) = addresses {
        drop_after_last_use(function, kept, &addresses);
    }
    if places >= 2 {
        reuse_addresses(function);
    }
}

fn take_variables(function: &mut Function, kept: &Kept, variables: &[Slot], has_addresses: bool) {
    for group in variables.chunks(u64::BITS as usize) {
        for index in last_copies(function, group, has_addresses) {
            // The last use can also be a copy of a borrowed part, which has no reference to take.
            if let Op::Copy { to, from } = function.code[index]
                && group.contains(&from)
                && !kept.is_condition(index)
            {
                function.code[index] = Op::Take { to, from };
            }
        }
    }
}

pub fn variable_bits(function: &Function, variables: &[Slot]) -> Vec<u64> {
    let mut members = vec![0; function.slots as usize];
    for (bit, slot) in variables.iter().enumerate() {
        members[slot.0 as usize] = 1 << bit;
    }
    members
}

/// A use of an address or a borrowed value also uses the variable that it comes from.
pub fn include_borrows(function: &Function, members: &mut [u64]) {
    for op in function.code.iter().filter(|op| op.fills_address()) {
        let to = op.fills().expect("an address has a destination");
        members[to.0 as usize] |= used_by(op, members);
    }
}

/// The copies of these variables with no use after them.
fn last_copies(function: &Function, variables: &[Slot], has_addresses: bool) -> Vec<usize> {
    let mut members = variable_bits(function, variables);
    if has_addresses {
        include_borrows(function, &mut members);
    }
    find_backwards(function, |op| {
        let uses = used_by(op, &members);
        if let Op::Drop { .. } = op {
            return Effect { ends: uses, ..Effect::default() };
        }
        // A new value ends the old one, but a new address says nothing about it.
        let filled = op.fills().filter(|_| !op.fills_address());
        let ends = filled.map_or(0, |to| members[to.0 as usize]);
        Effect { ends, uses, is_wanted: matches!(op, Op::Copy { .. }), ..Effect::default() }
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
        last_reads.extend(find_backwards(function, |op| tracked.effect(op)));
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

    fn effect(&self, op: &Op) -> Effect {
        match op {
            Op::Drop { slot } => Effect { ends: self.members(*slot), ..Effect::default() },
            // To know a place is no use of its value.
            Op::AddressOf { to, .. } | Op::FieldAddress { to, .. }
                if self.role(*to) != Role::Other =>
            {
                Effect::default()
            }
            Op::Store { address, value } if self.role(*address) == Role::FieldAddress => Effect {
                ends: self.members(*address),
                uses: self.members(*value),
                ..Effect::default()
            },
            Op::Take { to, from }
                if self.role(*from) == Role::Record && self.role(*to) == Role::Record =>
            {
                let (old, new) = (self.members(*from), self.members(*to));
                Effect { ends: old | new, moves: Some((old, new)), ..Effect::default() }
            }
            _ => {
                let filled = op.fills().filter(|to| self.role(*to) == Role::Record);
                let is_wanted =
                    matches!(op, Op::Field { record, .. } if self.role(*record) == Role::Record);
                let ends = filled.map_or(0, |to| self.members(to));
                Effect { ends, uses: self.uses(op), is_wanted, ..Effect::default() }
            }
        }
    }
}

/// Every member that the operation uses.
pub fn used_by(op: &Op, members: &[u64]) -> u64 {
    let mut set = 0;
    op.visit_uses(|slot| set |= members[slot.0 as usize]);
    set
}

/// What an operation does to the set of what the code after it uses.
#[derive(Default)]
struct Effect {
    ends: u64,
    uses: u64,
    /// The members of a record that moves, in its old and its new slot.
    moves: Option<(u64, u64)>,
    /// Whether to find this operation when it is the last use of a member.
    is_wanted: bool,
}

impl Effect {
    /// Record a last use, then step back over this operation.
    fn step(&self, index: usize, after: u64, found: &mut Vec<usize>) -> u64 {
        if self.is_wanted && self.uses & !after != 0 {
            found.push(index);
        }
        let moved = self
            .moves
            .map_or(0, |(old, new)| (after & new) >> new.trailing_zeros() << old.trailing_zeros());
        after & !self.ends | self.uses | moved
    }
}

/// The parts of a function that change the set.
enum Step {
    Effect(usize, Effect),
    Label(Label),
    Jump { target: Option<Label>, falls_through: bool },
}

/// The steps in the order of the code, and whether it has a loop.
fn steps(function: &Function, effect: impl Fn(&Op) -> Effect) -> (Vec<Step>, bool) {
    let mut steps = Vec::with_capacity(function.code.len());
    let mut is_known = vec![false; function.labels as usize];
    let mut has_loop = false;
    for (index, op) in function.code.iter().enumerate() {
        if let Op::Label(label) = op {
            is_known[label.0 as usize] = true;
            steps.push(Step::Label(*label));
            continue;
        }
        let effect = effect(op);
        if effect.ends | effect.uses != 0 {
            steps.push(Step::Effect(index, effect));
        }
        let (target, falls_through) = (op.target(), op.falls_through());
        if target.is_some() || !falls_through {
            has_loop |= target.is_some_and(|label| is_known[label.0 as usize]);
            steps.push(Step::Jump { target, falls_through });
        }
    }
    (steps, has_loop)
}

/// Without jump targets we need neither a step list nor another pass.
fn straight_line(code: &[Op], effect: impl Fn(&Op) -> Effect) -> Vec<usize> {
    let mut found = Vec::new();
    let mut used = 0;
    for (index, op) in code.iter().enumerate().rev() {
        let after = if op.falls_through() { used } else { 0 };
        used = effect(op).step(index, after, &mut found);
    }
    found
}

/// The wanted operations that are the last use of a member.
fn find_backwards(function: &Function, effect: impl Fn(&Op) -> Effect) -> Vec<usize> {
    if function.labels == 0 {
        return straight_line(&function.code, effect);
    }
    let (steps, has_loop) = steps(function, effect);
    let mut at_label = vec![0; function.labels as usize];
    loop {
        let mut found = Vec::new();
        let mut is_stable = true;
        let mut used = 0;
        for step in steps.iter().rev() {
            match step {
                Step::Effect(index, effect) => {
                    used = effect.step(*index, used, &mut found);
                }
                Step::Label(label) => {
                    is_stable &= at_label[label.0 as usize] == used;
                    at_label[label.0 as usize] = used;
                }
                Step::Jump { target, falls_through } => {
                    let there = target.map_or(0, |label| at_label[label.0 as usize]);
                    used = if *falls_through { used | there } else { there };
                }
            }
        }
        // A jump back can add a use to the code before it, so a loop needs another round.
        if is_stable || !has_loop {
            return found;
        }
    }
}
