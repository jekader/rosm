//! A MapCSS-friendly view of the editor data.
//!
//! The MapCSS parser/evaluator was ported from `rust/app/src/validate/mapcss.rs`,
//! which works on the CLI's own `DataSet`. This module presents the same shape
//! over `rosm_core::model::DataSet` (which stores primitives in maps) so the
//! ported parser needs no changes beyond its imports.

use rosm_core::hash::IdMap;
use rosm_core::model;

use crate::mapcss::spatial;

pub use rosm_core::model::Tags;
pub use rosm_core::validation::{
    is_tagged, is_uninteresting_key, Primitive as Prim, Severity,
};

#[derive(Clone, Debug)]
pub struct Node {
    pub id: i64,
    pub lon: f64,
    pub lat: f64,
    pub tags: Tags,
}

#[derive(Clone, Debug)]
pub struct Way {
    pub id: i64,
    pub nodes: Vec<i64>,
    pub tags: Tags,
}

impl Way {
    pub fn is_closed(&self) -> bool {
        self.nodes.len() >= 3 && self.nodes.first() == self.nodes.last()
    }

    /// The area keys of JOSM's default map style, as far as `:areaStyle` matters.
    pub fn has_area_style(&self) -> bool {
        const AREA_KEYS: &[&str] = &[
            "building",
            "building:part",
            "landuse",
            "leisure",
            "natural",
            "amenity",
            "shop",
            "tourism",
            "place",
            "area:highway",
            "man_made",
            "cemetery",
            "military",
            "power",
            "public_transport",
            "room",
            "ruins",
            "water",
            "waterway",
            "boundary",
        ];
        if self.tags.get("area").is_some_and(|v| v == "no") {
            return false;
        }
        AREA_KEYS.iter().any(|key| self.tags.contains_key(key))
    }
}

#[derive(Clone, Debug)]
pub struct Relation {
    pub id: i64,
    /// (type, id, role) in member order.
    pub members: Vec<(String, i64, String)>,
    pub tags: Tags,
}

/// The `<bounds>` rectangle of a data source (`org.openstreetmap.josm.data.Bounds`).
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

#[derive(Clone, Debug, Default)]
pub struct DataSet {
    /// Sorted by id, which is the order the core data set iterates in.
    pub nodes: Vec<Node>,
    pub ways: Vec<Way>,
    pub relations: Vec<Relation>,
    /// The data source bounds (PBF header bbox or `<bounds>`); `None` when the
    /// file has none.
    pub bounds: Option<Bounds>,
    /// Document order of the ways as read (the insertion order of JOSM's
    /// `AbstractReader.ways` map; the referrer order is its HashMap order).
    pub way_order: Vec<i64>,
    /// Ways that reference each node, in way order. Built lazily because the
    /// stylesheets ask a node for its parent ways once per rule, and scanning
    /// every way there is quadratic on a country extract.
    node_ways: std::sync::OnceLock<IdMap<i64, Vec<i64>>>,
    /// Id -> index lookups. The accessors used to scan the vectors linearly,
    /// which every tag condition paid for once per rule per primitive.
    node_index: std::sync::OnceLock<IdMap<i64, usize>>,
    way_index: std::sync::OnceLock<IdMap<i64, usize>>,
    relation_index: std::sync::OnceLock<IdMap<i64, usize>>,
    /// Relations that reference each member, keyed by (kind 0=node,1=way,2=relation, id).
    member_relations:
        std::sync::OnceLock<IdMap<(u8, i64), Vec<i64>>>,
    /// Coarse lon/lat grid for MapCSS spatial selectors (`∈`, `⧉`, `⊆`, `⊇`).
    spatial: std::sync::OnceLock<SpatialIndex>,
    /// Exact lon/lat bounds per primitive, built once with the spatial index.
    /// The selectors ask for a candidate's bounds once per candidate per
    /// primitive, which is quadratic on a country extract without this.
    primitive_bounds:
        std::sync::OnceLock<IdMap<(u8, i64), (f64, f64, f64, f64)>>,
    /// Whether a primitive is an area (closed way / complete multipolygon).
    /// The spatial selectors test this for every candidate.
    area_flags: std::sync::OnceLock<IdMap<(u8, i64), bool>>,
    /// Cached joined rings per area primitive (outer, inner).
    ring_cache: std::sync::OnceLock<
        std::sync::Arc<
            std::sync::Mutex<
                IdMap<(u8, i64), std::sync::Arc<(Vec<Vec<(f64, f64)>>, Vec<Vec<(f64, f64)>>)>>,
            >,
        >,
    >,
}

