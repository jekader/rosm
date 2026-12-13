//! The validation core: test errors and the first two validator tests.
//!
//! This is a slice of Wave 4 (`data/validation`). The two tests implemented here are the ones
//! the recorded `validate` cases exercise; the rest of JOSM's validator (and the full MapCSS
//! engine behind `MapCSSTagChecker`) belongs to later units. The shape follows the original:
//! a `TestError` carries a message, an optional description, the tester's unique code, a
//! severity, and the primitives to show and highlight.

use crate::osm::DataSet;
pub mod addresses;
pub mod barriers_entrances;
pub mod coastlines;
pub mod conditional_keys;
pub mod connectivity_relations;
pub mod crossing_ways;
pub mod cycle_detector;
pub mod direction_nodes;
pub mod duplicate_node;
pub mod duplicate_relation;
pub mod duplicate_way;
pub mod duplicated_way_nodes;
pub mod highways;
pub mod internet_tags;
pub mod lanes;
pub mod long_segment;
pub mod mapcss;
pub mod mapcss_tag_checker;
pub mod multipolygon_test;
pub mod name_mismatch;
pub mod opening_hour_test;
pub mod opening_hours;
pub mod overlapping_ways;
pub mod power_lines;
pub mod presets;
pub mod public_transport_route;
pub mod relation_checker;
pub mod right_angle_building;
pub mod routines;
pub mod self_intersecting_way;
pub mod sharp_angles;
pub mod similar_named_ways;
pub mod tag_checker;
pub mod turnrestrictions;
pub mod unclosed_ways;
pub mod unconnected_ways;
pub mod untagged_node;
pub mod untagged_way;
pub mod util;
pub mod way_connected_to_area;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Other,
}

impl Severity {
    /// JOSM's `Severity.toString()` (used for GeoJSON's `severity` property).
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Error => "Errors",
            Severity::Warning => "Warnings",
            Severity::Other => "Other",
        }
    }

    /// JOSM's `Severity.getLevel()`.
    pub fn level(self) -> i32 {
        match self {
            Severity::Error => 1,
            Severity::Warning => 2,
            Severity::Other => 3,
        }
    }
}

/// A reference to a primitive by type and local id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Prim {
    Node(i64),
    Way(i64),
    Relation(i64),
}

/// A reference to a way segment to highlight. `WaySegment.toWay()` renders it as a synthetic
/// two-node way, so the owning way and its position matter for deduplication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentRef {
    pub way: i64,
    pub first: i64,
    pub second: i64,
}

/// A `Command` attached to a `TestError` as its one-click fix, reduced to the effect the
/// headless validator can observe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fix {
    /// `ChangePropertyCommand`: set `key` to `value` on the error's primitive.
    ChangeProperty { key: String, value: String },
}

#[derive(Clone, Debug)]
pub struct TestError {
    pub message: String,
    pub description: Option<String>,
    /// `TestError.getUniqueCode()`: the tester class name's `String.hashCode()`.
    pub code: i32,
    pub fixable: bool,
    /// `TestError.getFix()`: the attached fix command, when the error is fixable.
    pub fix: Option<Fix>,
    pub severity: Severity,
    /// `Test.getName()`.
    pub test: &'static str,
    pub primitives: Vec<Prim>,
    pub highlighted: Vec<Prim>,
    /// Way segments to highlight: each becomes a synthetic two-node way feature, as
    /// `WaySegment.toWay()` does in the original.
    pub highlighted_segments: Vec<SegmentRef>,
}

/// Java's `String.hashCode()`.
pub fn java_string_hash(text: &str) -> i32 {
    text.encode_utf16().fold(0i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(i32::from(unit))
    })
}

/// Java's `HashMap`/`HashSet` iteration order (JDK 8+): the final table capacity, then
/// bucket ascending by the spread hash, each bucket in insertion order. `items` carries
/// each key's `hashCode` in insertion order.
pub fn java_hash_order<K: Clone + Eq>(items: &[(K, i32)], initial_capacity: usize) -> Vec<K> {
    let mut capacity = initial_capacity.max(1).next_power_of_two();
    while items.len() > capacity * 3 / 4 {
        capacity *= 2;
    }
    let mut indexed: Vec<(usize, usize)> = items
        .iter()
        .enumerate()
        .map(|(index, (_, hash))| {
            let spread = *hash ^ ((*hash as u32) >> 16) as i32;
            ((spread as usize) & (capacity - 1), index)
        })
        .collect();
    indexed.sort_by_key(|(bucket, index)| (*bucket, *index));
    indexed
        .into_iter()
        .map(|(_, index)| items[index].0.clone())
        .collect()
}

/// `WGS84.a`, the semi-major axis used by `ILatLon.greatCircleDistance`.
pub const WGS84_A: f64 = 6_378_137.0;

