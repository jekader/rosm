//! Port of `org.openstreetmap.josm.data.validation.tests.UnconnectedWays`.
//!
//! All five subclasses are covered: highways, railways, waterways, natural/landuse and power.
//! Each looks for an end node of one candidate way lying within 10 m of another candidate way
//! segment without a reasonably short connection. Obstacle-between checks and the Other-level
//! near-middle-node checks are later slices.

use std::collections::{HashMap, HashSet};

use crate::osm::{DataSet, Node, Tags, Way};
use crate::validate::{Prim, Severity, TestError, java_string_hash, osm_boolean};

const MINDIST: f64 = 10.0;
const DETOUR_FACTOR: f64 = 4.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Highway,
    Railway,
    Waterway,
    NaturalOrLanduse,
    Power,
}

const CLASSES: &[Class] = &[
    Class::Highway,
    Class::Railway,
    Class::Waterway,
    Class::NaturalOrLanduse,
    Class::Power,
];

impl Class {
    fn class_name(self) -> &'static str {
        match self {
            Class::Highway => {
                "org.openstreetmap.josm.data.validation.tests.UnconnectedWays$UnconnectedHighways"
            }
            Class::Railway => {
                "org.openstreetmap.josm.data.validation.tests.UnconnectedWays$UnconnectedRailways"
            }
            Class::Waterway => {
                "org.openstreetmap.josm.data.validation.tests.UnconnectedWays$UnconnectedWaterways"
            }
            Class::NaturalOrLanduse => {
                "org.openstreetmap.josm.data.validation.tests.UnconnectedWays$UnconnectedNaturalOrLanduse"
            }
            Class::Power => {
                "org.openstreetmap.josm.data.validation.tests.UnconnectedWays$UnconnectedPower"
            }
        }
    }

    fn test_name(self) -> &'static str {
        match self {
            Class::Highway => "Unconnected highways",
            Class::Railway => "Unconnected railways",
            Class::Waterway => "Unconnected waterways",
            Class::NaturalOrLanduse => "Unconnected natural lands and landuses",
            Class::Power => "Unconnected power ways",
        }
    }

    fn message(self) -> &'static str {
        if self == Class::Highway {
            "Way end node near other highway"
        } else {
            "Way end node near other way"
        }
    }

    fn is_highway(self) -> bool {
        self == Class::Highway
    }

    fn candidate(self, tags: &Tags) -> bool {
        match self {
            Class::Highway => tags.contains_key("highway"),
            Class::Railway => {
                if tags.get("railway") == Some("construction") && tags.contains_key("construction")
                {
                    !matches!(
                        tags.get("construction"),
                        Some("platform")
                            | Some("platform_edge")
                            | Some("service_station")
                            | Some("station")
                    )
                } else {
                    tags.get("railway").is_some_and(|value| {
                        ![
                            "proposed",
                            "planned",
                            "abandoned",
                            "razed",
                            "disused",
                            "no",
                            "platform",
                            "platform_edge",
                            "service_station",
                            "station",
                        ]
                        .contains(&value)
                    })
                }
            }
            Class::Waterway => tags
                .get("waterway")
                .is_some_and(|value| !["dam", "lock_gate", "weir"].contains(&value)),
            Class::NaturalOrLanduse => {
                tags.contains_key("landuse")
                    || tags.get("natural").is_some_and(|value| {
                        !["arete", "cliff", "ridge", "tree_row"].contains(&value)
                    })
            }
            Class::Power => tags
                .get("power")
                .is_some_and(|value| ["line", "minor_line", "cable"].contains(&value)),
        }
    }

    fn ignore_end_node(self, ds: &DataSet, node: &Node) -> bool {
        match self {
            Class::Highway => highway_ignore(ds, node),
            Class::Railway => {
                if node.tags.get("railway") == Some("buffer_stop")
                    || osm_boolean(node.tags.get("noexit").unwrap_or("")) == Some(true)
                {
                    return true;
                }
                if let Some(parent) = wanted_parent_way(ds, node.id, Class::Railway) {
                    let next = if parent.nodes.first() == Some(&node.id) {
                        parent.nodes.get(1)
                    } else if parent.nodes.last() == Some(&node.id) {
                        parent.nodes.get(parent.nodes.len().saturating_sub(2))
                    } else {
                        None
                    };
                    if let Some(next) = next.and_then(|id| ds.node(*id)) {
                        return next.tags.get("railway") == Some("buffer_stop");
                    }
                }
                false
            }
            Class::Power => {
                node.tags.get("power") == Some("terminal")
                    || node.tags.get("location:transition") == Some("yes")
                    || matches!(
                        node.tags.get("line_management"),
                        Some("transition") | Some("termination")
                    )
            }
            Class::Waterway | Class::NaturalOrLanduse => false,
        }
    }
}

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for class in CLASSES {
        errors.extend(run_class(ds, *class));
    }
    errors
}

