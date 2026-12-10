//! A persistent ordered map tuned for the data set.
//!
//! `PMap` keeps the entries packed in sorted leaf vectors and indexes the
//! leaves by their largest key in an `im::OrdMap`. Cloning is O(1) (the index
//! root and the leaves are shared), a lookup is one index lookup plus a binary
//! search inside one leaf, and building from already sorted entries is O(n):
//! the leaves are filled directly instead of inserting every entry into a
//! B-tree.
//!
//! This is the map behind [`crate::model::DataSet`]'s node, way and relation
//! tables. It exposes the subset of the ordered-map interface the model and
//! its readers/writers use.

use std::fmt;
use std::sync::Arc;

use im::OrdMap;

/// Entries per leaf. Large enough that the index stays small (about 1,400
/// leaves for the 357k-node extract) and a lookup touches one leaf, small
/// enough that copy-on-write of one leaf on an edit stays cheap.
const LEAF: usize = 256;
/// A leaf is split when it grows past this, and is never merged while it holds
/// at least this many entries.
const SPLIT: usize = LEAF + 1;

type Leaf<K, V> = Vec<(K, V)>;

/// Persistent ordered map from `K` to `V`.
pub struct PMap<K, V> {
    /// Leaf index: the largest key of each leaf maps to the leaf.
    leaves: OrdMap<K, Arc<Leaf<K, V>>>,
    len: usize,
}

impl<K, V> Clone for PMap<K, V> {
    fn clone(&self) -> Self {
        Self {
            leaves: self.leaves.clone(),
            len: self.len,
        }
    }
}

impl<K, V> Default for PMap<K, V> {
    fn default() -> Self {
        Self {
            leaves: OrdMap::new(),
            len: 0,
        }
    }
}

impl<K: fmt::Debug + Ord, V: fmt::Debug> fmt::Debug for PMap<K, V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl<K: Ord + PartialEq, V: PartialEq> PartialEq for PMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.len == other.len && self.iter().eq(other.iter())
    }
}

impl<K: Ord + Eq, V: Eq> Eq for PMap<K, V> {}

impl<K, V> PMap<K, V> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl<K: Ord, V> PMap<K, V> {
    pub fn iter(&self) -> Iter<'_, K, V> {
        Iter {
            outer: self.leaves.values(),
            inner: [].iter(),
        }
    }

    pub fn keys(&self) -> Keys<'_, K, V> {
        Keys(self.iter())
    }

    pub fn values(&self) -> Values<'_, K, V> {
        Values(self.iter())
    }
}