/// `ILatLon.greatCircleDistance`: Haversine on `WGS84.a`.
pub fn great_circle_distance(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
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

/// Java's `Long.hashCode`.
pub fn java_long_hash(value: i64) -> i32 {
    (value as i32) ^ ((value >> 32) as i32)
}

/// The enabled tests, in the order `OsmValidator.getEnabledTests(false)` returns them
/// (a `TreeMap` keyed by class name: `MapCSSTagChecker` before `UnclosedWays`).
pub fn run_all(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    // Set `ROSM_VALIDATE_TRACE=1` to see which tester is running and how long each took.
    // The start line matters: a tester that never prints its done line is the one that hung.
    macro_rules! traced {
        ($name:expr, $call:expr) => {{
            let started = std::time::Instant::now();
            trace(&format!("{} start", $name));
            let found = $call;
            trace(&format!(
                "{} done in {:?} ({} errors)",
                $name,
                started.elapsed(),
                found.len()
            ));
            errors.extend(found);
        }};
    }
    // `OsmValidator.getEnabledTests(false)` returns a TreeMap keyed by class name.
    traced!("addresses", addresses::run(ds));
    traced!("barriers_entrances", barriers_entrances::run(ds));
    traced!("coastlines", coastlines::run(ds));
    traced!("conditional_keys", conditional_keys::run(ds));
    traced!("connectivity_relations", connectivity_relations::run(ds));
    traced!("crossing_ways boundaries", crossing_ways::run_boundaries(ds));
    traced!(
        "crossing_ways self-crossing",
        crossing_ways::run_self_crossing(ds)
    );
    traced!("crossing_ways ways", crossing_ways::run_ways(ds));
    traced!("cycle_detector", cycle_detector::run(ds));
    traced!("direction_nodes", direction_nodes::run(ds));
    traced!("duplicate_node", duplicate_node::run(ds));
    traced!("duplicate_relation", duplicate_relation::run(ds));
    traced!("duplicate_way", duplicate_way::run(ds));
    traced!("duplicated_way_nodes", duplicated_way_nodes::run(ds));
    traced!("highways", highways::run(ds));
    traced!("internet_tags", internet_tags::run(ds));
    traced!("lanes", lanes::run(ds));
    traced!("long_segment", long_segment::run(ds));
    traced!("mapcss_tag_checker", mapcss_tag_checker::run(ds));
    traced!("multipolygon_test", multipolygon_test::run(ds));
    traced!("name_mismatch", name_mismatch::run(ds));
    traced!("opening_hour_test", opening_hour_test::run(ds));
    traced!("overlapping_ways", overlapping_ways::run(ds));
    traced!("power_lines", power_lines::run(ds));
    traced!("public_transport_route", public_transport_route::run(ds));
    traced!("relation_checker", relation_checker::run(ds));
    traced!("right_angle_building", right_angle_building::run(ds));
    traced!("self_intersecting_way", self_intersecting_way::run(ds));
    traced!("sharp_angles", sharp_angles::run(ds));
    traced!("similar_named_ways", similar_named_ways::run(ds));
    traced!("tag_checker", tag_checker::run(ds));
    traced!("turnrestrictions", turnrestrictions::run(ds));
    traced!("unclosed_ways", unclosed_ways::run(ds));
    traced!("unconnected_ways", unconnected_ways::run(ds));
    traced!("untagged_node", untagged_node::run(ds));
    traced!("untagged_way", untagged_way::run(ds));
    traced!("way_connected_to_area", way_connected_to_area::run(ds));
    traced!("coastlines wrongly ordered", coastlines::run_wrongly_ordered(ds));
    errors
}

/// Print a validator trace line when `ROSM_VALIDATE_TRACE` is set.
pub(crate) fn trace(message: &str) {
    if std::env::var_os("ROSM_VALIDATE_TRACE").is_some() {
        eprintln!("[validate-trace] {message}");
    }
}

/// The node ids referenced by at least one way.
pub fn referrer_nodes(ds: &DataSet) -> std::collections::HashSet<i64> {
    let mut nodes = std::collections::HashSet::new();
    for way in &ds.ways {
        for id in &way.nodes {
            nodes.insert(*id);
        }
    }
    for relation in &ds.relations {
        for (kind, id, _) in &relation.members {
            if kind == "node" {
                nodes.insert(*id);
            }
        }
    }
    nodes
}

/// `OsmPrimitive.isTagged()`: has at least one "interesting" key.
pub fn is_tagged(tags: &crate::osm::Tags) -> bool {
    tags.iter().any(|(key, _)| !is_uninteresting_key(key))
}

/// `AbstractPrimitive.isUninterestingKey`.
pub fn is_uninteresting_key(key: &str) -> bool {
    let uninteresting: &[&str] = &[
        "source",
        "source_ref",
        "source:",
        "comment",
        "import",
        "watch",
        "watch:",
        "description",
        "attribution",
        "gpx:",
        "note",
        "fixme",
        "FIXME",
    ];
    if uninteresting.contains(&key) {
        return true;
    }
    if let Some(position) = key.find(':')
        && position > 0
    {
        return uninteresting.contains(&&key[..=position]);
    }
    false
}

/// `OsmUtils.getOsmBoolean`: `Some(true)`/`Some(false)` for the usual OSM boolean spellings,
/// `None` for anything else.
pub fn osm_boolean(value: &str) -> Option<bool> {
    match value {
        "yes" | "true" | "1" => Some(true),
        "no" | "false" | "0" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    /// The fixture hung for 18+ minutes before the quadratic rules were indexed. The
    /// remaining time is dominated by the MapCSS per-rule scan (~20 s), so a debug run
    /// is about 23 s; 60 s leaves room for parallel test load and still catches any
    /// rule that goes quadratic again.
    #[test]
    fn liechtenstein_fixture_validates_within_budget() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../gui/fixtures/liechtenstein.osm");
        let ds = crate::osm::open_file(&path).expect("fixture loads");
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let errors = super::run_all(&ds);
            let _ = sender.send(errors.len());
        });
        let count = receiver
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the fixture did not validate within 60 s");
        assert!(count > 0, "the fixture has findings");
    }
}