/// A uniform grid of the candidate segments, so an end node only tests the segments
/// whose bounding box (grown by the search radius) covers the node's cell. Each entry
/// is the `(candidate, segment)` pair in the order the exhaustive scan visits them.
struct SegmentGrid {
    cell: f64,
    cells: HashMap<(i64, i64), Vec<u32>>,
    entries: Vec<(usize, usize)>,
}

impl SegmentGrid {
    fn new(cell: f64) -> Self {
        Self {
            cell: cell.max(1e-9),
            cells: HashMap::new(),
            entries: Vec::new(),
        }
    }

    fn key(&self, x: f64, y: f64) -> (i64, i64) {
        ((x / self.cell).floor() as i64, (y / self.cell).floor() as i64)
    }

    fn insert(&mut self, a: (f64, f64), b: (f64, f64), margin: f64, pair: (usize, usize)) {
        let id = self.entries.len() as u32;
        self.entries.push(pair);
        let min = self.key(a.0.min(b.0) - margin, a.1.min(b.1) - margin);
        let max = self.key(a.0.max(b.0) + margin, a.1.max(b.1) + margin);
        for row in min.1..=max.1 {
            for col in min.0..=max.0 {
                self.cells.entry((col, row)).or_default().push(id);
            }
        }
    }

    fn query(&self, point: (f64, f64), out: &mut Vec<(usize, usize)>) {
        out.clear();
        if let Some(list) = self.cells.get(&self.key(point.0, point.1)) {
            out.extend(list.iter().map(|id| self.entries[*id as usize]));
        }
    }
}

fn run_class(ds: &DataSet, class: Class) -> Vec<TestError> {
    run_class_with(ds, class, false)
}

