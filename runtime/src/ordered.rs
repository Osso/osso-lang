//! The table behind `Map` and `Set`. It keeps the order of insertion.

use crate::value::Value;
use std::hash::{BuildHasher, RandomState};
use std::mem::replace;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A removed entry leaves a hole, so the others keep their positions and a removal does not move
/// them.
pub struct Ordered<V> {
    entries: Vec<Option<Entry<V>>>,
    /// The positions of the entries by the hash of their keys.
    index: Index,
    /// The keys come from users of a program, so the hash must not be known to them.
    hasher: RandomState,
    /// The position of the last key that was found or added. Programs often read an entry and then
    /// write it, and the second search needs no hash. It can be out of date: each use compares keys.
    last: AtomicUsize,
}

impl<V: Clone> Clone for Ordered<V> {
    fn clone(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            index: self.index.clone(),
            hasher: self.hasher.clone(),
            last: AtomicUsize::new(self.last.load(Ordering::Relaxed)),
        }
    }
}

#[derive(Clone)]
struct Entry<V> {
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
        self.index.used
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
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
        let position = self.position(key).ok()?;
        self.entries[position].as_ref().map(|entry| &entry.value)
    }

    pub fn contains_key(&self, key: &Value) -> bool {
        self.position(key).is_ok()
    }

    /// The position of the key, or its hash when it is new.
    fn position(&self, key: &Value) -> Result<usize, u32> {
        let last = self.last.load(Ordering::Relaxed);
        if last < self.entries.len() && is_at(&self.entries, last, key) {
            return Ok(last);
        }
        let hash = self.hash(key);
        let position = self.index.find(hash, |position| is_at(&self.entries, position, key));
        let position = position.ok_or(hash)?;
        self.last.store(position, Ordering::Relaxed);
        Ok(position)
    }

    fn hash(&self, key: &Value) -> u32 {
        self.hasher.hash_one(key) as u32
    }

    /// Gives the old value. An old key keeps its place in the order.
    pub fn insert(&mut self, key: Value, value: V) -> Option<V> {
        match self.position(&key) {
            Ok(position) => Some(replace(self.value_at(position), value)),
            Err(hash) => {
                self.append(hash, Entry { key, value });
                None
            }
        }
    }

    /// The value of the key, which is `value` when the key is new.
    pub fn get_or_insert(&mut self, key: Value, value: V) -> &mut V {
        let position = match self.position(&key) {
            Ok(position) => position,
            Err(hash) => self.append(hash, Entry { key, value }),
        };
        self.value_at(position)
    }

    fn value_at(&mut self, position: usize) -> &mut V {
        &mut self.entries[position].as_mut().expect("a position is not a hole").value
    }

    fn append(&mut self, hash: u32, entry: Entry<V>) -> usize {
        let position = self.entries.len();
        self.index.insert(hash, position);
        self.entries.push(Some(entry));
        *self.last.get_mut() = position;
        position
    }

    pub fn remove(&mut self, key: &Value) -> Option<V> {
        let position = self.position(key).ok()?;
        self.index.remove(self.hash(key), position);
        let entry = self.entries[position].take();
        while let Some(None) = self.entries.last() {
            self.entries.pop();
        }
        // This work is not more than that of the removals which made the holes.
        let holes = self.entries.len() - self.len();
        if holes >= MIN_HOLES && holes > self.len() {
            self.close_holes();
        }
        entry.map(|entry| entry.value)
    }

    fn close_holes(&mut self) {
        self.entries.retain(Option::is_some);
        self.index = Index::with_capacity(self.len());
        for (position, entry) in self.entries.iter().flatten().enumerate() {
            self.index.insert(self.hasher.hash_one(&entry.key) as u32, position);
        }
    }
}

fn is_at<V>(entries: &[Option<Entry<V>>], position: usize, key: &Value) -> bool {
    entries[position].as_ref().is_some_and(|entry| entry.key == *key)
}

/// A hash table of positions. Each word has the hash of a key in its upper half and the position
/// plus 1 in its lower half; 0 is free. A key is in the first free word from the place that its hash
/// gives, so a search reads one place in memory here and then one entry.
#[derive(Clone, Default)]
struct Index {
    /// None, or a power of two.
    words: Vec<u64>,
    used: usize,
}