/// The spatial index used by the MapCSS selectors (`∈`, `⧉`, `⊆`, `⊇`).
///
/// A single 0.01° grid (about a kilometre) put every relation that spans the
/// extract into every cell, so a building query scanned thousands of ids that
/// were nowhere near it: the Liechtenstein validator spent most of its time
/// rejecting those candidates. The index is now three-tiered:
///
/// - a 0.001° fine grid (about 100 m) for small objects such as buildings,
/// - a 0.01° coarse grid for longer ways and multipolygons,
/// - a global list for the few objects that cover most of the extract.
///
/// Each object lives in exactly one tier, so the tiers never overlap.
/// One indexed object: the primitive and its exact lon/lat bounds.
#[derive(Clone, Debug)]
struct SpatialObject {
    prim: Prim,
    bounds: (f64, f64, f64, f64),
}

#[derive(Clone, Debug, Default)]
struct QueryState {
    /// Query generation, so a query only clears the stamps it touches.
    generation: u32,
    /// One stamp per object; `stamps[index] == generation` means seen.
    stamps: Vec<u32>,
}

#[derive(Clone, Debug, Default)]
struct SpatialIndex {
    /// Every object once, in insert order (nodes, ways, relations).
    objects: Vec<SpatialObject>,
    /// Slots of each kind, in the same order as `objects`; a large query can
    /// scan just the kinds it asked for instead of all objects.
    node_slots: Vec<u32>,
    way_slots: Vec<u32>,
    relation_slots: Vec<u32>,
    nodes: Grid,
    ways: Grid,
    relations: Grid,
    /// Query bookkeeping; shared through an `Arc` so the data set stays
    /// `Clone`. Queries run on one thread, so contention is not a concern.
    state: std::sync::Arc<std::sync::Mutex<QueryState>>,
}

#[derive(Clone, Debug, Default)]
struct Grid {
    fine: IdMap<(i64, i64), Vec<u32>>,
    coarse: IdMap<(i64, i64), Vec<u32>>,
    /// Very large objects, with their bounds for a cheap overlap test.
    huge: Vec<u32>,
}

const FINE_CELL: f64 = 0.001;
const COARSE_CELL: f64 = 0.01;
/// Objects touching at most this many fine cells go in the fine grid.
const MAX_FINE_INSERT_CELLS: i64 = 64;
/// Otherwise at most this many coarse cells; larger objects are global.
const MAX_COARSE_INSERT_CELLS: i64 = 64;
/// A query covering more fine cells than this falls back to a linear scan,
/// which is cheaper than enumerating a country-sized cell rectangle.
const MAX_QUERY_FINE_CELLS: i64 = 1024;

fn cell_key(lon: f64, lat: f64, cell: f64) -> (i64, i64) {
    ((lon / cell).floor() as i64, (lat / cell).floor() as i64)
}

fn bounds_overlap(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    a.0 <= b.2 && a.2 >= b.0 && a.1 <= b.3 && a.3 >= b.1
}

fn cell_span(bounds: (f64, f64, f64, f64), cell: f64) -> i64 {
    let (min_col, min_row) = cell_key(bounds.0, bounds.1, cell);
    let (max_col, max_row) = cell_key(bounds.2, bounds.3, cell);
    (max_col - min_col + 1).max(1) * (max_row - min_row + 1).max(1)
}

fn insert_into_cells(
    cells: &mut IdMap<(i64, i64), Vec<u32>>,
    index: u32,
    bounds: (f64, f64, f64, f64),
    cell: f64,
) {
    let (min_col, min_row) = cell_key(bounds.0, bounds.1, cell);
    let (max_col, max_row) = cell_key(bounds.2, bounds.3, cell);
    for row in min_row..=max_row {
        for col in min_col..=max_col {
            cells.entry((col, row)).or_default().push(index);
        }
    }
}