fn run_class_with(ds: &DataSet, class: Class, exhaustive: bool) -> Vec<TestError> {
    let mindist = if class == Class::Railway {
        1.0
    } else {
        MINDIST
    };
    let projection = crate::proj::build_projection("+init=epsg:3857").expect("EPSG:3857");
    let wanted: Vec<&Way> = ds
        .ways
        .iter()
        .filter(|way| {
            class.candidate(&way.tags)
                && real_nodes(way) > 1
                && !osm_boolean(way.tags.get("disused").unwrap_or("")).unwrap_or(false)
        })
        .collect();

    let mut endnodes: Vec<i64> = Vec::new();
    for way in &wanted {
        for id in [way.nodes.first(), way.nodes.last()].into_iter().flatten() {
            if !endnodes.contains(id) {
                endnodes.push(*id);
            }
        }
    }
    endnodes.retain(|id| {
        ds.node(*id)
            .is_some_and(|node| !class.ignore_end_node(ds, node))
    });

    // Project and bound every candidate way once: the node loop below used to redo both
    // for every (end node, way, segment), which is hours on a country extract.
    struct Candidate<'a> {
        way: &'a Way,
        bounds: (f64, f64, f64, f64),
        points: Vec<Option<(f64, f64)>>,
    }
    let prepared: Vec<Candidate> = wanted
        .iter()
        .map(|way| {
            let points: Vec<Option<(f64, f64)>> = way
                .nodes
                .iter()
                .map(|id| ds.node(*id).map(|node| project(&projection, node)))
                .collect();
            let mut bounds = (
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            );
            for (x, y) in points.iter().flatten() {
                bounds.0 = bounds.0.min(*x);
                bounds.1 = bounds.1.min(*y);
                bounds.2 = bounds.2.max(*x);
                bounds.3 = bounds.3.max(*y);
            }
            Candidate { way, bounds, points }
        })
        .collect();

    // Bucket every candidate segment once. The margin is in projected units; a point
    // within `mindist` of a segment is inside the segment's grown bounding box, so its
    // cell holds the segment. `entries` keeps the exhaustive scan's order, so the
    // candidate pairs of a cell come back in that same order.
    let grid_margin = mindist * 1.6;
    let mut grid = SegmentGrid::new(grid_margin * 2.0);
    for (candidate_index, candidate) in prepared.iter().enumerate() {
        for index in 0..candidate.points.len().saturating_sub(1) {
            let (Some(a), Some(b)) = (candidate.points[index], candidate.points[index + 1])
            else {
                continue;
            };
            grid.insert(a, b, grid_margin, (candidate_index, index));
        }
    }

    let mut found: Vec<(i64, i64)> = Vec::new();
    let mut reported: HashSet<i64> = HashSet::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for node_id in &endnodes {
        let Some(node) = ds.node(*node_id) else {
            continue;
        };
        let (nx, ny) = project(&projection, node);
        // The parent way of the end node does not depend on the segment under test.
        let parent = wanted_parent_way(ds, *node_id, class);
        if exhaustive {
            // The pre-index scan: every segment of every candidate way, in order.
            pairs.clear();
            for (candidate_index, candidate) in prepared.iter().enumerate() {
                for index in 0..candidate.points.len().saturating_sub(1) {
                    if candidate.points[index].is_some() && candidate.points[index + 1].is_some() {
                        pairs.push((candidate_index, index));
                    }
                }
            }
        } else {
            grid.query((nx, ny), &mut pairs);
        }
        for &(candidate_index, index) in &pairs {
            let candidate = &prepared[candidate_index];
            let way = candidate.way;
            if class.is_highway() && way.tags.get("highway") == Some("platform") {
                continue;
            }
            if way.nodes.contains(node_id) {
                continue;
            }
            if !class.is_highway() && has_area_tags(&way.tags) {
                continue;
            }
            // The point can only be near a segment inside this box.
            if nx < candidate.bounds.0 - mindist
                || nx > candidate.bounds.2 + mindist
                || ny < candidate.bounds.1 - mindist
                || ny > candidate.bounds.3 + mindist
            {
                continue;
            }
            let (Some(a), Some(b)) = (candidate.points[index], candidate.points[index + 1]) else {
                continue;
            };
            let distance = point_segment_distance((nx, ny), a, b);
            if distance >= mindist {
                continue;
            }
            let Some(parent) = parent else {
                continue;
            };
            if class.is_highway() {
                if parent.tags.get("highway") == Some("platform")
                    || get_layer(&parent.tags) != get_layer(&way.tags)
                {
                    continue;
                }
            } else if class == Class::Power && way.tags.contains_key("power") {
                let bad = ["voltage", "frequency"].iter().any(|key| {
                    matches!(
                        (way.tags.get(key), parent.tags.get(key)),
                        (Some(v1), Some(v2)) if v1 != v2
                    )
                });
                if bad {
                    continue;
                }
            }
            if connected(ds, &projection, way, index, *node_id, mindist) {
                continue;
            }
            if !reported.contains(node_id) {
                reported.insert(*node_id);
                found.push((*node_id, way.id));
            }
        }
    }

    found
        .into_iter()
        .map(|(node, way)| TestError {
            message: class.message().to_string(),
            description: None,
            code: java_string_hash(class.class_name()),
            fixable: false,
            fix: None,
            severity: Severity::Warning,
            test: class.test_name(),
            primitives: vec![Prim::Node(node), Prim::Way(way)],
            highlighted: vec![Prim::Node(node)],
            highlighted_segments: Vec::new(),
        })
        .collect()
}

