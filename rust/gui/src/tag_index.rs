//! A bounded, lazily refreshed index of the tags in the active data layer.
//!
//! The tag editor asks it for the keys and values already used in the data so
//! autocompletion can rank them by how often they occur. Building the index is
//! a full pass over the layer, so it only happens when a tag field is actually
//! focused, and the result is cached against the editor revision. Between
//! revisions the index is updated per primitive: the previous tag map of every
//! primitive is kept as a [`Tags`] handle (a cheap clone of the shared
//! `Arc<Vec<_>>`), so a changed primitive subtracts its old pairs and adds its
//! new ones instead of the whole layer being counted again.
//!
//! Everything is bounded: at most [`MAX_KEYS`] distinct keys, [`MAX_VALUES_PER_KEY`]
//! values per key and [`MAX_SEEN_PRIMITIVES`] remembered primitives (plus
//! [`MAX_SEEN_PAIRS`] remembered tag pairs). A layer beyond a limit keeps a
//! complete-but-capped index and falls back to a lazy full pass when the
//! incremental bookkeeping no longer fits, so memory never grows with the file.

use std::collections::HashMap;

use crate::osm::{DataSet, PrimitiveRef, Tags};

/// Distinct tag keys kept per layer.
pub const MAX_KEYS: usize = 4096;
/// Distinct values kept per key.
pub const MAX_VALUES_PER_KEY: usize = 256;
/// Primitives whose previous tags are remembered for incremental updates.
pub const MAX_SEEN_PRIMITIVES: usize = 200_000;
/// Tag pairs remembered across those primitives.
pub const MAX_SEEN_PAIRS: usize = 1_000_000;

#[derive(Clone, Debug, Default)]
struct KeyStats {
    count: u64,
    values: HashMap<String, u64>,
}

/// Usage counts of the tag keys and values in one data layer.
#[derive(Clone, Debug, Default)]
pub struct TagIndex {
    revision: u64,
    layer: usize,
    valid: bool,
    keys: HashMap<String, KeyStats>,
    /// Previous tag map per primitive, with the generation that saw it last.
    seen: HashMap<PrimitiveRef, (Tags, u64)>,
    generation: u64,
    seen_pairs: usize,
    /// False once the bookkeeping overflowed; the next change rebuilds.
    incremental: bool,
}

impl TagIndex {
    /// Refreshes the index when the layer or its revision changed. Cheap when
    /// nothing changed, a per-primitive diff after an edit and a full pass
    /// after a layer switch or an overflow.
    pub fn ensure(&mut self, data: &DataSet, revision: u64, layer: usize) {
        if self.valid && self.revision == revision && self.layer == layer {
            return;
        }
        if !self.valid || self.layer != layer || !self.incremental {
            self.rebuild(data);
        } else {
            self.update(data);
        }
        self.revision = revision;
        self.layer = layer;
        self.valid = true;
    }

    /// How often a key occurs in the layer, 0 when it is not indexed.
    pub fn key_count(&self, key: &str) -> u64 {
        self.keys.get(key).map(|stats| stats.count).unwrap_or(0)
    }

    /// How often `value` occurs under `key`, 0 when it is not indexed.
    pub fn value_count(&self, key: &str, value: &str) -> u64 {
        self.keys
            .get(key)
            .and_then(|stats| stats.values.get(value))
            .copied()
            .unwrap_or(0)
    }

    /// The distinct keys with their counts, unordered.
    pub fn keys(&self) -> impl Iterator<Item = (&str, u64)> {
        self.keys
            .iter()
            .map(|(key, stats)| (key.as_str(), stats.count))
    }

    /// The distinct values of `key` with their counts, unordered.
    pub fn values(&self, key: &str) -> impl Iterator<Item = (&str, u64)> {
        self.keys
            .get(key)
            .into_iter()
            .flat_map(|stats| stats.values.iter())
            .map(|(value, count)| (value.as_str(), *count))
    }

    /// Key completion: prefix matches first, then substring matches, each
    /// ordered by count (highest first) and then by text. Capped at `cap`.
    pub fn rank_keys(&self, text: &str, cap: usize) -> Vec<(String, u64)> {
        rank(
            self.keys
                .iter()
                .map(|(key, stats)| (key.as_str(), stats.count)),
            text,
            cap,
        )
    }

    /// Value completion for `key`, with the same ranking as [`Self::rank_keys`].
    pub fn rank_values(&self, key: &str, text: &str, cap: usize) -> Vec<(String, u64)> {
        let values = self
            .keys
            .get(key)
            .map(|stats| stats.values.iter())
            .into_iter()
            .flatten();
        rank(
            values.map(|(value, count)| (value.as_str(), *count)),
            text,
            cap,
        )
    }