impl Grid {
    fn insert(&mut self, index: u32, bounds: (f64, f64, f64, f64)) -> bool {
        if cell_span(bounds, FINE_CELL) <= MAX_FINE_INSERT_CELLS {
            insert_into_cells(&mut self.fine, index, bounds, FINE_CELL);
        } else if cell_span(bounds, COARSE_CELL) <= MAX_COARSE_INSERT_CELLS {
            insert_into_cells(&mut self.coarse, index, bounds, COARSE_CELL);
        } else {
            self.huge.push(index);
        }
        true
    }

    /// Collects the object indices in the cells the query touches. An object
    /// spans several cells, so the caller's per-query stamps de-duplicate it.
    fn gather(&self, query: (f64, f64, f64, f64), found: &mut Vec<u32>) {
        let (min_col, min_row) = cell_key(query.0, query.1, FINE_CELL);
        let (max_col, max_row) = cell_key(query.2, query.3, FINE_CELL);
        for row in min_row..=max_row {
            for col in min_col..=max_col {
                if let Some(list) = self.fine.get(&(col, row)) {
                    found.extend_from_slice(list);
                }
            }
        }
        let (min_col, min_row) = cell_key(query.0, query.1, COARSE_CELL);
        let (max_col, max_row) = cell_key(query.2, query.3, COARSE_CELL);
        for row in min_row..=max_row {
            for col in min_col..=max_col {
                if let Some(list) = self.coarse.get(&(col, row)) {
                    found.extend_from_slice(list);
                }
            }
        }
        found.extend_from_slice(&self.huge);
    }
}

impl SpatialIndex {
    /// The object indices a query touches, each once in insertion order.
    fn gather(
        &self,
        query: (f64, f64, f64, f64),
        nodes: bool,
        ways: bool,
        relations: bool,
    ) -> Vec<u32> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.generation = state.generation.wrapping_add(1);
        if state.generation == 0 {
            state.stamps.fill(0);
            state.generation = 1;
        }
        if state.stamps.len() != self.objects.len() {
            state.stamps.resize(self.objects.len(), 0);
        }
        let generation = state.generation;
        let mut raw: Vec<u32> = Vec::new();
        if nodes {
            self.nodes.gather(query, &mut raw);
        }
        if ways {
            self.ways.gather(query, &mut raw);
        }
        if relations {
            self.relations.gather(query, &mut raw);
        }
        let mut found = Vec::with_capacity(raw.len());
        for index in raw {
            let slot = index as usize;
            if state.stamps[slot] == generation {
                continue;
            }
            state.stamps[slot] = generation;
            let bounds = self.objects[slot].bounds;
            if bounds_overlap(bounds, query) {
                found.push(index);
            }
        }
        found
    }
}

impl DataSet {
    /// Every primitive whose bounding box overlaps the lon/lat rectangle.
    pub fn primitives_in_bounds(
        &self,
        min_lon: f64,
        min_lat: f64,
        max_lon: f64,
        max_lat: f64,
        nodes: bool,
        ways: bool,
        relations: bool,
    ) -> Vec<Prim> {
        let index = self
            .spatial
            .get_or_init(|| self.build_spatial_index());
        let query = (min_lon, min_lat, max_lon, max_lat);
        if cell_span(query, FINE_CELL) > MAX_QUERY_FINE_CELLS {
            // A very large query (a country-sized boundary, say): walking its
            // fine cell rectangle would visit more cells than the extract has
            // objects, so scan the requested kinds once instead.
            fn scan(
                index: &SpatialIndex,
                slots: &[u32],
                query: (f64, f64, f64, f64),
                found: &mut Vec<Prim>,
            ) {
                for &slot in slots {
                    let object = &index.objects[slot as usize];
                    if bounds_overlap(object.bounds, query) {
                        found.push(object.prim);
                    }
                }
            }
            let mut found = Vec::new();
            // Same order as the object list: nodes, ways, relations.
            if nodes {
                scan(index, &index.node_slots, query, &mut found);
            }
            if ways {
                scan(index, &index.way_slots, query, &mut found);
            }
            if relations {
                scan(index, &index.relation_slots, query, &mut found);
            }
            return found;
        }
        index
            .gather(query, nodes, ways, relations)
            .into_iter()
            .map(|slot| index.objects[slot as usize].prim)
            .collect()
    }