fn project(projection: &crate::proj::Projection, node: &Node) -> (f64, f64) {
    projection.latlon2east_north(node.lat, node.lon)
}

fn real_nodes(way: &Way) -> usize {
    if way.is_closed() {
        way.nodes.len().saturating_sub(1)
    } else {
        way.nodes.len()
    }
}

fn highway_ignore(ds: &DataSet, node: &Node) -> bool {
    if matches!(
        node.tags.get("highway"),
        Some("turning_circle") | Some("bus_stop") | Some("elevator")
    ) || matches!(
        node.tags.get("amenity"),
        Some("parking_entrance") | Some("ferry_terminal")
    ) || osm_boolean(node.tags.get("noexit").unwrap_or("")) == Some(true)
        || node.tags.contains_key("entrance")
        || node.tags.contains_key("barrier")
    {
        return true;
    }
    ds.referrers()
        .node_ways
        .get(&node.id)
        .into_iter()
        .flatten()
        .filter_map(|id| ds.way(*id))
        .any(|way| {
            is_building(&way.tags)
                || matches!(
                    way.tags.get("railway"),
                    Some("platform") | Some("platform_edge")
                )
        })
}

fn is_building(tags: &Tags) -> bool {
    tags.get("building")
        .is_some_and(|value| value != "no" && value != "entrance")
}

fn has_area_tags(tags: &Tags) -> bool {
    tags.contains_key("building")
        || tags.contains_key("landuse")
        || tags.contains_key("amenity")
        || tags.contains_key("shop")
        || tags.contains_key("building:part")
        || tags.contains_key("boundary")
        || tags.contains_key("historic")
        || tags.contains_key("place")
        || tags.contains_key("area:highway")
        || tags.get("area") == Some("yes")
        || tags.get("waterway") == Some("riverbank")
        || matches!(
            tags.get("highway"),
            Some("rest_area") | Some("services") | Some("platform")
        )
        || tags.get("railway") == Some("platform")
        || tags
            .get("leisure")
            .is_some_and(|value| !["picnic_table", "slipway", "firepit"].contains(&value))
        || matches!(
            tags.get("natural"),
            Some("water")
                | Some("wood")
                | Some("scrub")
                | Some("wetland")
                | Some("grassland")
                | Some("heath")
                | Some("rock")
                | Some("bare_rock")
                | Some("sand")
                | Some("beach")
                | Some("scree")
                | Some("bay")
                | Some("glacier")
                | Some("shingle")
                | Some("fell")
                | Some("reef")
                | Some("stone")
                | Some("mud")
                | Some("landslide")
                | Some("sinkhole")
                | Some("crevasse")
                | Some("desert")
        )
        || tags.get("aeroway") == Some("aerodrome")
}

fn wanted_parent_way(ds: &DataSet, node: i64, class: Class) -> Option<&Way> {
    ds.referrers()
        .node_ways
        .get(&node)
        .into_iter()
        .flatten()
        .filter_map(|id| ds.way(*id))
        .find(|way| class.candidate(&way.tags))
}

fn get_layer(tags: &Tags) -> Option<&str> {
    tags.get("layer").filter(|layer| *layer != "0")
}

fn point_segment_distance(point: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (px, py) = point;
    let (ax, ay) = a;
    let (bx, by) = b;
    let dx = bx - ax;
    let dy = by - ay;
    let length_sq = dx * dx + dy * dy;
    let t = if length_sq == 0.0 {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / length_sq).clamp(0.0, 1.0)
    };
    let cx = ax + t * dx;
    let cy = ay + t * dy;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