impl<K: Ord + Clone, V: Clone> PMap<K, V> {
    /// Leaf holding `key`, if any: the first leaf whose largest key is not
    /// below `key`.
    fn leaf_key(&self, key: &K) -> Option<K> {
        self.leaves.range(key..).next().map(|(max, _)| max.clone())
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        let (_, leaf) = self.leaves.range(key..).next()?;
        let index = leaf.binary_search_by(|(k, _)| k.cmp(key)).ok()?;
        Some(&leaf[index].1)
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.get(key).is_some()
    }

    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        let max = self.leaf_key(key)?;
        let leaf = Arc::make_mut(self.leaves.get_mut(&max)?);
        let index = leaf.binary_search_by(|(k, _)| k.cmp(key)).ok()?;
        Some(&mut leaf[index].1)
    }

    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        if self.leaves.is_empty() {
            self.leaves.insert(key.clone(), Arc::new(vec![(key, value)]));
            self.len = 1;
            return None;
        }
        // The entry belongs to the first leaf whose largest key is not below
        // it, or to the last leaf when it is above every key.
        let max = match self.leaves.range(&key..).next() {
            Some((max, _)) => max.clone(),
            None => self.leaves.get_max().expect("not empty").0.clone(),
        };
        let mut tail: Option<Leaf<K, V>> = None;
        let mut new_max: Option<K> = None;
        let old = {
            let leaf = Arc::make_mut(self.leaves.get_mut(&max).expect("leaf exists"));
            match leaf.binary_search_by(|(k, _)| k.cmp(&key)) {
                Ok(index) => Some(std::mem::replace(&mut leaf[index].1, value)),
                Err(index) => {
                    leaf.insert(index, (key, value));
                    self.len += 1;
                    if leaf.len() >= SPLIT {
                        tail = Some(leaf.split_off(leaf.len() / 2));
                    }
                    new_max = leaf.last().map(|(k, _)| k.clone());
                    None
                }
            }
        };
        match tail {
            Some(tail) => {
                let tail_max = tail.last().expect("split tail is not empty").0.clone();
                let head = self.leaves.remove(&max).expect("leaf exists");
                let head_max = head.last().map(|(k, _)| k.clone()).expect("head is not empty");
                self.leaves.insert(head_max, head);
                self.leaves.insert(tail_max, Arc::new(tail));
            }
            None => {
                if let Some(new_max) = new_max
                    && new_max != max
                {
                    let leaf = self.leaves.remove(&max).expect("leaf exists");
                    self.leaves.insert(new_max, leaf);
                }
            }
        }
        old
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        let max = self.leaf_key(key)?;
        let shared = self.leaves.remove(&max)?;
        let mut leaf = match Arc::try_unwrap(shared) {
            Ok(leaf) => leaf,
            Err(shared) => (*shared).clone(),
        };
        let index = match leaf.binary_search_by(|(k, _)| k.cmp(key)) {
            Ok(index) => index,
            Err(_) => {
                // Not in this leaf after all; put it back unchanged.
                self.leaves.insert(max, Arc::new(leaf));
                return None;
            }
        };
        let (_, value) = leaf.remove(index);
        self.len -= 1;
        if let Some((new_max, _)) = leaf.last() {
            let new_max = new_max.clone();
            self.leaves.insert(new_max, Arc::new(leaf));
        }
        Some(value)
    }

    pub fn clear(&mut self) {
        self.leaves.clear();
        self.len = 0;
    }
}

impl<K: Ord + Clone, V: Clone> FromIterator<(K, V)> for PMap<K, V> {
    fn from_iter<T: IntoIterator<Item = (K, V)>>(iter: T) -> Self {
        let mut entries: Vec<(K, V)> = iter.into_iter().collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        // Later duplicates win, as they do when inserting one by one.
        let mut unique: Vec<(K, V)> = Vec::with_capacity(entries.len());
        for (key, value) in entries {
            match unique.last_mut() {
                Some(last) if last.0 == key => last.1 = value,
                _ => unique.push((key, value)),
            }
        }
        let len = unique.len();
        let mut leaves = OrdMap::new();
        let mut leaf: Leaf<K, V> = Vec::with_capacity(LEAF);
        for (key, value) in unique {
            leaf.push((key, value));
            if leaf.len() == LEAF {
                let max = leaf.last().expect("not empty").0.clone();
                leaves.insert(max, Arc::new(std::mem::take(&mut leaf)));
                leaf = Vec::with_capacity(LEAF);
            }
        }
        if !leaf.is_empty() {
            let max = leaf.last().expect("not empty").0.clone();
            leaves.insert(max, Arc::new(leaf));
        }
        Self { leaves, len }
    }
}

impl<K: Ord + Clone, V: Clone> Extend<(K, V)> for PMap<K, V> {
    fn extend<T: IntoIterator<Item = (K, V)>>(&mut self, iter: T) {
        for (key, value) in iter {
            self.insert(key, value);
        }
    }
}

/// Iterator over a [`PMap`]'s entries in key order.
pub struct Iter<'a, K, V> {
    outer: im::ordmap::Values<'a, K, Arc<Leaf<K, V>>>,
    inner: std::slice::Iter<'a, (K, V)>,
}

impl<'a, K: Ord, V> Iterator for Iter<'a, K, V> {
    type Item = (&'a K, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((key, value)) = self.inner.next() {
                return Some((key, value));
            }
            self.inner = self.outer.next()?.iter();
        }
    }
}

/// Iterator over a [`PMap`]'s keys.
pub struct Keys<'a, K, V>(Iter<'a, K, V>);

