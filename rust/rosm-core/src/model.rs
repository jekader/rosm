//! OSM data model for the headless editor core.
//!
//! The model keeps the parts of JOSM's `DataSet` that edit workflows depend on: per-type
//! primitive stores, ordered tags, node references, relation members, deleted/modified flags
//! and the common OSM metadata needed for a lossless XML round trip.
//!
//! Unlike JOSM's identity-based object graph, ways store node ids and relations store member
//! ids. Edit commands resolve those ids against the data set. That keeps the model plain data
//! (easy to snapshot for undo/redo and to serialise) at the cost of one lookup per reference.

use std::sync::Arc;

use crate::pmap::PMap;

/// Tags with insertion order, like JOSM's `TagMap`. Readers keep file order; edit commands
/// and the writers sort keys where JOSM sorts them (XML output, canonical dumps).
///
/// The entries live behind an `Arc` so cloning a primitive (undo snapshots, the MapCSS
/// validator's read-only view) shares the strings instead of duplicating every tag. An
/// untagged primitive stays `None`, so the common empty case allocates nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tags(Option<Arc<Vec<(String, String)>>>);

impl Tags {
    pub fn new() -> Self {
        Self(None)
    }

    fn entries(&self) -> &[(String, String)] {
        self.0
            .as_deref()
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Inserts or replaces a tag, keeping the original position on replacement.
    pub fn put(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        let value = value.into();
        let tags = Arc::make_mut(self.0.get_or_insert_with(|| Arc::new(Vec::new())));
        if let Some(slot) = tags.iter_mut().find(|(k, _)| *k == key) {
            slot.1 = value;
        } else {
            tags.push((key, value));
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<String> {
        let entries = Arc::make_mut(self.0.as_mut()?);
        let index = entries.iter().position(|(k, _)| k == key)?;
        Some(entries.remove(index).1)
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries()
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    pub fn len(&self) -> usize {
        self.entries().len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries().is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries().iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// Keys in sorted order, as JOSM's XML writer and tag tables show them.
    pub fn sorted(&self) -> Vec<(&str, &str)> {
        let mut entries: Vec<_> = self.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        entries
    }
}

/// Common OSM metadata. Values are kept as strings where the original uses timestamps; the
/// writer only has to reproduce them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OsmMeta {
    pub version: u32,
    pub visible: bool,
    pub timestamp: Option<String>,
    pub user: Option<String>,
    pub uid: Option<i64>,
    pub changeset: Option<i64>,
}

impl Default for OsmMeta {
    fn default() -> Self {
        Self {
            version: 0,
            visible: true,
            timestamp: None,
            user: None,
            uid: None,
            changeset: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Node {
    pub id: i64,
    pub lat: f64,
    pub lon: f64,
    pub tags: Tags,
    pub meta: OsmMeta,
    pub deleted: bool,
    pub modified: bool,
}

impl Node {
    pub fn new(id: i64, lat: f64, lon: f64) -> Self {
        Self {
            id,
            lat,
            lon,
            tags: Tags::new(),
            meta: OsmMeta::default(),
            deleted: false,
            modified: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Way {
    pub id: i64,
    pub nodes: Vec<i64>,
    pub tags: Tags,
    pub meta: OsmMeta,
    pub deleted: bool,
    pub modified: bool,
}

impl Way {
    pub fn new(id: i64) -> Self {
        Self {
            id,
            nodes: Vec::new(),
            tags: Tags::new(),
            meta: OsmMeta::default(),
            deleted: false,
            modified: false,
        }
    }

    pub fn is_closed(&self) -> bool {
        self.nodes.len() >= 3 && self.nodes.first() == self.nodes.last()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// `node`, `way` or `relation`.
    pub kind: String,
    pub id: i64,
    pub role: String,
}

#[derive(Clone, Debug)]
pub struct Relation {
    pub id: i64,
    pub members: Vec<Member>,
    pub tags: Tags,
    pub meta: OsmMeta,
    pub deleted: bool,
    pub modified: bool,
}

impl Relation {
    pub fn new(id: i64) -> Self {
        Self {
            id,
            members: Vec::new(),
            tags: Tags::new(),
            meta: OsmMeta::default(),
            deleted: false,
            modified: false,
        }
    }
}

/// All primitives of one data set, keyed by id. Iteration order is by id; writers sort with
/// JOSM's comparator explicitly.
///
/// The maps are persistent (`im::OrdMap`): cloning a `DataSet` is O(1), so
/// the copy-on-write `DataStore` snapshot in the editor only pays for the
/// path to the primitive a command actually touches. Every mutating command
/// still sees the familiar `get`/`get_mut`/`insert`/`remove` interface.
#[derive(Clone, Debug, Default)]
pub struct DataSet {
    pub nodes: PMap<i64, Node>,
    pub ways: PMap<i64, Way>,
    pub relations: PMap<i64, Relation>,
    /// The data source bounds (`<bounds>`); `None` when the file has none.
    pub bounds: Option<Bounds>,
    /// Document order of the primitives as read. JOSM's referrer lists and
    /// `Storage` iteration follow this order; an empty list means "id order".
    /// A persistent vector keeps the snapshot clone O(1) like the maps.
    pub node_order: im::Vector<i64>,
    pub way_order: im::Vector<i64>,
    pub relation_order: im::Vector<i64>,
}

/// A `<bounds>` rectangle (`org.openstreetmap.josm.data.Bounds`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub min_lat: f64,
    pub min_lon: f64,
    pub max_lat: f64,
    pub max_lon: f64,
}

impl Bounds {
    fn crosses_180th_meridian(&self) -> bool {
        self.min_lon > self.max_lon
    }

    /// `Bounds.contains(ILatLon)`: inclusive on every edge.
    pub fn contains(&self, lon: f64, lat: f64) -> bool {
        if lat < self.min_lat || lat > self.max_lat {
            return false;
        }
        if self.crosses_180th_meridian() {
            !(lon > self.max_lon && lon < self.min_lon)
        } else {
            lon >= self.min_lon && lon <= self.max_lon
        }
    }
}

impl DataSet {
    pub fn node(&self, id: i64) -> Option<&Node> {
        self.nodes.get(&id)
    }

    pub fn node_mut(&mut self, id: i64) -> Option<&mut Node> {
        self.nodes.get_mut(&id)
    }

    pub fn way(&self, id: i64) -> Option<&Way> {
        self.ways.get(&id)
    }

    pub fn way_mut(&mut self, id: i64) -> Option<&mut Way> {
        self.ways.get_mut(&id)
    }

    pub fn relation(&self, id: i64) -> Option<&Relation> {
        self.relations.get(&id)
    }

    pub fn relation_mut(&mut self, id: i64) -> Option<&mut Relation> {
        self.relations.get_mut(&id)
    }

    pub fn insert_node(&mut self, node: Node) {
        self.nodes.insert(node.id, node);
    }

    pub fn insert_way(&mut self, way: Way) {
        self.ways.insert(way.id, way);
    }

    pub fn insert_relation(&mut self, relation: Relation) {
        self.relations.insert(relation.id, relation);
    }

    /// JOSM's `OsmPrimitive.getUniqueId()` / `Way.getNodeId` view: live primitives only are
    /// iterated, deleted ones stay in the store with their flags set.
    pub fn node_ids(&self) -> impl Iterator<Item = i64> + '_ {
        self.nodes.keys().copied()
    }

    pub fn way_ids(&self) -> impl Iterator<Item = i64> + '_ {
        self.ways.keys().copied()
    }

    pub fn relation_ids(&self) -> impl Iterator<Item = i64> + '_ {
        self.relations.keys().copied()
    }

    /// `DataSet.cleanupDeletedPrimitives`: drop deleted primitives (tombstones) for good.
    pub fn purge_deleted(&mut self) {
        self.retain_nodes(|node| !node.deleted);
        self.retain_ways(|way| !way.deleted);
        self.retain_relations(|relation| !relation.deleted);
    }

    /// `OrdMap` has no `retain`; collect the keys to drop first, then remove
    /// them. The persistent map copies only the removed paths.
    pub fn retain_nodes(&mut self, mut keep: impl FnMut(&Node) -> bool) {
        let drop: Vec<i64> = self
            .nodes
            .iter()
            .filter(|(_, node)| !keep(node))
            .map(|(id, _)| *id)
            .collect();
        for id in drop {
            self.nodes.remove(&id);
        }
    }

    pub fn retain_ways(&mut self, mut keep: impl FnMut(&Way) -> bool) {
        let drop: Vec<i64> = self
            .ways
            .iter()
            .filter(|(_, way)| !keep(way))
            .map(|(id, _)| *id)
            .collect();
        for id in drop {
            self.ways.remove(&id);
        }
    }

    pub fn retain_relations(&mut self, mut keep: impl FnMut(&Relation) -> bool) {
        let drop: Vec<i64> = self
            .relations
            .iter()
            .filter(|(_, relation)| !keep(relation))
            .map(|(id, _)| *id)
            .collect();
        for id in drop {
            self.relations.remove(&id);
        }
    }

    /// Ways that still reference a node, including deleted ways.
    pub fn parent_ways(&self, node: i64) -> Vec<i64> {
        self.ways
            .values()
            .filter(|way| way.nodes.contains(&node))
            .map(|way| way.id)
            .collect()
    }

    /// The largest negative id currently used for a type, so a reader can advance the
    /// generator past ids that came from a file.
    pub fn min_node_id(&self) -> Option<i64> {
        self.nodes.keys().next().copied()
    }

    pub fn min_way_id(&self) -> Option<i64> {
        self.ways.keys().next().copied()
    }

    pub fn min_relation_id(&self) -> Option<i64> {
        self.relations.keys().next().copied()
    }
}

/// Per-type negative id generator, mirroring JOSM's `UniqueIdGenerator` (-1, -2, ...).
#[derive(Clone, Debug)]
pub struct IdGenerator {
    next_node: i64,
    next_way: i64,
    next_relation: i64,
}

impl Default for IdGenerator {
    fn default() -> Self {
        Self {
            next_node: -1,
            next_way: -1,
            next_relation: -1,
        }
    }
}

impl IdGenerator {
    pub fn new_node(&mut self) -> i64 {
        let id = self.next_node;
        self.next_node -= 1;
        id
    }

    pub fn new_way(&mut self) -> i64 {
        let id = self.next_way;
        self.next_way -= 1;
        id
    }

    pub fn new_relation(&mut self) -> i64 {
        let id = self.next_relation;
        self.next_relation -= 1;
        id
    }

    /// Makes sure future generated ids do not collide with a negative id read from a file.
    pub fn observe_node(&mut self, id: i64) {
        if id < 0 && id <= self.next_node {
            self.next_node = id - 1;
        }
    }

    pub fn observe_way(&mut self, id: i64) {
        if id < 0 && id <= self.next_way {
            self.next_way = id - 1;
        }
    }

    pub fn observe_relation(&mut self, id: i64) {
        if id < 0 && id <= self.next_relation {
            self.next_relation = id - 1;
        }
    }
}

/// JOSM's `OsmWriter.byIdComparator`: negative ids newest-first, then positive ids ascending.
pub fn by_id<T: HasId>(a: &T, b: &T) -> std::cmp::Ordering {
    let (i1, i2) = (a.id(), b.id());
    if i1 < 0 && i2 < 0 {
        i2.cmp(&i1)
    } else {
        i1.cmp(&i2)
    }
}

pub trait HasId {
    fn id(&self) -> i64;
}

impl HasId for Node {
    fn id(&self) -> i64 {
        self.id
    }
}

impl HasId for Way {
    fn id(&self) -> i64 {
        self.id
    }
}

impl HasId for Relation {
    fn id(&self) -> i64 {
        self.id
    }
}

/// Formats a coordinate like `LatLon.cDdHighPrecisionFormatter` (`###0.0##########`):
/// at least one decimal place, at most eleven, no trailing zeroes.
pub fn format_coord(value: f64) -> String {
    let mut text = format!("{value:.11}");
    if let Some(dot) = text.find('.') {
        while text.len() > dot + 2 && text.ends_with('0') {
            text.pop();
        }
    }
    if text == "-0.0" {
        text = "0.0".to_string();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_replace_in_place_and_sort_for_output() {
        let mut tags = Tags::new();
        tags.put("name", "a");
        tags.put("highway", "path");
        tags.put("name", "b");
        assert_eq!(
            tags.iter().collect::<Vec<_>>(),
            vec![("name", "b"), ("highway", "path")]
        );
        assert_eq!(tags.sorted(), vec![("highway", "path"), ("name", "b")]);
    }

    #[test]
    fn cloning_tags_shares_the_entries_until_they_change() {
        let mut tags = Tags::new();
        assert!(tags.is_empty());
        tags.put("name", "a");
        let clone = tags.clone();
        let original = tags.0.as_ref().expect("tagged").clone();
        let shared = clone.0.as_ref().expect("tagged").clone();
        assert!(Arc::ptr_eq(&original, &shared));
        // Editing one side must not change the other.
        tags.put("name", "b");
        assert_eq!(clone.get("name"), Some("a"));
        assert_eq!(tags.get("name"), Some("b"));
        let mut emptied = clone;
        assert_eq!(emptied.remove("name").as_deref(), Some("a"));
        assert!(emptied.is_empty());
    }

    #[test]
    fn id_generator_is_per_type_and_skips_file_ids() {
        let mut ids = IdGenerator::default();
        assert_eq!(ids.new_node(), -1);
        assert_eq!(ids.new_node(), -2);
        assert_eq!(ids.new_way(), -1);
        ids.observe_node(-5);
        assert_eq!(ids.new_node(), -6);
    }

    #[test]
    fn coordinates_use_osm_precision_without_trailing_zeroes() {
        assert_eq!(format_coord(10.0), "10.0");
        assert_eq!(format_coord(20.00005), "20.00005");
        assert_eq!(format_coord(-0.0), "0.0");
    }
}