    fn rebuild(&mut self, data: &DataSet) {
        self.keys.clear();
        self.seen.clear();
        self.seen_pairs = 0;
        self.generation = 1;
        self.incremental = true;
        let generation = self.generation;
        for (primitive, tags) in live_tags(data) {
            self.add_tags(tags);
            if self.seen.len() < MAX_SEEN_PRIMITIVES
                && self.seen_pairs + tags.len() <= MAX_SEEN_PAIRS
            {
                self.seen_pairs += tags.len();
                self.seen.insert(primitive, (tags.clone(), generation));
            } else {
                self.incremental = false;
            }
        }
        if !self.incremental {
            // The counts are complete; only the diff bookkeeping is dropped.
            self.seen.clear();
            self.seen_pairs = 0;
        }
    }

    fn update(&mut self, data: &DataSet) {
        self.generation += 1;
        let generation = self.generation;
        let mut overflow = false;
        for (primitive, tags) in live_tags(data) {
            let old = self.seen.get(&primitive).cloned();
            if old.as_ref().map(|(tags, _)| tags) != Some(tags) {
                if let Some((old_tags, _)) = &old {
                    self.remove_tags(old_tags);
                    self.seen_pairs = self.seen_pairs.saturating_sub(old_tags.len());
                }
                self.add_tags(tags);
                if old.is_some() {
                    self.seen.insert(primitive, (tags.clone(), generation));
                    self.seen_pairs += tags.len();
                } else if self.seen.len() < MAX_SEEN_PRIMITIVES
                    && self.seen_pairs + tags.len() <= MAX_SEEN_PAIRS
                {
                    self.seen_pairs += tags.len();
                    self.seen.insert(primitive, (tags.clone(), generation));
                } else {
                    overflow = true;
                }
            } else if old.is_some() {
                self.seen.insert(primitive, (tags.clone(), generation));
            }
        }
        // Primitives deleted or no longer live: take their old pairs back out.
        let stale: Vec<PrimitiveRef> = self
            .seen
            .iter()
            .filter(|(_, (_, seen_generation))| *seen_generation != generation)
            .map(|(primitive, _)| *primitive)
            .collect();
        for primitive in stale {
            if let Some((tags, _)) = self.seen.remove(&primitive) {
                self.remove_tags(&tags);
                self.seen_pairs = self.seen_pairs.saturating_sub(tags.len());
            }
        }
        if overflow {
            self.incremental = false;
            self.rebuild(data);
        }
    }

    fn add_tags(&mut self, tags: &Tags) {
        for (key, value) in tags.iter() {
            if !self.keys.contains_key(key) && self.keys.len() >= MAX_KEYS {
                continue;
            }
            let stats = self.keys.entry(key.to_owned()).or_default();
            stats.count += 1;
            if stats.values.contains_key(value) || stats.values.len() < MAX_VALUES_PER_KEY {
                *stats.values.entry(value.to_owned()).or_insert(0) += 1;
            }
        }
    }

    fn remove_tags(&mut self, tags: &Tags) {
        for (key, value) in tags.iter() {
            let Some(stats) = self.keys.get_mut(key) else {
                continue;
            };
            stats.count = stats.count.saturating_sub(1);
            if let Some(count) = stats.values.get_mut(value) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    stats.values.remove(value);
                }
            }
            if stats.count == 0 {
                self.keys.remove(key);
            }
        }
    }
}

/// Every live primitive with its tag map.
fn live_tags(data: &DataSet) -> impl Iterator<Item = (PrimitiveRef, &Tags)> {
    data.nodes
        .iter()
        .filter(|(_, node)| !node.deleted)
        .map(|(id, node)| (PrimitiveRef::Node(*id), &node.tags))
        .chain(
            data.ways
                .iter()
                .filter(|(_, way)| !way.deleted)
                .map(|(id, way)| (PrimitiveRef::Way(*id), &way.tags)),
        )
        .chain(
            data.relations
                .iter()
                .filter(|(_, relation)| !relation.deleted)
                .map(|(id, relation)| (PrimitiveRef::Relation(*id), &relation.tags)),
        )
}