    fn build_spatial_index(&self) -> SpatialIndex {
        let mut index = SpatialIndex::default();
        for node in &self.nodes {
            let slot = index.objects.len() as u32;
            let bounds = (node.lon, node.lat, node.lon, node.lat);
            index.objects.push(SpatialObject {
                prim: Prim::Node(node.id),
                bounds,
            });
            index.node_slots.push(slot);
            index.nodes.insert(slot, bounds);
        }
        let bounds = self.bounds_map();
        for way in &self.ways {
            if let Some(bounds) = bounds.get(&(1, way.id)) {
                let slot = index.objects.len() as u32;
                index.objects.push(SpatialObject {
                    prim: Prim::Way(way.id),
                    bounds: *bounds,
                });
                index.way_slots.push(slot);
                index.ways.insert(slot, *bounds);
            }
        }
        for relation in &self.relations {
            if let Some(bounds) = bounds.get(&(2, relation.id)) {
                let slot = index.objects.len() as u32;
                index.objects.push(SpatialObject {
                    prim: Prim::Relation(relation.id),
                    bounds: *bounds,
                });
                index.relation_slots.push(slot);
                index.relations.insert(slot, *bounds);
            }
        }
        index
    }

    fn bounds_map(&self) -> &IdMap<(u8, i64), (f64, f64, f64, f64)> {
        self.primitive_bounds.get_or_init(|| {
            let mut map: IdMap<(u8, i64), (f64, f64, f64, f64)> = IdMap::default();
            for node in &self.nodes {
                map.insert((0, node.id), (node.lon, node.lat, node.lon, node.lat));
            }
            for way in &self.ways {
                if let Some(bounds) = self.way_bounds(way) {
                    map.insert((1, way.id), bounds);
                }
            }
            for relation in &self.relations {
                if let Some(bounds) = self.relation_bounds(relation) {
                    map.insert((2, relation.id), bounds);
                }
            }
            map
        })
    }

    /// Exact lon/lat bounding box of a primitive (lon min, lat min, lon max,
    /// lat max), from the cache built once for the spatial index.
    pub fn primitive_bounds(&self, prim: Prim) -> Option<(f64, f64, f64, f64)> {
        let key = match prim {
            Prim::Node(id) => (0, id),
            Prim::Way(id) => (1, id),
            Prim::Relation(id) => (2, id),
        };
        self.bounds_map().get(&key).copied()
    }

    /// Whether a primitive is an area: a closed way with at least four nodes,
    /// or a complete multipolygon/boundary relation (`Way.isArea()` /
    /// `IRelation.isMultipolygon()`). Cached because the candidate loops ask
    /// this once per candidate per primitive.
    pub fn area_flag(&self, prim: Prim) -> bool {
        let key = match prim {
            Prim::Node(_) => return false,
            Prim::Way(id) => (1, id),
            Prim::Relation(id) => (2, id),
        };
        let flags = self.area_flags.get_or_init(|| {
            let mut flags: IdMap<(u8, i64), bool> = IdMap::default();
            for way in &self.ways {
                if way.is_closed() && way.nodes.len() >= 4 {
                    flags.insert((1, way.id), true);
                }
            }
            for relation in &self.relations {
                let multipolygon = matches!(
                    relation.tags.get("type"),
                    Some("multipolygon") | Some("boundary")
                );
                if multipolygon
                    && relation.members.iter().all(|(kind, member, _)| match kind.as_str() {
                        "node" => self.node(*member).is_some(),
                        "way" => self.way(*member).is_some(),
                        "relation" => self.relation(*member).is_some(),
                        _ => false,
                    })
                {
                    flags.insert((2, relation.id), true);
                }
            }
            flags
        });
        flags.get(&key).copied().unwrap_or(false)
    }

