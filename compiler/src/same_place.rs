//! Finds the address of a list item or a field once for several writes, as in `p[i].x += a; p[i].y += b;`.
//!
//! `Op::ItemAddress` and `Op::FieldAddress` make sure that the list or the struct has one reference. In
//! code without a jump, a second address of the same place is the first one, as long as no operation
//! between them can copy, move or replace a list or a struct on the way to the place.

use crate::ir::{Function, Op, Operands, Slot, Slots};

pub fn reuse_addresses(function: &mut Function) {
    let finds_place = |op: &&Op| matches!(op, Op::ItemAddress { .. } | Op::FieldAddress { .. });
    if function.code.iter().filter(finds_place).nth(1).is_none() {
        return;
    }
    let mut known = Known::new(function);
    for position in 0..function.code.len() {
        known.pass(&mut function.code, position);
    }
}

/// The value of an index.
#[derive(Clone, Copy, PartialEq)]
enum Index {
    Variable(Slot),
    Word(u64),
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Variable(Slot),
    Field(u32),
    Item(Index),
}

/// A place whose address is in a slot.
struct Place {
    parent: Option<Slot>,
    step: Step,
    address: Slot,
}

struct Known {
    places: Vec<Place>,
    /// Slots with the same address as a slot in `places`.
    same: Vec<(Slot, Slot)>,
    /// Variables that change through an address, and slots with an address or a borrowed value.
    /// A reference to such a value can be a second one to a list or a struct in `places`.
    shared: Slots,
}

impl Known {
    fn new(function: &Function) -> Self {
        let mut shared = Slots::new(function.slots);
        for op in &function.code {
            if let Op::AddressOf { slot, .. } = op {
                shared.insert(*slot);
            }
            if op.fills_address() {
                op.fills().into_iter().for_each(|slot| shared.insert(slot));
            }
        }
        function.address_params.iter().for_each(|slot| shared.insert(*slot));
        Self { places: Vec::new(), same: Vec::new(), shared }
    }

    fn clear(&mut self) {
        self.places.clear();
        self.same.clear();
    }

    fn pass(&mut self, code: &mut [Op], position: usize) {
        let op = &code[position];
        if let Some(filled) = op.fills() {
            self.forget_index(filled);
        }
        match *op {
            Op::AddressOf { to, slot } => {
                self.find_or_add(to, None, Step::Variable(slot));
            }
            Op::FieldAddress { to, record, index } => {
                let record = self.first(record);
                if let Some(from) = self.find_or_add(to, Some(record), Step::Field(index)) {
                    code[position] = Op::CopyAddress { to, from };
                }
            }
            Op::ItemAddress { to, is_list: true, collection, index, .. } => {
                let Some((value, filled_at)) = self.index(&code[..position], index) else {
                    return;
                };
                let list = self.first(collection);
                if let Some(from) = self.find_or_add(to, Some(list), Step::Item(value)) {
                    // Nothing takes the index now, so nothing may fill its slot.
                    code[filled_at] = Op::CopyAddress { to, from };
                    code[position] = Op::CopyAddress { to, from };
                }
            }
            Op::Store { address, .. } => self.forget_parts(address),
            Op::Copy { to, from } | Op::Move { to, from } | Op::Take { to, from }
                if self.is_separate(from, to) => {}
            Op::Field { to, record, .. } if self.is_separate(record, to) => {}
            Op::Drop { slot } if !self.shared.contains(slot) => {}
            Op::Binary { to, operands: Operands::Ints | Operands::Floats, .. }
            | Op::Constant { to, .. }
            | Op::Word { to, .. }
            | Op::Length { to, .. }
                if !self.shared.contains(to) => {}
            Op::Peek { .. }
            | Op::PeekField { .. }
            | Op::PeekComputed { .. }
            | Op::Item { is_peek: true, .. } => {}
            _ => self.clear(),
        }
    }

    /// The index in this slot at the end of the code, and the operation that filled the slot.
    fn index(&self, code: &[Op], slot: Slot) -> Option<(Index, usize)> {
        let filled_at = code.iter().rposition(|op| op.fills() == Some(slot))?;
        let after = &code[filled_at + 1..];
        let index = match code[filled_at] {
            Op::Word { word, .. } => Index::Word(word),
            Op::Copy { from, .. } if !self.shared.contains(from) => {
                let changes = |op: &Op| op.fills() == Some(from) || matches!(op, Op::Label(_));
                if after.iter().any(changes) {
                    return None;
                }
                Index::Variable(from)
            }
            _ => return None,
        };
        Some((index, filled_at))
    }

    fn is_separate(&self, from: Slot, to: Slot) -> bool {
        !self.shared.contains(from) && !self.shared.contains(to)
    }

    fn first(&self, address: Slot) -> Slot {
        self.same.iter().find(|(slot, _)| *slot == address).map_or(address, |(_, first)| *first)
    }

    /// The slot that has the address of this place. Without one, `address` is the first.
    fn find_or_add(&mut self, address: Slot, parent: Option<Slot>, step: Step) -> Option<Slot> {
        let same = |place: &&Place| place.parent == parent && place.step == step;
        let found = self.places.iter().find(same).map(|place| place.address);
        match found {
            Some(first) => {
                self.same.push((address, first));
            }
            None => self.places.push(Place { parent, step, address }),
        }
        found
    }

    /// A slot gets a new value, so an index from it is another one.
    fn forget_index(&mut self, filled: Slot) {
        let old = Step::Item(Index::Variable(filled));
        self.forget(|place| place.step == old);
    }

    /// The value at this address is replaced, so the places inside it are gone. Two indexes can be
    /// equal, so this is about each place that has the same kind of step.
    fn forget_parts(&mut self, address: Slot) {
        let address = self.first(address);
        let Some(place) = self.places.iter().find(|place| place.address == address) else {
            return self.clear();
        };
        let step = place.step;
        let replaced: Vec<_> = self
            .places
            .iter()
            .filter(|place| match (step, place.step) {
                (Step::Field(stored), Step::Field(index)) => stored == index,
                (Step::Item(_), Step::Item(_)) => true,
                (Step::Variable(stored), Step::Variable(slot)) => stored == slot,
                _ => false,
            })
            .map(|place| place.address)
            .collect();
        self.forget(|place| place.parent.is_some_and(|parent| replaced.contains(&parent)));
    }

    /// Removes these places and everything inside them. A place comes after its parent.
    fn forget(&mut self, is_old: impl Fn(&Place) -> bool) {
        let mut old = Vec::new();
        self.places.retain(|place| {
            let is_old = is_old(place) || place.parent.is_some_and(|parent| old.contains(&parent));
            if is_old {
                old.push(place.address);
            }
            !is_old
        });
    }
}
