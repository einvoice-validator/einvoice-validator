//! A keyed hash for the tables whose keys come from documents: names, namespace names,
//! IDs, text.
//!
//! Such keys are chosen by whoever wrote the document, so a table must not let them
//! collide at will: with a hash anyone can compute, a document of a few thousand names
//! made to fall into the same bucket would make each insertion scan all the others. The
//! standard library's `RandomState` prevents that with `SipHash-1-3` under random keys,
//! which costs more than the rest of the lookup for the short keys of a document.
//!
//! [`KeyedState`] keeps two random keys (taken from `RandomState`, so from the same
//! source of randomness) and replaces `SipHash` by multiplications: each step multiplies
//! two 64-bit words, the XOR of the input with the hash so far, which starts as the
//! first key, and the XOR of the input with the second key, then folds the 128-bit
//! product into 64 bits, the XOR of its halves. Without the keys, the values of a
//! document cannot be chosen to collide, short of guessing a key. This is not a
//! cryptographic hash, as `SipHash` is not one in this use either: it is meant for hash
//! tables, whose hashes are never shown.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::{BuildHasher, Hasher, RandomState};

/// A `HashMap` whose keys come from documents, hashed with random keys.
pub type KeyedMap<K, V> = HashMap<K, V, KeyedState>;

/// A `HashSet` whose values come from documents, hashed with random keys.
pub type KeyedSet<T> = HashSet<T, KeyedState>;

/// Builds the [`KeyedHasher`]s of one table, all with the same two random keys; each
/// [`KeyedState::new`] has new ones, as each `RandomState::new` of the standard library.
#[derive(Clone)]
pub struct KeyedState {
    k0: u64,
    k1: u64,
}

impl KeyedState {
    /// A state with new random keys.
    #[must_use]
    pub fn new() -> Self {
        let random = RandomState::new();
        Self {
            k0: random.hash_one(0x243f_6a88_85a3_08d3_u64),
            k1: random.hash_one(0x1319_8a2e_0370_7344_u64),
        }
    }
}

impl Default for KeyedState {
    fn default() -> Self {
        Self::new()
    }
}

/// The keys are not shown.
impl fmt::Debug for KeyedState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyedState").finish_non_exhaustive()
    }
}

impl BuildHasher for KeyedState {
    type Hasher = KeyedHasher;

    fn build_hasher(&self) -> KeyedHasher {
        KeyedHasher {
            acc: self.k0,
            k1: self.k1,
        }
    }
}

/// The hasher of a [`KeyedState`].
#[derive(Clone)]
pub struct KeyedHasher {
    /// The hash of what was written so far, the first key before anything is.
    acc: u64,
    /// The second key, never the same as the hash so far: its XOR with a word that also
    /// holds the hash would let them cancel.
    k1: u64,
}

/// The keys are not shown.
impl fmt::Debug for KeyedHasher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyedHasher").finish_non_exhaustive()
    }
}

/// The product of `a` and `b` folded into the XOR of its two 64-bit halves: every bit of
/// the result depends on every bit of both.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the low half of the product, then the high half"
)]
const fn fold(a: u64, b: u64) -> u64 {
    let product = (a as u128).wrapping_mul(b as u128);
    (product as u64) ^ ((product >> 64) as u64)
}

/// The little-endian word of the first 8 bytes of `bytes`, which has at least 8.
fn first_word(bytes: &[u8]) -> u64 {
    bytes
        .first_chunk::<8>()
        .map_or(0, |w| u64::from_le_bytes(*w))
}

/// The little-endian word of the last 8 bytes of `bytes`, which has at least 8.
fn last_word(bytes: &[u8]) -> u64 {
    bytes
        .last_chunk::<8>()
        .map_or(0, |w| u64::from_le_bytes(*w))
}

/// Two words that together stand for `bytes`, at most 16 of them: two inputs of
/// different contents and the same length give different words. The words of inputs of
/// different lengths can be the same, as the reads overlap: the caller mixes the length
/// in.
fn tail_words(bytes: &[u8]) -> (u64, u64) {
    let len = bytes.len();
    if len >= 8 {
        // The first and the last 8 bytes, which overlap below 16.
        (first_word(bytes), last_word(bytes))
    } else if len >= 4 {
        let first = bytes
            .first_chunk::<4>()
            .map_or(0, |w| u32::from_le_bytes(*w));
        let last = bytes
            .last_chunk::<4>()
            .map_or(0, |w| u32::from_le_bytes(*w));
        (u64::from(first), u64::from(last))
    } else if let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) {
        // 1 to 3 bytes: the first, the middle and the last are all of them.
        let middle = bytes.get(len / 2).copied().unwrap_or(0);
        (u64::from(first), (u64::from(last) << 8) | u64::from(middle))
    } else {
        (0, 0)
    }
}

