//! A MapCSS-friendly view of the editor data.
//!
//! The MapCSS parser/evaluator was ported from `rust/app/src/validate/mapcss.rs`,
//! which works on the CLI's own `DataSet`. This module presents the same shape
//! over `rosm_core::model::DataSet` (which stores primitives in maps) so the
//! ported parser needs no changes beyond its imports.

use rosm_core::model;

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
    /// Document order of the ways as read (JOSM's referrer order).
    pub way_order: Vec<i64>,
    /// Ways that reference each node, in way order. Built lazily because the
    /// stylesheets ask a node for its parent ways once per rule, and scanning
    /// every way there is quadratic on a country extract.
    node_ways: std::sync::OnceLock<std::collections::HashMap<i64, Vec<i64>>>,
    /// Id -> index lookups. The accessors used to scan the vectors linearly,
    /// which every tag condition paid for once per rule per primitive.
    node_index: std::sync::OnceLock<std::collections::HashMap<i64, usize>>,
    way_index: std::sync::OnceLock<std::collections::HashMap<i64, usize>>,
    relation_index: std::sync::OnceLock<std::collections::HashMap<i64, usize>>,
    /// Relations that reference each member, keyed by (kind 0=node,1=way,2=relation, id).
    member_relations:
        std::sync::OnceLock<std::collections::HashMap<(u8, i64), Vec<i64>>>,
    /// Coarse lon/lat grid for MapCSS spatial selectors (`∈`, `⧉`, `⊆`, `⊇`).
    spatial: std::sync::OnceLock<SpatialIndex>,
    /// Cached joined rings per area primitive (outer, inner).
    ring_cache: std::sync::OnceLock<
        std::sync::Arc<
            std::sync::Mutex<
                std::collections::HashMap<
                    (u8, i64),
                    std::sync::Arc<(Vec<Vec<(f64, f64)>>, Vec<Vec<(f64, f64)>>)>,
                >,
            >,
        >,
    >,
}

/// A coarse grid over all primitives, used by the MapCSS spatial selectors.
/// Cells are 0.01 degrees; every primitive is inserted into the cells its
/// bounding box touches.
#[derive(Clone, Debug, Default)]
struct SpatialIndex {
    nodes: std::collections::HashMap<(i64, i64), Vec<i64>>,
    ways: std::collections::HashMap<(i64, i64), Vec<i64>>,
    relations: std::collections::HashMap<(i64, i64), Vec<i64>>,
}

const SPATIAL_CELL: f64 = 0.01;

fn cell_key(lon: f64, lat: f64) -> (i64, i64) {
    (
        (lon / SPATIAL_CELL).floor() as i64,
        (lat / SPATIAL_CELL).floor() as i64,
    )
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
        let (min_col, min_row) = cell_key(min_lon, min_lat);
        let (max_col, max_row) = cell_key(max_lon, max_lat);
        let mut found: Vec<Prim> = Vec::new();
        let mut seen_nodes = std::collections::HashSet::new();
        let mut seen_ways = std::collections::HashSet::new();
        let mut seen_relations = std::collections::HashSet::new();
        for row in min_row..=max_row {
            for col in min_col..=max_col {
                let key = (col, row);
                if nodes && let Some(list) = index.nodes.get(&key) {
                    for id in list {
                        if seen_nodes.insert(*id) {
                            found.push(Prim::Node(*id));
                        }
                    }
                }
                if ways && let Some(list) = index.ways.get(&key) {
                    for id in list {
                        if seen_ways.insert(*id) {
                            found.push(Prim::Way(*id));
                        }
                    }
                }
                if relations && let Some(list) = index.relations.get(&key) {
                    for id in list {
                        if seen_relations.insert(*id) {
                            found.push(Prim::Relation(*id));
                        }
                    }
                }
            }
        }
        found
    }

    fn build_spatial_index(&self) -> SpatialIndex {
        let mut index = SpatialIndex::default();
        for node in &self.nodes {
            index
                .nodes
                .entry(cell_key(node.lon, node.lat))
                .or_default()
                .push(node.id);
        }
        let mut insert = |map: &mut std::collections::HashMap<(i64, i64), Vec<i64>>,
                          id: i64,
                          bounds: Option<(f64, f64, f64, f64)>| {
            let Some((min_lon, min_lat, max_lon, max_lat)) = bounds else {
                return;
            };
            let (min_col, min_row) = cell_key(min_lon, min_lat);
            let (max_col, max_row) = cell_key(max_lon, max_lat);
            for row in min_row..=max_row {
                for col in min_col..=max_col {
                    map.entry((col, row)).or_default().push(id);
                }
            }
        };
        for way in &self.ways {
            insert(&mut index.ways, way.id, self.way_bounds(way));
        }
        for relation in &self.relations {
            insert(&mut index.relations, relation.id, self.relation_bounds(relation));
        }
        index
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
    /// Relations that reference a primitive of `kind` with `id`, in id order.
    pub fn member_relations(&self) -> &std::collections::HashMap<(u8, i64), Vec<i64>> {
        self.member_relations.get_or_init(|| {
            let mut by_member: std::collections::HashMap<(u8, i64), Vec<i64>> =
                std::collections::HashMap::new();
            for relation in &self.relations {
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

impl DataSet {
    /// Ways that reference each node id, in the order the ways appear here.
    pub fn node_ways(&self) -> &std::collections::HashMap<i64, Vec<i64>> {
        self.node_ways.get_or_init(|| {
            let mut by_node: std::collections::HashMap<i64, Vec<i64>> =
                std::collections::HashMap::new();
            let order: Vec<i64> = if self.way_order.is_empty() {
                self.ways.iter().map(|way| way.id).collect()
            } else {
                self.way_order.clone()
            };
            let order_set: std::collections::HashSet<i64> = order.iter().copied().collect();
            let ways: Vec<&Way> = order
                .iter()
                .filter_map(|id| self.way_index_by_id(*id))
                .chain(
                    // Ways added after parsing (edits) are not in the order
                    // list; append them in id order.
                    self.ways.iter().filter(|way| !order_set.contains(&way.id)),
                )
                .collect();
            for way in ways {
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
            way_order: data.way_order.clone(),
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
            ring_cache: std::sync::OnceLock::new(),
        }
    }

    pub fn ring_cache(
        &self,
    ) -> std::sync::Arc<
        std::sync::Mutex<
            std::collections::HashMap<
                (u8, i64),
                std::sync::Arc<(Vec<Vec<(f64, f64)>>, Vec<Vec<(f64, f64)>>)>,
            >,
        >,
    > {
        self.ring_cache
            .get_or_init(|| {
                std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()))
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

fn index_by_id(ids: impl Iterator<Item = i64>) -> std::collections::HashMap<i64, usize> {
    let mut map = std::collections::HashMap::new();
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