    fn way_bounds(&self, way: &Way) -> Option<(f64, f64, f64, f64)> {
        let mut min = (f64::INFINITY, f64::INFINITY);
        let mut max = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        let mut any = false;
        for id in &way.nodes {
            if let Some(node) = self.node(*id) {
                any = true;
                min.0 = min.0.min(node.lon);
                min.1 = min.1.min(node.lat);
                max.0 = max.0.max(node.lon);
                max.1 = max.1.max(node.lat);
            }
        }
        any.then_some((min.0, min.1, max.0, max.1))
    }

    fn relation_bounds(&self, relation: &Relation) -> Option<(f64, f64, f64, f64)> {
        let mut min = (f64::INFINITY, f64::INFINITY);
        let mut max = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        let mut any = false;
        let mut visit = |bounds: (f64, f64, f64, f64)| {
            any = true;
            min.0 = min.0.min(bounds.0);
            min.1 = min.1.min(bounds.1);
            max.0 = max.0.max(bounds.2);
            max.1 = max.1.max(bounds.3);
        };
        for (kind, id, _) in &relation.members {
            match kind.as_str() {
                "node" => {
                    if let Some(node) = self.node(*id) {
                        visit((node.lon, node.lat, node.lon, node.lat));
                    }
                }
                "way" => {
                    if let Some(way) = self.way(*id) {
                        if let Some(bounds) = self.way_bounds(way) {
                            visit(bounds);
                        }
                    }
                }
                "relation" => {
                    if let Some(member) = self.relation(*id) {
                        if let Some(bounds) = self.relation_bounds(member) {
                            visit(bounds);
                        }
                    }
                }
                _ => {}
            }
        }
        any.then_some((min.0, min.1, max.0, max.1))
    }
}

impl DataSet {
    /// Relations that reference a primitive of `kind` with `id`, in JOSM's
    /// referrer order: `AbstractReader.processRelationsAfterParsing` iterates
    /// the relations HashMap, so a member's referrers follow Java HashMap
    /// iteration order of the relation ids, not document order.
    pub fn member_relations(&self) -> &IdMap<(u8, i64), Vec<i64>> {
        self.member_relations.get_or_init(|| {
            let mut by_member: IdMap<(u8, i64), Vec<i64>> = IdMap::default();
            for relation_id in java_hashmap_order(self.relations.iter().map(|relation| relation.id))
            {
                let Some(relation) = self.relation(relation_id) else {
                    continue;
                };
                for (kind, member, _) in &relation.members {
                    let kind = match kind.as_str() {
                        "node" => 0,
                        "way" => 1,
                        "relation" => 2,
                        _ => continue,
                    };
                    by_member
                        .entry((kind, *member))
                        .or_default()
                        .push(relation.id);
                }
            }
            by_member
        })
    }
}

/// Iteration order of a Java `HashMap<Long, ...>` holding `keys` inserted in
/// the given order (Java 8+): bucket index in the final table, and insertion
/// order within a bucket. `AbstractReader` keeps parsed ways and relations in
/// such maps and appends referrers while iterating them, so this is the order
/// behind JOSM's parent choice. Bins never reach the treeify threshold on a
/// country extract, so the linked-list model is exact.
fn java_hashmap_order(keys: impl IntoIterator<Item = i64>) -> Vec<i64> {
    let keys: Vec<i64> = keys.into_iter().collect();
    let mut capacity = 16usize;
    while keys.len() > capacity - capacity / 4 {
        capacity *= 2;
    }
    let mut slots: Vec<(usize, usize)> = keys
        .iter()
        .enumerate()
        .map(|(index, key)| (java_hashmap_bucket(*key, capacity), index))
        .collect();
    slots.sort_unstable();
    slots.into_iter().map(|(_, index)| keys[index]).collect()
}

/// `HashMap.hash(Long.hashCode(key)) & (capacity - 1)`.
fn java_hashmap_bucket(key: i64, capacity: usize) -> usize {
    let hash = (key as u64 ^ ((key as u64) >> 32)) as u32;
    ((hash ^ (hash >> 16)) as usize) & (capacity - 1)
}