/// Ranks `entries` against `text`: prefix first, then substring, count
/// descending, text ascending. An exact match is not offered again.
fn rank<'a>(
    entries: impl Iterator<Item = (&'a str, u64)>,
    text: &str,
    cap: usize,
) -> Vec<(String, u64)> {
    if cap == 0 {
        return Vec::new();
    }
    let needle = text.trim().to_ascii_lowercase();
    let mut scored: Vec<(u8, std::cmp::Reverse<u64>, &'a str)> = Vec::new();
    for (entry, count) in entries {
        if entry.eq_ignore_ascii_case(&needle) {
            continue;
        }
        let lower = entry.to_ascii_lowercase();
        let class = if needle.is_empty() || lower.starts_with(&needle) {
            0
        } else if lower.contains(&needle) {
            1
        } else {
            continue;
        };
        scored.push((class, std::cmp::Reverse(count), entry));
    }
    scored.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then(left.1.cmp(&right.1))
            .then_with(|| left.2.cmp(right.2))
    });
    scored
        .into_iter()
        .take(cap)
        .map(|(_, count, entry)| (entry.to_owned(), count.0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> DataSet {
        rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='2'>
                <tag k='highway' v='residential'/><tag k='name' v='A'/>
              </node>
              <node id='2' lat='3' lon='4'>
                <tag k='highway' v='residential'/><tag k='amenity' v='bench'/>
              </node>
              <way id='10'><nd ref='1'/><nd ref='2'/>
                <tag k='highway' v='service'/><tag k='surface' v='asphalt'/>
              </way>
            </osm>"#,
        )
    }

    #[test]
    fn counts_keys_and_values() {
        let mut index = TagIndex::default();
        let data = data();
        index.ensure(&data, 1, 0);
        assert_eq!(index.key_count("highway"), 3);
        assert_eq!(index.key_count("name"), 1);
        assert_eq!(index.value_count("highway", "residential"), 2);
        assert_eq!(index.value_count("highway", "service"), 1);
        assert_eq!(index.value_count("surface", "asphalt"), 1);
        assert_eq!(index.value_count("surface", "missing"), 0);
    }

    #[test]
    fn ranks_prefix_before_substring_then_by_count() {
        let mut index = TagIndex::default();
        index.ensure(&data(), 1, 0);
        // "high" prefixes highway; the higher count wins among prefix matches.
        assert_eq!(index.rank_keys("high", 8), vec![("highway".to_owned(), 3)]);
        // "a" is a prefix of amenity, a substring of name and surface.
        let ranked = index.rank_keys("a", 8);
        assert_eq!(ranked[0], ("amenity".to_owned(), 1));
        assert!(ranked.iter().any(|(key, _)| key == "name"));
        assert!(ranked.iter().any(|(key, _)| key == "surface"));
        // Count order inside the prefix class: residential (2) before service.
        let values = index.rank_values("highway", "", 8);
        assert_eq!(
            values,
            vec![("residential".to_owned(), 2), ("service".to_owned(), 1)]
        );
        assert_eq!(
            index.rank_values("highway", "serv", 8),
            vec![("service".to_owned(), 1)]
        );
    }

    #[test]
    fn the_cap_applies_after_ranking() {
        let mut index = TagIndex::default();
        index.ensure(&data(), 1, 0);
        assert_eq!(index.rank_keys("", 2).len(), 2);
        assert_eq!(index.rank_keys("", 2)[0].0, "highway");
        assert!(index.rank_keys("", 0).is_empty());
    }

    #[test]
    fn an_exact_match_is_not_offered_again() {
        let mut index = TagIndex::default();
        index.ensure(&data(), 1, 0);
        assert!(
            !index
                .rank_keys("highway", 8)
                .iter()
                .any(|(key, _)| key == "highway")
        );
    }

    #[test]
    fn edits_update_the_counts_incrementally() {
        let mut index = TagIndex::default();
        let mut data = data();
        index.ensure(&data, 1, 0);
        // Change node 1's highway value.
        {
            let node = data.node_mut(1).unwrap();
            node.tags.put("highway", "track");
        }
        index.ensure(&data, 2, 0);
        assert_eq!(index.key_count("highway"), 3);
        assert_eq!(index.value_count("highway", "residential"), 1);
        assert_eq!(index.value_count("highway", "track"), 1);

        // Delete node 2: its highway and amenity tags go away.
        data.node_mut(2).unwrap().deleted = true;
        index.ensure(&data, 3, 0);
        assert_eq!(index.key_count("highway"), 2);
        assert_eq!(index.key_count("amenity"), 0);
        assert_eq!(index.value_count("highway", "residential"), 0);

        // A brand new primitive is added.
        let mut node = rosm_core::model::Node::new(3, 5.0, 6.0);
        node.tags.put("highway", "crossing");
        data.insert_node(node);
        index.ensure(&data, 4, 0);
        assert_eq!(index.key_count("highway"), 3);
        assert_eq!(index.value_count("highway", "crossing"), 1);
    }

    #[test]
    fn switching_layers_rebuilds() {
        let mut index = TagIndex::default();
        index.ensure(&data(), 1, 0);
        let mut other = DataSet::default();
        let mut node = rosm_core::model::Node::new(1, 1.0, 2.0);
        node.tags.put("amenity", "bench");
        other.insert_node(node);
        index.ensure(&other, 1, 1);
        assert_eq!(index.key_count("highway"), 0);
        assert_eq!(index.key_count("amenity"), 1);
    }
}