impl Hasher for KeyedHasher {
    fn write(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        while let Some((chunk, tail)) = rest.split_at_checked(16)
            && !tail.is_empty()
        {
            self.acc = fold(first_word(chunk) ^ self.acc, last_word(chunk) ^ self.k1);
            rest = tail;
        }
        let (a, b) = tail_words(rest);
        // The length turns the hash so far, which nobody knows: two inputs whose words
        // are the same, one being the other with bytes added, get words XORed with two
        // values whose difference nobody knows either.
        let turn = u32::try_from(bytes.len() % 64).unwrap_or(0);
        self.acc = fold(a ^ self.acc.rotate_right(turn), b ^ self.k1);
    }

    fn write_u8(&mut self, n: u8) {
        self.write_u64(u64::from(n));
    }

    fn write_u16(&mut self, n: u16) {
        self.write_u64(u64::from(n));
    }

    fn write_u32(&mut self, n: u32) {
        self.write_u64(u64::from(n));
    }

    fn write_u64(&mut self, n: u64) {
        self.acc = fold(n ^ self.acc, self.k1);
    }

    fn write_usize(&mut self, n: usize) {
        self.write_u64(u64::try_from(n).unwrap_or(u64::MAX));
    }

    fn finish(&self) -> u64 {
        self.acc
    }
}

#[cfg(test)]
mod tests {
    use std::hash::{BuildHasher, Hasher};

    use super::*;

    fn hash(state: &KeyedState, bytes: &[u8]) -> u64 {
        let mut hasher = state.build_hasher();
        hasher.write(bytes);
        hasher.finish()
    }

    /// Every prefix of a text of every length up to 64 bytes, and every one-byte change
    /// of each, has its own hash: no two of these few thousand inputs collide.
    #[test]
    fn short_inputs_do_not_collide() {
        let state = KeyedState::new();
        let text: Vec<u8> = (0..64_u8)
            .map(|i| i.wrapping_mul(37).wrapping_add(11))
            .collect();
        let mut seen = std::collections::HashMap::new();
        for len in 0..=text.len() {
            let prefix = &text[..len];
            for changed in std::iter::once(None).chain((0..len).map(Some)) {
                let mut input = prefix.to_vec();
                if let Some(at) = changed {
                    input[at] ^= 0x80;
                }
                let h = hash(&state, &input);
                if let Some(other) = seen.insert(h, input.clone()) {
                    assert_eq!(other, input, "{h:#x}");
                }
            }
        }
        // A byte of zeros added at the end, or one more zero byte: still distinct.
        assert_ne!(hash(&state, b""), hash(&state, b"\0"));
        assert_ne!(hash(&state, b"\0"), hash(&state, b"\0\0"));
        assert_ne!(hash(&state, &[0; 8]), hash(&state, &[0; 9]));
        assert_ne!(hash(&state, &[0; 16]), hash(&state, &[0; 17]));
    }

    /// Numbers, written first or after text, and inputs whose words are the same at two
    /// lengths (`ab` and `abb` both give the first byte and `b` twice) have their own
    /// hashes.
    #[test]
    fn numbers_and_overlapping_words_do_not_collide() {
        let state = KeyedState::new();
        let mut seen = std::collections::HashSet::new();
        for n in 0..4096_u64 {
            assert!(seen.insert(state.hash_one(n)), "{n}");
            assert!(seen.insert(state.hash_one(("e", n))), "e {n}");
        }
        assert_ne!(hash(&state, b"ab"), hash(&state, b"abb"));
        // A byte repeated: the same words at every length of the same read.
        for (short, long) in [(4, 5), (5, 7), (8, 9), (9, 16)] {
            assert_ne!(hash(&state, &vec![7; short]), hash(&state, &vec![7; long]));
        }
    }

    /// Two states have different keys, so different hashes; the hashers of one state
    /// agree, as a table needs.
    #[test]
    fn each_state_has_its_own_keys() {
        let (a, b) = (KeyedState::new(), KeyedState::new());
        assert_eq!(a.hash_one("ram:ID"), a.hash_one("ram:ID"));
        assert_eq!(a.clone().hash_one("ram:ID"), a.hash_one("ram:ID"));
        assert_ne!(a.hash_one("ram:ID"), b.hash_one("ram:ID"));
        assert_eq!(format!("{a:?}"), "KeyedState { .. }");
    }

    /// The low bits, which choose the bucket, spread: the 4096 names `e0` to `e4095`
    /// fill nearly all of 4096 buckets, as random values would (about 63 %).
    #[test]
    fn low_bits_spread() {
        let state = KeyedState::new();
        let mut buckets = vec![false; 4096];
        for i in 0..4096 {
            buckets[usize::try_from(state.hash_one(format!("e{i}")) % 4096).unwrap()] = true;
        }
        let filled = buckets.iter().filter(|&&b| b).count();
        assert!((2400..2800).contains(&filled), "{filled}");
    }
}
