//! The table behind `Map` and `Set`. It keeps the order of insertion.

use crate::value::Value;
use hashbrown::HashTable;
use std::hash::{BuildHasher, RandomState};
use std::mem::replace;

/// A removed entry leaves a hole, so the others keep their positions and a removal does not move
/// them.
#[derive(Clone)]
pub struct Ordered<V> {
    entries: Vec<Option<Entry<V>>>,
    /// The positions of the entries by the hash of their keys.
    positions: HashTable<usize>,
    /// The keys come from users of a program, so the hash must not be known to them.
    hasher: RandomState,
}

#[derive(Clone)]
struct Entry<V> {
    hash: u64,
    key: Value,
    value: V,
}

impl<V> Default for Ordered<V> {
    fn default() -> Self {
        Self::from_iter([])
    }
}

/// Fewer holes than this are not worth the work.
const MIN_HOLES: usize = 16;

impl<V> Ordered<V> {
    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Value, &V)> {
        self.entries.iter().flatten().map(|entry| (&entry.key, &entry.value))
    }

    pub fn keys(&self) -> impl Iterator<Item = &Value> {
        self.iter().map(|(key, _)| key)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, value)| value)
    }

    pub fn get(&self, key: &Value) -> Option<&V> {
        let position = self.position(self.hasher.hash_one(key), key)?;
        self.entries[position].as_ref().map(|entry| &entry.value)
    }

    pub fn contains_key(&self, key: &Value) -> bool {
        self.position(self.hasher.hash_one(key), key).is_some()
    }

    fn position(&self, hash: u64, key: &Value) -> Option<usize> {
        self.positions.find(hash, |position| is_at(&self.entries, *position, key)).copied()
    }

    /// Gives the old value. An old key keeps its place in the order.
    pub fn insert(&mut self, key: Value, value: V) -> Option<V> {
        let hash = self.hasher.hash_one(&key);
        match self.position(hash, &key) {
            Some(position) => Some(replace(self.value_at(position), value)),
            None => {
                self.append(Entry { hash, key, value });
                None
            }
        }
    }

    /// The value of the key, which is `value` when the key is new.
    pub fn get_or_insert(&mut self, key: Value, value: V) -> &mut V {
        let hash = self.hasher.hash_one(&key);
        let position = match self.position(hash, &key) {
            Some(position) => position,
            None => self.append(Entry { hash, key, value }),
        };
        self.value_at(position)
    }

    fn value_at(&mut self, position: usize) -> &mut V {
        &mut self.entries[position].as_mut().expect("a position is not a hole").value
    }

    fn append(&mut self, entry: Entry<V>) -> usize {
        let position = self.entries.len();
        let entries = &self.entries;
        self.positions.insert_unique(entry.hash, position, |position| hash_at(entries, *position));
        self.entries.push(Some(entry));
        position
    }

    pub fn remove(&mut self, key: &Value) -> Option<V> {
        let hash = self.hasher.hash_one(key);
        let entries = &self.entries;
        let found = self.positions.find_entry(hash, |position| is_at(entries, *position, key));
        let (position, _) = found.ok()?.remove();
        let entry = self.entries[position].take();
        while let Some(None) = self.entries.last() {
            self.entries.pop();
        }
        // This work is not more than that of the removals which made the holes.
        let holes = self.entries.len() - self.positions.len();
        if holes >= MIN_HOLES && holes > self.positions.len() {
            self.close_holes();
        }
        entry.map(|entry| entry.value)
    }

    fn close_holes(&mut self) {
        self.entries.retain(Option::is_some);
        self.positions.clear();
        let entries = &self.entries;
        for position in 0..entries.len() {
            let hash = hash_at(entries, position);
            self.positions.insert_unique(hash, position, |position| hash_at(entries, *position));
        }
    }
}

fn is_at<V>(entries: &[Option<Entry<V>>], position: usize, key: &Value) -> bool {
    entries[position].as_ref().is_some_and(|entry| entry.key == *key)
}

fn hash_at<V>(entries: &[Option<Entry<V>>], position: usize) -> u64 {
    entries[position].as_ref().expect("a position is not a hole").hash
}

impl<V> FromIterator<(Value, V)> for Ordered<V> {
    fn from_iter<I: IntoIterator<Item = (Value, V)>>(items: I) -> Self {
        let items = items.into_iter();
        let count = items.size_hint().0;
        let mut table = Self {
            entries: Vec::with_capacity(count),
            positions: HashTable::with_capacity(count),
            hasher: RandomState::new(),
        };
        for (key, value) in items {
            table.insert(key, value);
        }
        table
    }
}

/// The order does not count.
impl<V: PartialEq> PartialEq for Ordered<V> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().all(|(key, value)| other.get(key) == Some(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compares each step with a list of pairs, which is slow and simple.
    #[test]
    fn keeps_the_order_through_removals() {
        let mut table = Ordered::default();
        let mut model: Vec<(i64, i64)> = Vec::new();
        let mut state = 7_u64;
        for step in 0..20_000 {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let key = (state >> 33) as i64 % 200;
            let known = model.iter().position(|(other, _)| *other == key);
            // The table grows and shrinks in turns.
            let removes = (state >> 50) % 10 < if step / 1000 % 2 == 0 { 2 } else { 8 };
            let old = if removes {
                let old = known.map(|position| model.remove(position).1);
                assert_eq!(table.remove(&Value::int(key)).and_then(|v: Value| v.as_small()), old);
                old
            } else {
                let old = known.map(|position| replace(&mut model[position].1, step));
                if known.is_none() {
                    model.push((key, step));
                }
                let given: Option<Value> = table.insert(Value::int(key), Value::int(step));
                assert_eq!(given.and_then(|v| v.as_small()), old);
                old
            };
            assert_eq!(old.is_some(), known.is_some());
            let numbers = |(key, value): (&Value, &Value)| {
                (key.as_small().unwrap(), value.as_small().unwrap())
            };
            assert_eq!(table.iter().map(numbers).collect::<Vec<_>>(), model);
            assert_eq!(table.len(), model.len());
            assert!(table.entries.len() <= 2 * model.len() + MIN_HOLES);
        }
    }
}
