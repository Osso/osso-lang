//! The stack of live slots and the runs of named variables shown in a dev panic.

use crate::ir::Slot;
use std::ops::{Deref, Range};

#[derive(Default)]
pub(super) struct Live {
    stack: Vec<Slot>,
    /// Named slots in declaration order. Temporaries do not have an index here.
    named: Vec<Slot>,
    visible: Vec<Range<u32>>,
    /// Slots below this depth have not changed since the last return path.
    shared: usize,
}

impl Deref for Live {
    type Target = [Slot];

    fn deref(&self) -> &[Slot] {
        &self.stack
    }
}

impl Live {
    pub fn shared_depth(&mut self, depth: usize) -> usize {
        std::mem::replace(&mut self.shared, depth).min(depth)
    }

    pub fn name(&mut self, slot: Slot) {
        self.named.push(slot);
    }

    pub fn snapshot(&self) -> Vec<Range<u32>> {
        self.visible.clone()
    }

    fn index(&self, slot: Slot) -> Option<u32> {
        if slot.0 > self.named.last()?.0 {
            return None;
        }
        self.named.binary_search_by_key(&slot.0, |s| s.0).ok().map(|index| index as u32)
    }

    pub fn push(&mut self, slot: Slot) {
        self.stack.push(slot);
        let Some(index) = self.index(slot) else { return };
        let next = self.visible.partition_point(|run| run.start < index);
        let mut run = index..index + 1;
        if self.visible.get(next).is_some_and(|right| right.start == run.end) {
            run.end = self.visible.remove(next).end;
        }
        if next > 0 && self.visible[next - 1].end == index {
            self.visible[next - 1].end = run.end;
        } else {
            self.visible.insert(next, run);
        }
    }

    pub fn extend(&mut self, slots: impl IntoIterator<Item = Slot>) {
        for slot in slots {
            self.push(slot);
        }
    }

    fn hide(&mut self, slot: Slot) {
        let Some(index) = self.index(slot) else { return };
        let at = self.visible.partition_point(|run| run.end <= index);
        let run = self.visible.remove(at);
        if index + 1 < run.end {
            self.visible.insert(at, index + 1..run.end);
        }
        if run.start < index {
            self.visible.insert(at, run.start..index);
        }
    }

    pub fn remove(&mut self, at: usize) -> Slot {
        self.shared = self.shared.min(at);
        let slot = self.stack.remove(at);
        self.hide(slot);
        slot
    }

    pub fn pop(&mut self) -> Option<Slot> {
        let slot = self.stack.pop()?;
        self.shared = self.shared.min(self.stack.len());
        self.hide(slot);
        Some(slot)
    }

    pub fn truncate(&mut self, depth: usize) {
        while self.len() > depth {
            self.pop();
        }
    }

    pub fn drain(&mut self, range: Range<usize>) -> Vec<Slot> {
        self.shared = self.shared.min(range.start);
        let slots: Vec<_> = self.stack.drain(range).collect();
        for &slot in &slots {
            self.hide(slot);
        }
        slots
    }
}