impl DataSet {
    /// Ways that reference each node id, in JOSM's referrer order: the ways
    /// HashMap iteration order of `AbstractReader.processWaysAfterParsing`.
    pub fn node_ways(&self) -> &IdMap<i64, Vec<i64>> {
        self.node_ways.get_or_init(|| {
            let mut by_node: IdMap<i64, Vec<i64>> = IdMap::default();
            let insertion: Vec<i64> = if self.way_order.is_empty() {
                self.ways.iter().map(|way| way.id).collect()
            } else {
                self.way_order.clone()
            };
            let insertion_set: std::collections::HashSet<i64> = insertion.iter().copied().collect();
            let ways: Vec<&Way> = insertion
                .iter()
                .filter_map(|id| self.way_index_by_id(*id))
                .chain(
                    // Ways added after parsing (edits) are not in the order
                    // list; append them in id order.
                    self.ways.iter().filter(|way| !insertion_set.contains(&way.id)),
                )
                .collect();
            for way_id in java_hashmap_order(ways.iter().map(|way| way.id)) {
                let Some(way) = self.way_index_by_id(way_id) else {
                    continue;
                };
                for node in &way.nodes {
                    let list = by_node.entry(*node).or_default();
                    // A way that repeats a node keeps one entry, matching a
                    // `ways.filter(|w| w.nodes.contains(&node))` scan.
                    if list.last() != Some(&way.id) {
                        list.push(way.id);
                    }
                }
            }
            by_node
        })
    }
}

impl DataSet {
    pub fn from_core(data: &model::DataSet) -> Self {
        Self {
            nodes: data
                .nodes
                .values()
                .map(|node| Node {
                    id: node.id,
                    lon: node.lon,
                    lat: node.lat,
                    tags: node.tags.clone(),
                })
                .collect(),
            ways: data
                .ways
                .values()
                .map(|way| Way {
                    id: way.id,
                    nodes: way.nodes.clone(),
                    tags: way.tags.clone(),
                })
                .collect(),
            relations: data
                .relations
                .values()
                .map(|relation| Relation {
                    id: relation.id,
                    members: relation
                        .members
                        .iter()
                        .map(|member| (member.kind.clone(), member.id, member.role.clone()))
                        .collect(),
                    tags: relation.tags.clone(),
                })
                .collect(),
            way_order: data.way_order.iter().copied().collect(),
            bounds: data.bounds.map(|bounds| Bounds {
                min_lat: bounds.min_lat,
                min_lon: bounds.min_lon,
                max_lat: bounds.max_lat,
                max_lon: bounds.max_lon,
            }),
            node_ways: std::sync::OnceLock::new(),
            node_index: std::sync::OnceLock::new(),
            way_index: std::sync::OnceLock::new(),
            relation_index: std::sync::OnceLock::new(),
            member_relations: std::sync::OnceLock::new(),
            spatial: std::sync::OnceLock::new(),
            primitive_bounds: std::sync::OnceLock::new(),
            area_flags: std::sync::OnceLock::new(),
            ring_cache: std::sync::OnceLock::new(),
        }
    }

    pub fn ring_cache(
        &self,
    ) -> std::sync::Arc<
        std::sync::Mutex<
            IdMap<(u8, i64), std::sync::Arc<(Vec<Vec<(f64, f64)>>, Vec<Vec<(f64, f64)>>)>>,
        >,
    > {
        self.ring_cache
            .get_or_init(|| {
                std::sync::Arc::new(std::sync::Mutex::new(IdMap::default()))
            })
            .clone()
    }

    pub fn node(&self, id: i64) -> Option<&Node> {
        self.node_index
            .get_or_init(|| index_by_id(self.nodes.iter().map(|node| node.id)))
            .get(&id)
            .and_then(|index| self.nodes.get(*index))
    }

    fn way_index_by_id(&self, id: i64) -> Option<&Way> {
        self.way_index
            .get_or_init(|| index_by_id(self.ways.iter().map(|way| way.id)))
            .get(&id)
            .and_then(|index| self.ways.get(*index))
    }

