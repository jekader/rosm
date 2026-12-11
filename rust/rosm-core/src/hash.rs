//! A cheap hasher for the integer ids and id tuples used as map keys.
//!
//! The standard `HashMap` hasher is SipHash, tuned for adversarial input: one
//! short integer key costs about 36 ns here. OSM ids are trusted, dense
//! integers, so a multiply-xor mix spreads them just as well at a third of the
//! cost (about 12 ns). The validator's per-primitive indexes are looked up
//! tens of millions of times per run, which makes this the difference between
//! a second of hashing and a fraction of it.
//!
//! The output is not cryptographic and must not be used for untrusted keys.

use std::hash::{BuildHasherDefault, Hasher};

/// A fast, non-cryptographic hasher for integer keys.
#[derive(Clone, Copy, Debug, Default)]
pub struct IdHasher(u64);

const MIX: u64 = 0x51_7c_c1_b7_27_22_0a_95;

impl IdHasher {
    fn add(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(MIX);
    }
}

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.add(u64::from_le_bytes(word));
        }
    }

    fn write_u8(&mut self, value: u8) {
        self.add(value as u64);
    }

    fn write_u32(&mut self, value: u32) {
        self.add(value as u64);
    }

    fn write_u64(&mut self, value: u64) {
        self.add(value);
    }

    fn write_usize(&mut self, value: usize) {
        self.add(value as u64);
    }

    fn write_i64(&mut self, value: i64) {
        self.add(value as u64);
    }
}

/// `HashMap` with [`IdHasher`] for integer keys.
pub type IdMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<IdHasher>>;
/// `HashSet` with [`IdHasher`] for integer keys.
pub type IdSet<K> = std::collections::HashSet<K, BuildHasherDefault<IdHasher>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_map_behaves_like_a_hash_map() {
        let mut map: IdMap<i64, &str> = IdMap::default();
        for key in [-5i64, 0, 1, 1 << 40] {
            map.insert(key, "x");
        }
        assert_eq!(map.get(&(1 << 40)), Some(&"x"));
        assert_eq!(map.get(&2), None);
        assert_eq!(map.len(), 4);
        let set: IdSet<(u8, i64)> = [(0u8, 1i64), (1, 1)].into_iter().collect();
        assert!(set.contains(&(1, 1)));
        assert!(!set.contains(&(2, 1)));
    }
}