impl Index {
    const MIN_WORDS: usize = 8;

    fn with_capacity(count: usize) -> Self {
        let words = if count == 0 { 0 } else { Self::words_for(count) };
        Self { words: vec![0; words], used: 0 }
    }

    /// At most three of four words are used, so that a search ends soon.
    fn words_for(count: usize) -> usize {
        (count * 4).div_ceil(3).next_power_of_two().max(Self::MIN_WORDS)
    }

    /// The place of a word after `steps` from the place of its hash.
    fn place(&self, start: usize, steps: usize) -> usize {
        (start + steps) & (self.words.len() - 1)
    }

    /// The place of the first word that is free or fits.
    fn search(&self, hash: u32, fits: impl Fn(u64) -> bool) -> usize {
        (0..self.words.len())
            .map(|steps| self.place(hash as usize, steps))
            .find(|place| self.words[*place] == 0 || fits(self.words[*place]))
            .expect("some words are always free")
    }

    fn find(&self, hash: u32, is_key: impl Fn(usize) -> bool) -> Option<usize> {
        if self.words.is_empty() {
            return None;
        }
        let fits = |word| hash_of(word) == hash && is_key(position_of(word));
        let word = self.words[self.search(hash, fits)];
        (word != 0).then(|| position_of(word))
    }

    fn insert(&mut self, hash: u32, position: usize) {
        if Self::words_for(self.used + 1) > self.words.len() {
            let words = Self::words_for(self.used + 1);
            for word in replace(&mut self.words, vec![0; words]) {
                if word != 0 {
                    self.add(word);
                }
            }
        }
        let number = u32::try_from(position + 1).expect("a map has fewer than 2^32 entries");
        self.add(u64::from(hash) << 32 | u64::from(number));
        self.used += 1;
    }

    fn add(&mut self, word: u64) {
        let place = self.search(hash_of(word), |_| false);
        self.words[place] = word;
    }

    /// Later words move back, so that no search ends at the new free word too early.
    fn remove(&mut self, hash: u32, position: usize) {
        let mut free = self.search(hash, |word| position_of(word) == position);
        let mut place = free;
        loop {
            place = self.place(place, 1);
            let word = self.words[place];
            if word == 0 {
                break;
            }
            let distance = |from: usize| place.wrapping_sub(from) & (self.words.len() - 1);
            if distance(hash_of(word) as usize) >= distance(free) {
                self.words[free] = word;
                free = place;
            }
        }
        self.words[free] = 0;
        self.used -= 1;
    }
}

fn hash_of(word: u64) -> u32 {
    (word >> 32) as u32
}

fn position_of(word: u64) -> usize {
    word as u32 as usize - 1
}

impl<V> FromIterator<(Value, V)> for Ordered<V> {
    fn from_iter<I: IntoIterator<Item = (Value, V)>>(items: I) -> Self {
        let items = items.into_iter();
        let count = items.size_hint().0;
        let mut table = Self {
            entries: Vec::with_capacity(count),
            index: Index::with_capacity(count),
            hasher: RandomState::new(),
            last: AtomicUsize::new(0),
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

    /// Few different hashes near the end of the table, so words are often far from their place.
    #[test]
    fn finds_positions_with_equal_hashes() {
        let mut index = Index::default();
        let mut model: Vec<(u32, usize)> = Vec::new();
        let mut state = 3_u64;
        for step in 0..5_000 {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let hash = u32::MAX - (state >> 40) as u32 % 6;
            if (state >> 50) % 10 < if step / 500 % 2 == 0 { 4 } else { 7 } && !model.is_empty() {
                let (hash, position) = model.swap_remove((state >> 33) as usize % model.len());
                index.remove(hash, position);
                assert_eq!(index.find(hash, |other| other == position), None);
            } else {
                index.insert(hash, step);
                model.push((hash, step));
            }
            assert_eq!(index.used, model.len());
            for (hash, position) in &model {
                assert_eq!(index.find(*hash, |other| other == *position), Some(*position));
            }
        }
    }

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