    pub fn way(&self, id: i64) -> Option<&Way> {
        self.way_index
            .get_or_init(|| index_by_id(self.ways.iter().map(|way| way.id)))
            .get(&id)
            .and_then(|index| self.ways.get(*index))
    }

    pub fn relation(&self, id: i64) -> Option<&Relation> {
        self.relation_index
            .get_or_init(|| index_by_id(self.relations.iter().map(|relation| relation.id)))
            .get(&id)
            .and_then(|index| self.relations.get(*index))
    }
}

fn index_by_id(ids: impl Iterator<Item = i64>) -> IdMap<i64, usize> {
    let mut map: IdMap<i64, usize> = IdMap::default();
    for (index, id) in ids.enumerate() {
        // The first occurrence wins, matching the old linear `find`.
        map.entry(id).or_insert(index);
    }
    map
}

/// `Double.toString`, used by the MapCSS expression engine.
pub fn java_double_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_string();
    }
    if x == f64::INFINITY {
        return "Infinity".to_string();
    }
    if x == f64::NEG_INFINITY {
        return "-Infinity".to_string();
    }
    if x == 0.0 {
        return if x.is_sign_negative() {
            "-0.0".to_string()
        } else {
            "0.0".to_string()
        };
    }
    // Rust's `{:e}` gives the shortest round-trip digits (same digits as Java's
    // Double.toString); only the notation differs.
    let s = format!("{x:e}");
    let (mantissa, exp) = s.split_once('e').expect("scientific has e");
    let exp: i32 = exp.parse().expect("exponent");
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", mantissa),
    };
    let (int_digit, frac_digits) = match mantissa.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mantissa, ""),
    };
    let mut digits = String::from(int_digit);
    digits.push_str(frac_digits);
    if (-3..7).contains(&exp) {
        // Decimal notation.
        let decimal_pos = (exp + 1) as usize;
        if decimal_pos == 0 {
            let mut out = String::from("0.");
            for _ in 0..(1 - (exp as i64)) {
                out.push('0');
            }
            out.push_str(&digits);
            format!("{sign}{out}")
        } else if decimal_pos >= digits.len() {
            let mut out = String::from(&digits);
            for _ in 0..(decimal_pos - digits.len()) {
                out.push('0');
            }
            format!("{sign}{out}.0")
        } else {
            let (a, b) = digits.split_at(decimal_pos);
            format!("{sign}{a}.{b}")
        }
    } else {
        // Computerized scientific notation.
        let frac = if frac_digits.is_empty() {
            "0"
        } else {
            frac_digits
        };
        format!("{sign}{int_digit}.{frac}E{exp}")
    }
}

/// `ILatLon.greatCircleDistance`: Haversine on `WGS84.a`.
pub fn great_circle_distance(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const WGS84_A: f64 = 6_378_137.0;
    let sin_half_lat = ((lat2 - lat1).to_radians() / 2.0).sin();
    let sin_half_lon = ((lon2 - lon1).to_radians() / 2.0).sin();
    let d = 2.0
        * WGS84_A
        * (sin_half_lat * sin_half_lat
            + lat1.to_radians().cos() * lat2.to_radians().cos() * sin_half_lon * sin_half_lon)
            .sqrt()
            .asin();
    if d.is_nan() {
        std::f64::consts::PI * WGS84_A
    } else {
        d
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `AbstractReader` keeps ways in a `HashMap<Long, ...>`; JOSM's parent
    /// choice follows its iteration order, which is the bucket order of
    /// `HashMap.hash(Long.hashCode(id))`, not the order ways were read.
    #[test]
    fn node_ways_follows_java_hashmap_order() {
        let mut ds = DataSet::default();
        ds.nodes.push(Node {
            id: 100,
            lon: 0.0,
            lat: 0.0,
            tags: Tags::new(),
        });
        for id in [2i64, 16] {
            ds.ways.push(Way {
                id,
                nodes: vec![100],
                tags: Tags::new(),
            });
        }
        // At capacity 16, 2 hashes to bucket 2 and 16 to bucket 0.
        ds.way_order = vec![2, 16];
        assert_eq!(ds.node_ways().get(&100), Some(&vec![16, 2]));
    }
}
