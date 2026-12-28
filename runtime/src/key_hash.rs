//! The hash of the keys of a `Map` or `Set`.

use crate::value::{Data, Value};
use std::hash::{BuildHasher, RandomState};
use std::sync::LazyLock;

/// The keys come from users of a program, so the hash must not be known to them.
static SECRET: LazyLock<Secret> = LazyLock::new(|| {
    let others = RandomState::new();
    Secret { first: others.hash_one(1), second: others.hash_one(2), others }
});

struct Secret {
    first: u64,
    second: u64,
    /// For keys that are not a small int or a text.
    others: RandomState,
}

pub fn hash(key: &Value) -> u32 {
    let secret = &*SECRET;
    let hash = match key.data() {
        None => sip(secret.first, secret.second, &key.word().to_le_bytes()),
        Some(Data::Str(text)) => sip(secret.first, secret.second, text.as_bytes()),
        Some(_) => secret.others.hash_one(key),
    };
    hash as u32
}

/// SipHash-1-3 of the whole data. The hasher of the standard library gives the same number, but it
/// takes its data in parts, which costs more than the hash of a short key.
#[inline(always)]
fn sip(first: u64, second: u64, data: &[u8]) -> u64 {
    let mut state = [
        first ^ 0x736f_6d65_7073_6575,
        second ^ 0x646f_7261_6e64_6f6d,
        first ^ 0x6c79_6765_6e65_7261,
        second ^ 0x7465_6462_7974_6573,
    ];
    let (words, rest) = data.as_chunks::<8>();
    for word in words {
        add_word(&mut state, u64::from_le_bytes(*word));
    }
    let length = (data.len() as u64) << 56;
    add_word(&mut state, length | last_word(rest));
    state[2] ^= 0xff;
    for _ in 0..3 {
        turn(&mut state);
    }
    state[0] ^ state[1] ^ state[2] ^ state[3]
}

/// Fewer than 8 bytes as a number, in at most three reads.
#[inline(always)]
fn last_word(mut rest: &[u8]) -> u64 {
    let mut word = 0;
    let mut shift = 0;
    if let Some((four, after)) = rest.split_first_chunk() {
        word = u64::from(u32::from_le_bytes(*four));
        (shift, rest) = (32, after);
    }
    if let Some((two, after)) = rest.split_first_chunk() {
        word |= u64::from(u16::from_le_bytes(*two)) << shift;
        (shift, rest) = (shift + 16, after);
    }
    if let [one] = rest {
        word |= u64::from(*one) << shift;
    }
    word
}

#[inline(always)]
fn add_word(state: &mut [u64; 4], word: u64) {
    state[3] ^= word;
    turn(state);
    state[0] ^= word;
}

#[inline(always)]
fn turn([a, b, c, d]: &mut [u64; 4]) {
    *a = a.wrapping_add(*b);
    *b = b.rotate_left(13) ^ *a;
    *a = a.rotate_left(32);
    *c = c.wrapping_add(*d);
    *d = d.rotate_left(16) ^ *c;
    *a = a.wrapping_add(*d);
    *d = d.rotate_left(21) ^ *a;
    *c = c.wrapping_add(*b);
    *b = b.rotate_left(17) ^ *c;
    *c = c.rotate_left(32);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::{DefaultHasher, Hasher};

    /// The hasher of the standard library is SipHash-1-3 with two zeros as its secret.
    #[test]
    fn is_the_hash_of_the_standard_library() {
        let data: Vec<u8> = (0..40_u8).map(|number| number.wrapping_mul(37)).collect();
        for end in 0..=data.len() {
            let mut hasher = DefaultHasher::new();
            hasher.write(&data[..end]);
            assert_eq!(sip(0, 0, &data[..end]), hasher.finish(), "{end} bytes");
        }
    }
}