impl<'a, K: Ord, V> Iterator for Keys<'a, K, V> {
    type Item = &'a K;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(|(key, _)| key)
    }
}

/// Iterator over a [`PMap`]'s values.
pub struct Values<'a, K, V>(Iter<'a, K, V>);

impl<'a, K: Ord, V> Iterator for Values<'a, K, V> {
    type Item = &'a V;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(|(_, value)| value)
    }
}

/// Owned iterator over a [`PMap`]'s entries in key order.
pub struct IntoIter<K, V> {
    outer: im::ordmap::ConsumingIter<(K, Arc<Leaf<K, V>>)>,
    inner: std::vec::IntoIter<(K, V)>,
}

impl<K: Ord + Clone, V: Clone> Iterator for IntoIter<K, V> {
    type Item = (K, V);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(entry) = self.inner.next() {
                return Some(entry);
            }
            let (_, leaf) = self.outer.next()?;
            self.inner = match Arc::try_unwrap(leaf) {
                Ok(leaf) => leaf.into_iter(),
                Err(shared) => (*shared).clone().into_iter(),
            };
        }
    }
}

impl<K: Ord + Clone, V: Clone> IntoIterator for PMap<K, V> {
    type Item = (K, V);
    type IntoIter = IntoIter<K, V>;

    fn into_iter(self) -> Self::IntoIter {
        IntoIter {
            outer: self.leaves.into_iter(),
            inner: Vec::new().into_iter(),
        }
    }
}

impl<'a, K: Ord, V> IntoIterator for &'a PMap<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = Iter<'a, K, V>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<K: Ord + Clone, V: Clone> std::ops::Index<&K> for PMap<K, V> {
    type Output = V;

    fn index(&self, key: &K) -> &Self::Output {
        self.get(key).expect("key not in map")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PMap<i64, String> {
        (0..1000)
            .map(|i| (i * 7 % 1000, format!("v{i}")))
            .collect()
    }

    #[test]
    fn collects_sorted_and_looks_up() {
        let map = sample();
        assert_eq!(map.len(), 1000);
        assert_eq!(map.keys().copied().collect::<Vec<_>>(), (0..1000).collect::<Vec<_>>());
        for key in 0..1000 {
            assert!(map.get(&key).is_some(), "missing {key}");
        }
        assert_eq!(map.get(&1000), None);
    }

    #[test]
    fn insert_remove_and_mutate_match_a_btree() {
        let mut map = sample();
        let mut reference: std::collections::BTreeMap<i64, String> =
            map.iter().map(|(k, v)| (*k, v.clone())).collect();
        for step in 0..5000i64 {
            let key = (step * 37) % 1200;
            match step % 3 {
                0 => {
                    assert_eq!(
                        map.insert(key, format!("n{step}")),
                        reference.insert(key, format!("n{step}"))
                    );
                }
                1 => {
                    assert_eq!(map.remove(&key), reference.remove(&key));
                }
                _ => {
                    if let Some(value) = map.get_mut(&key) {
                        value.push('!');
                    }
                    if let Some(value) = reference.get_mut(&key) {
                        value.push('!');
                    }
                }
            }
            if step % 250 == 0 {
                assert_eq!(map.len(), reference.len());
                assert!(map.iter().eq(reference.iter().map(|(k, v)| (k, v))));
            }
        }
        assert_eq!(map.len(), reference.len());
        assert!(map.iter().eq(reference.iter().map(|(k, v)| (k, v))));
    }

    #[test]
    fn clone_shares_and_diverges() {
        let mut map = sample();
        let copy = map.clone();
        map.insert(5000, "new".to_string());
        assert_eq!(copy.get(&5000), None);
        assert_eq!(map.get(&5000).map(String::as_str), Some("new"));
        assert_eq!(copy.len(), 1000);
    }

    #[test]
    fn owned_iteration_is_in_key_order() {
        let map = sample();
        let owned: Vec<i64> = map.clone().into_iter().map(|(k, _)| k).collect();
        assert_eq!(owned, (0..1000).collect::<Vec<_>>());
    }
}
