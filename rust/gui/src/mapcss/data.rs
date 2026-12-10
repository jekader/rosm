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
            for way in &self.ways {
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
        }
    }

    pub fn node(&self, id: i64) -> Option<&Node> {
        self.node_index
            .get_or_init(|| index_by_id(self.nodes.iter().map(|node| node.id)))
            .get(&id)
            .and_then(|index| self.nodes.get(*index))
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