fn connected(
    ds: &DataSet,
    projection: &crate::proj::Projection,
    way: &Way,
    index: usize,
    start: i64,
    mindist: f64,
) -> bool {
    let (Some(first), Some(second)) = (way.nodes.get(index), way.nodes.get(index + 1)) else {
        return false;
    };
    let mut visited = vec![start];
    connected_rec(
        ds,
        projection,
        *first,
        *second,
        start,
        &mut visited,
        0.0,
        mindist,
    )
}

#[allow(clippy::too_many_arguments)]
fn connected_rec(
    ds: &DataSet,
    projection: &crate::proj::Projection,
    target1: i64,
    target2: i64,
    node: i64,
    visited: &mut Vec<i64>,
    length: f64,
    mindist: f64,
) -> bool {
    if length > DETOUR_FACTOR * mindist {
        return false;
    }
    if node == target1 || node == target2 {
        return true;
    }
    if ds.node(node).is_none() {
        return false;
    }
    // Only ways that actually contain this node can extend the path. Scanning every way in
    // the data set here (and searching each one for the node) is quadratic on a city extract.
    for way_id in ds.referrers().node_ways.get(&node).into_iter().flatten() {
        let Some(way) = ds.way(*way_id) else {
            continue;
        };
        if !way.tags.contains_key("highway")
            && !way.tags.contains_key("railway")
            && !way.tags.contains_key("waterway")
            && !way.tags.contains_key("landuse")
            && !way.tags.contains_key("natural")
            && !way.tags.contains_key("power")
        {
            continue;
        }
        let Some(position) = way.nodes.iter().position(|id| *id == node) else {
            continue;
        };
        for next_index in [
            position.checked_sub(1),
            (position + 1 < way.nodes.len()).then_some(position + 1),
        ]
        .into_iter()
        .flatten()
        {
            let next = way.nodes[next_index];
            if visited.contains(&next) {
                continue;
            }
            let (Some(a), Some(b)) = (ds.node(node), ds.node(next)) else {
                continue;
            };
            let step = {
                let (ax, ay) = project(projection, a);
                let (bx, by) = project(projection, b);
                ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt()
            };
            visited.push(next);
            if connected_rec(
                ds,
                projection,
                target1,
                target2,
                next,
                visited,
                length + step,
                mindist,
            ) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(ds: &mut DataSet, id: i64, lat: f64, lon: f64) {
        ds.nodes.push(Node {
            id,
            lat,
            lon,
            tags: Tags::new(),
        });
    }

    fn highway(ds: &mut DataSet, id: i64, nodes: &[i64]) {
        let mut tags = Tags::new();
        tags.put("highway", "residential");
        ds.ways.push(Way {
            id,
            nodes: nodes.to_vec(),
            tags,
        });
    }

    fn summary(errors: &[TestError]) -> Vec<(String, Vec<Prim>)> {
        errors
            .iter()
            .map(|error| (error.test.to_string(), error.primitives.clone()))
            .collect()
    }

    /// A street ending near a disconnected street is reported; the indexed scan must
    /// agree with the exhaustive scan on every case, including the boundary ones.
    #[test]
    fn indexed_scan_matches_exhaustive_scan() {
        let mut ds = DataSet::default();
        // Way 10 runs along the equator; way 20 passes about 5.5 m from node 2.
        node(&mut ds, 1, 0.0, 0.0);
        node(&mut ds, 2, 0.0, 0.0002);
        node(&mut ds, 3, 0.00005, 0.00018);
        node(&mut ds, 4, 0.00005, 0.00022);
        highway(&mut ds, 10, &[1, 2]);
        highway(&mut ds, 20, &[3, 4]);

        let indexed = run_class(&ds, Class::Highway);
        let scanned = run_class_with(&ds, Class::Highway, true);
        assert_eq!(summary(&indexed), summary(&scanned));
        assert!(!indexed.is_empty(), "the near end nodes are reported");

        // Connect the two streets with a short way: the end nodes are now connected
        // within the detour budget, so nothing is reported.
        node(&mut ds, 5, 0.00005, 0.0002);
        highway(&mut ds, 30, &[2, 5, 3]);
        // The referrer cache was built by the run above; the edited data set needs a
        // fresh one (a real run never mutates the data set after validating it).
        ds.referrers = std::sync::OnceLock::new();
        let indexed = run_class(&ds, Class::Highway);
        let scanned = run_class_with(&ds, Class::Highway, true);
        assert_eq!(summary(&indexed), summary(&scanned));
        assert!(
            indexed.is_empty(),
            "connected ways are not reported: {:?}",
            summary(&indexed)
        );

        // A shared node is skipped (`way.nodes.contains(node_id)`); crossing without
        // a shared node is what made the previous case a finding.
        let mut ds = DataSet::default();
        node(&mut ds, 1, 0.0, 0.0);
        node(&mut ds, 2, 0.0, 0.0002);
        node(&mut ds, 3, 0.001, 0.001);
        highway(&mut ds, 10, &[1, 2]);
        highway(&mut ds, 20, &[2, 3]);
        let indexed = run_class(&ds, Class::Highway);
        let scanned = run_class_with(&ds, Class::Highway, true);
        assert_eq!(summary(&indexed), summary(&scanned));
        assert!(indexed.is_empty(), "a shared node is not an unconnected end");

        // Just over the 10 m radius: the same geometry as the first case, moved out.
        let mut ds = DataSet::default();
        node(&mut ds, 1, 0.0, 0.0);
        node(&mut ds, 2, 0.0, 0.0002);
        node(&mut ds, 3, 0.0001, 0.00018);
        node(&mut ds, 4, 0.0001, 0.00022);
        highway(&mut ds, 10, &[1, 2]);
        highway(&mut ds, 20, &[3, 4]);
        let indexed = run_class(&ds, Class::Highway);
        let scanned = run_class_with(&ds, Class::Highway, true);
        assert_eq!(summary(&indexed), summary(&scanned));
        assert!(indexed.is_empty(), "an end node over 10 m away is not reported");
    }

    #[test]
    fn connected_follows_a_chain_of_ways() {
        let mut ds = DataSet::default();
        // About 11 m per hop at the equator, so the whole chain fits the 4 x 10 m budget.
        node(&mut ds, 1, 0.0, 0.0);
        node(&mut ds, 2, 0.0, 0.0001);
        node(&mut ds, 3, 0.0001, 0.0001);
        node(&mut ds, 4, 0.0002, 0.0001);
        highway(&mut ds, 10, &[1, 2]);
        highway(&mut ds, 11, &[2, 3]);
        highway(&mut ds, 12, &[3, 4]);
        let projection = crate::proj::build_projection("+init=epsg:3857").expect("EPSG:3857");
        let way = ds.way(10).expect("way 10");
        assert!(connected(&ds, &projection, way, 0, 4, MINDIST));
    }

    #[test]
    fn connected_stops_at_the_detour_budget() {
        let mut ds = DataSet::default();
        // About 44 m per hop, over the 40 m budget after one step.
        node(&mut ds, 1, 0.0, 0.0);
        node(&mut ds, 2, 0.0, 0.0004);
        node(&mut ds, 3, 0.0004, 0.0004);
        node(&mut ds, 4, 0.0008, 0.0004);
        highway(&mut ds, 10, &[1, 2]);
        highway(&mut ds, 11, &[2, 3]);
        highway(&mut ds, 12, &[3, 4]);
        let projection = crate::proj::build_projection("+init=epsg:3857").expect("EPSG:3857");
        let way = ds.way(10).expect("way 10");
        assert!(!connected(&ds, &projection, way, 0, 4, MINDIST));
    }
}
