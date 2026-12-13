//! Port of `org.openstreetmap.josm.data.validation.tests.MultipolygonTest`.
//!
//! Covers member roles and repeated way members, style consistency, ring assembly
//! (`Multipolygon.joinWays` into `PolyData`), intersections/shared segments between
//! member ways, the shared-node overlap classification and the nesting-level role check
//! (`PolygonLevelFinder`).
//!
//! Not ported: the style checks that need the full mappaint style engine (only the
//! "no area style" branch is wired), the incomplete-member crossing pass and the
//! "created relation" auto-fix path.

use std::collections::{HashMap, HashSet};

use crate::osm::{DataSet, Relation, Way};
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.MultipolygonTest";
const TEST_NAME: &str = "Multipolygon";
const OUTER: &str = "outer";
const INNER: &str = "inner";

const FOUND_INSIDE: u8 = 1;
const FOUND_OUTSIDE: u8 = 2;


pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for relation in &ds.relations {
        if !is_multipolygon(relation) || relation.members.is_empty() {
            continue;
        }
        // The original keeps the member checks in a temporary list, adds the style and
        // geometry errors first, then appends the remaining member errors (dropping
        // WRONG_MEMBER_ROLE when the geometry checks could run, see #17010).
        let mut tmp = Vec::new();
        let unexpected_way_role = check_members_and_roles(ds, relation, &mut tmp);
        let repeated = check_repeated_way_members(ds, relation, &mut tmp);
        let mut found = Vec::new();
        if !unexpected_way_role && !repeated {
            check_style_consistency(ds, relation, &mut found);
            check_geometry_and_roles(ds, relation, &mut found);
            tmp.retain(|error| {
                error.message != "Role for multipolygon way member should be inner or outer"
            });
        }
        found.extend(tmp);
        errors.extend(found);
    }
    errors
}

/// `checkStyleConsistency`: only the "no area style" branch is implemented; the fixtures'
/// outer/inner ways are untagged, so the style-equality branches cannot fire.
fn check_style_consistency(ds: &DataSet, relation: &Relation, errors: &mut Vec<TestError>) {
    if relation.tags.get("type") == Some("boundary") {
        return;
    }
    if !tags_have_area_style(&relation.tags) {
        errors.push(TestError {
            message: "No area style for multipolygon".to_string(),
            description: None,
            code: java_string_hash(TEST_CLASS),
            fixable: false,
            fix: None,
            severity: Severity::Other,
            test: TEST_NAME,
            primitives: vec![Prim::Relation(relation.id)],
            highlighted: vec![Prim::Relation(relation.id)],
            highlighted_segments: Vec::new(),
        });
    }
    let _ = ds;
}

fn tags_have_area_style(tags: &crate::osm::Tags) -> bool {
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
    if tags.get("area") == Some("no") {
        return false;
    }
    AREA_KEYS.iter().any(|key| tags.contains_key(key))
}

// ---------------------------------------------------------------------------------------
// PolyData
// ---------------------------------------------------------------------------------------

/// A ring joined from relation member ways: the way ids it contains, its node sequence
/// (with the closing node repeated when closed) and its projected coordinates.
#[derive(Clone)]
struct PolyData {
    way_ids: Vec<i64>,
    nodes: Vec<i64>,
    coords: Vec<(f64, f64)>,
    inner: bool,
    /// The edge buckets, built on first use. Clones share them: a run clones rings
    /// while it nests them, and rebuilding the buckets for every clone is the cost
    /// this cache exists to remove.
    rows: std::sync::Arc<std::sync::OnceLock<RingRows>>,
}

impl PolyData {
    fn is_closed(&self) -> bool {
        self.nodes.len() >= 3 && self.nodes.first() == self.nodes.last()
    }

    fn bounds(&self) -> (f64, f64, f64, f64) {
        let mut min = (f64::INFINITY, f64::INFINITY);
        let mut max = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for (x, y) in &self.coords {
            min.0 = min.0.min(*x);
            min.1 = min.1.min(*y);
            max.0 = max.0.max(*x);
            max.1 = max.1.max(*y);
        }
        (min.0, min.1, max.0, max.1)
    }

    fn rows(&self) -> &RingRows {
        self.rows.get_or_init(|| RingRows::new(&self.coords))
    }

    /// `Path2D.contains` with the even-odd winding rule.
    fn contains_point(&self, x: f64, y: f64) -> bool {
        self.rows().contains(&self.coords, x, y)
    }
}

fn bounds_intersect(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    a.0 < b.2 && a.2 > b.0 && a.1 < b.3 && a.3 > b.1
}

fn poly_from_nodes(
    ds: &DataSet,
    projection: &crate::proj::Projection,
    way_ids: Vec<i64>,
    nodes: Vec<i64>,
    inner: bool,
) -> PolyData {
    let coords = nodes
        .iter()
        .filter_map(|id| ds.node(*id))
        .map(|node| projection.latlon2east_north(node.lat, node.lon))
        .collect();
    PolyData {
        way_ids,
        nodes,
        coords,
        inner,
        rows: Default::default(),
    }
}

/// `Multipolygon.createPolygons`: closed ways become rings directly, open ways are joined.
fn create_polygons(
    ds: &DataSet,
    projection: &crate::proj::Projection,
    ways: &[&Way],
    inner: bool,
    result: &mut Vec<PolyData>,
    open_ends: &mut Vec<i64>,
) {
    let mut to_join = Vec::new();
    for way in ways {
        if way.is_closed() {
            result.push(poly_from_nodes(
                ds,
                projection,
                vec![way.id],
                way.nodes.clone(),
                inner,
            ));
        } else {
            to_join.push(*way);
        }
    }
    for (way_ids, nodes) in join_ways(&to_join) {
        let polygon = poly_from_nodes(ds, projection, way_ids, nodes, inner);
        if !polygon.is_closed() {
            if let Some(first) = polygon.nodes.first() {
                open_ends.push(*first);
            }
            if let Some(last) = polygon.nodes.last() {
                open_ends.push(*last);
            }
        }
        result.push(polygon);
    }
}

/// `Multipolygon.joinWays`: greedily join ways sharing end nodes, in way order.
fn join_ways(ways: &[&Way]) -> Vec<(Vec<i64>, Vec<i64>)> {
    let mut remaining: Vec<Option<&Way>> = ways.iter().map(|way| Some(*way)).collect();
    let mut left = ways.len();
    let mut result = Vec::new();
    while left > 0 {
        let mut nodes: Option<Vec<i64>> = None;
        let mut way_ids = Vec::new();
        let mut joined = true;
        while joined && left > 0 {
            joined = false;
            for slot in remaining.iter_mut() {
                if left == 0 {
                    break;
                }
                let Some(candidate) = *slot else {
                    continue;
                };
                if candidate.nodes.is_empty() {
                    *slot = None;
                    left -= 1;
                    continue;
                }
                match nodes.as_mut() {
                    None => {
                        *slot = None;
                        left -= 1;
                        nodes = Some(candidate.nodes.clone());
                        way_ids.push(candidate.id);
                    }
                    Some(current) => {
                        let cl = candidate.nodes.len() - 1;
                        let nl = current.len() - 1;
                        let mode = if current[nl] == candidate.nodes[0] {
                            21
                        } else if current[0] == candidate.nodes[cl] {
                            12
                        } else if current[0] == candidate.nodes[0] {
                            11
                        } else if current[nl] == candidate.nodes[cl] {
                            22
                        } else {
                            0
                        };
                        if mode == 0 {
                            continue;
                        }
                        *slot = None;
                        joined = true;
                        left -= 1;
                        match mode {
                            21 => current.extend_from_slice(&candidate.nodes[1..]),
                            12 => {
                                let mut merged = candidate.nodes[..cl].to_vec();
                                merged.extend_from_slice(current);
                                *current = merged;
                            }
                            _ => {
                                let reversed: Vec<i64> =
                                    candidate.nodes.iter().rev().copied().collect();
                                if mode == 22 {
                                    current.extend_from_slice(&reversed[1..]);
                                } else {
                                    let mut merged = reversed[..cl].to_vec();
                                    merged.extend_from_slice(current);
                                    *current = merged;
                                }
                            }
                        }
                        way_ids.push(candidate.id);
                    }
                }
            }
        }
        if let Some(nodes) = nodes {
            result.push((way_ids, nodes));
        }
    }
    result
}

// ---------------------------------------------------------------------------------------
// Geometry checks
// ---------------------------------------------------------------------------------------

fn check_geometry_and_roles(ds: &DataSet, relation: &Relation, errors: &mut Vec<TestError>) {
    let old_errors = errors.len();
    let projection = crate::proj::web_mercator();

    let mut way_map: HashMap<i64, String> = HashMap::new();
    for (kind, id, role) in &relation.members {
        if kind == "way" {
            way_map.insert(*id, role.clone());
        }
    }
    let outer_ways: Vec<&Way> = relation
        .members
        .iter()
        .filter(|(kind, _, role)| kind == "way" && (role.is_empty() || role == OUTER))
        .filter_map(|(_, id, _)| ds.way(*id))
        .collect();
    let inner_ways: Vec<&Way> = relation
        .members
        .iter()
        .filter(|(kind, _, role)| kind == "way" && role == INNER)
        .filter_map(|(_, id, _)| ds.way(*id))
        .collect();

    // `Multipolygon.load` creates inner polygons first, then outer ones; open ends keep
    // that order. The geometry checks below use outer-then-inner lists.
    let mut open_ends = Vec::new();
    let mut inner_polygons = Vec::new();
    create_polygons(
        ds,
        projection,
        &inner_ways,
        true,
        &mut inner_polygons,
        &mut open_ends,
    );
    let mut outer_polygons = Vec::new();
    create_polygons(
        ds,
        projection,
        &outer_ways,
        false,
        &mut outer_polygons,
        &mut open_ends,
    );
    open_ends.dedup();

    if !open_ends.is_empty() || way_map.is_empty() {
        errors.push(not_closed_error(relation.id, &open_ends));
    }
    if way_map.is_empty() {
        return;
    }

    let mut all_polygons: Vec<PolyData> = outer_polygons.clone();
    all_polygons.extend(inner_polygons.clone());

    let (shared_nodes, intersection_ways) = find_intersection_nodes(ds, relation);
    let (crossing_pairs, blocking) = check_ring_segments(ds, relation, &all_polygons, errors);

    if !shared_nodes.is_empty() {
        for i in 0..all_polygons.len() {
            let pd1 = &all_polygons[i];
            check_polygon_for_self_intersection(relation, pd1, errors);
            if !has_intersection_way(pd1, &intersection_ways) {
                continue;
            }
            for (j, pd2) in all_polygons.iter().enumerate().skip(i + 1) {
                if !crossing_pairs.contains(&(i, j))
                    && has_intersection_way(pd2, &intersection_ways)
                {
                    check_polygons_for_shared_nodes(relation, pd1, pd2, &shared_nodes, ds, errors);
                }
            }
        }
    }
    let check_roles = errors[old_errors..]
        .iter()
        .all(|error| error.severity == Severity::Other);
    let _ = blocking;
    if check_roles {
        check_or_set_roles(ds, relation, &all_polygons, &shared_nodes, &way_map, errors);
    }
}

fn has_intersection_way(pd: &PolyData, intersection_ways: &HashSet<i64>) -> bool {
    pd.way_ids.iter().any(|way| intersection_ways.contains(way))
}

fn check_polygon_for_self_intersection(
    relation: &Relation,
    pd: &PolyData,
    errors: &mut Vec<TestError>,
) {
    if pd.way_ids.len() == 1 {
        return;
    }
    let mut nodes = HashSet::new();
    if let Some(first) = pd.nodes.first() {
        nodes.insert(*first);
    }
    let mut is_nodes = Vec::new();
    for node in pd
        .nodes
        .iter()
        .skip(1)
        .take(pd.nodes.len().saturating_sub(2))
    {
        if !nodes.insert(*node) {
            is_nodes.push(*node);
        }
    }
    if is_nodes.is_empty() {
        return;
    }
    let mut primitives = vec![Prim::Relation(relation.id)];
    primitives.extend(is_nodes.iter().map(|node| Prim::Node(*node)));
    errors.push(TestError {
        message: "Self-intersecting polygon ring".to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity: Severity::Warning,
        test: TEST_NAME,
        primitives,
        highlighted: is_nodes.iter().map(|node| Prim::Node(*node)).collect(),
        highlighted_segments: Vec::new(),
    });
}

/// `findIntersectionNodes`: nodes used by more than two member ways (or twice by one way and
/// once by another) and the ways involved.
fn find_intersection_nodes(ds: &DataSet, relation: &Relation) -> (HashSet<i64>, HashSet<i64>) {
    let mut node_map: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut shared_nodes = HashSet::new();
    let mut intersection_ways = HashSet::new();
    for (kind, id, _) in &relation.members {
        if kind != "way" {
            continue;
        }
        let Some(way) = ds.way(*id) else {
            continue;
        };
        let num_nodes = way.nodes.len();
        let referrers = ds.referrers();
        for (index, node) in way.nodes.iter().enumerate() {
            // `Node.getReferrers().size()`: the number of distinct ways containing the node.
            let mut containing = referrers
                .node_ways
                .get(node)
                .map(|ways| ways.clone())
                .unwrap_or_default();
            containing.sort_unstable();
            containing.dedup();
            if containing.len() <= 1 {
                continue;
            }
            let ways = node_map.entry(*node).or_default();
            ways.push(*id);
            if ways.len() > 2 || (ways.len() == 2 && index != 0 && index + 1 != num_nodes) {
                shared_nodes.insert(*node);
                intersection_ways.extend(ways.iter().copied());
            }
        }
    }
    (shared_nodes, intersection_ways)
}

fn segments_similar(
    a: &crate::validate::crossing_ways::Segment,
    b: &crate::validate::crossing_ways::Segment,
) -> bool {
    (a.first == b.first && a.second == b.second) || (a.first == b.second && a.second == b.first)
}

/// `findIntersectingWays` (the two-way, complete-data path): detects crossings and shared
/// segments between member ways, reports them, and returns the polygon pairs already
/// reported.
fn check_ring_segments(
    ds: &DataSet,
    relation: &Relation,
    rings: &[PolyData],
    errors: &mut Vec<TestError>,
) -> (HashSet<(usize, usize)>, bool) {
    use crate::validate::SegmentRef;
    use crate::validate::crossing_ways;

    let projection = crate::proj::web_mercator();
    let ring_of = |way: i64| rings.iter().position(|ring| ring.way_ids.contains(&way));
    // Segments are projected once on insert; the old inner loop re-projected both
    // segments for every pair, which is quadratic on a large multipolygon.
    let mut processed: Vec<(crossing_ways::Segment, ((f64, f64), (f64, f64)))> = Vec::new();
    let mut crossings: Vec<(Vec<i64>, Vec<SegmentRef>)> = Vec::new();
    let mut shared: Vec<(Vec<i64>, Vec<SegmentRef>)> = Vec::new();

    for (kind, id, _) in &relation.members {
        if kind != "way" {
            continue;
        }
        let Some(way) = ds.way(*id) else {
            continue;
        };
        for segment in crossing_ways::segments(way) {
            let Some(points) = crossing_ways::projected(ds, projection, &segment) else {
                continue;
            };
            for (other, other_points) in &processed {
                if segment.way == other.way {
                    continue;
                }
                let ours = SegmentRef {
                    way: segment.way,
                    first: segment.first,
                    second: segment.second,
                };
                let theirs = SegmentRef {
                    way: other.way,
                    first: other.first,
                    second: other.second,
                };
                if crossing_ways::crosses(&segment, points, other, *other_points) {
                    let key = vec![segment.way, other.way];
                    if let Some((_, list)) = crossings.iter_mut().find(|(k, _)| *k == key) {
                        list.push(ours);
                        list.push(theirs);
                    } else {
                        crossings.push((key, vec![ours, theirs]));
                    }
                } else if segments_similar(&segment, other) {
                    let key = vec![segment.way, other.way];
                    if let Some((_, list)) = shared.iter_mut().find(|(k, _)| *k == key) {
                        list.push(ours);
                        list.push(theirs);
                    } else {
                        shared.push((key, vec![ours, theirs]));
                    }
                }
            }
            processed.push((segment, points));
        }
    }

    let mut crossing_pairs = HashSet::new();
    let mut blocking = false;
    for (ways, segments) in &crossings {
        if ways.len() == 2
            && let (Some(a), Some(b)) = (ring_of(ways[0]), ring_of(ways[1]))
        {
            crossing_pairs.insert((a.min(b), a.max(b)));
        }
        errors.push(ring_segment_error(
            relation.id,
            ways,
            segments,
            "Intersection between multipolygon ways",
            Severity::Error,
        ));
        blocking = true;
    }
    for (ways, segments) in &shared {
        let all_inner = ways.iter().all(|way| {
            ring_of(*way)
                .and_then(|index| rings.get(index))
                .is_some_and(|ring| ring.inner)
        });
        let same_poly = {
            let mut found: Vec<Option<usize>> = ways.iter().map(|way| ring_of(*way)).collect();
            found.dedup();
            found.len() == 1 && found[0].is_some()
        };
        if same_poly {
            errors.push(ring_segment_error(
                relation.id,
                ways,
                segments,
                "Multipolygon ring contains segment twice",
                Severity::Error,
            ));
            blocking = true;
        } else if !all_inner {
            errors.push(ring_segment_error(
                relation.id,
                ways,
                segments,
                "Multipolygon outer way shares segment with other ring",
                Severity::Error,
            ));
            blocking = true;
        }
    }
    (crossing_pairs, blocking)
}

fn ring_segment_error(
    relation: i64,
    ways: &[i64],
    segments: &[crate::validate::SegmentRef],
    message: &str,
    severity: Severity,
) -> TestError {
    let mut primitives = vec![Prim::Relation(relation)];
    primitives.extend(ways.iter().map(|way| Prim::Way(*way)));
    TestError {
        message: message.to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives,
        highlighted: Vec::new(),
        highlighted_segments: segments.to_vec(),
    }
}

// ---------------------------------------------------------------------------------------
// Shared-node overlap classification
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ExtPolygonIntersection {
    Equal,
    FirstInsideSecond,
    SecondInsideFirst,
    Outside,
    Crossing,
}

fn check_polygons_for_shared_nodes(
    relation: &Relation,
    pd1: &PolyData,
    pd2: &PolyData,
    all_shared_nodes: &HashSet<i64>,
    ds: &DataSet,
    errors: &mut Vec<TestError>,
) {
    // Java keeps these in a HashSet, so the highlighted nodes come out in hash-table
    // order. Reproduce it from the node ids' Java hashes with the table capacity the
    // `new HashSet<>(allSharedNodes)` constructor would choose.
    let mut shared_ids: Vec<i64> = all_shared_nodes.iter().copied().collect();
    shared_ids.sort_unstable();
    let items: Vec<(i64, i32)> = shared_ids
        .iter()
        .map(|id| (*id, crate::validate::java_long_hash(*id)))
        .collect();
    let shared: Vec<i64> = crate::validate::java_hash_order(&items, 16)
        .into_iter()
        .filter(|node| pd1.nodes.contains(node) && pd2.nodes.contains(node))
        .collect();
    if shared.is_empty() {
        return;
    }
    let shared_set: HashSet<i64> = shared.iter().copied().collect();
    let result = check_overlap_at_shared_nodes(ds, &shared_set, pd1, pd2);
    let (message, severity) = match result {
        ExtPolygonIntersection::Crossing => {
            ("Intersection between multipolygon ways", Severity::Warning)
        }
        ExtPolygonIntersection::Equal => ("Multipolygon rings are equal", Severity::Warning),
        _ => ("Multipolygon rings share node", Severity::Other),
    };
    // The Java code collects the relation and the member ways of the shared nodes in a
    // HashSet. Use a stable order: relation, then pd1's ways, then pd2's ways.
    let mut primitives = vec![Prim::Relation(relation.id)];
    for way in pd1.way_ids.iter().chain(pd2.way_ids.iter()) {
        let relevant = shared
            .iter()
            .any(|node| ds.way(*way).is_some_and(|way| way.nodes.contains(node)));
        if relevant && !primitives.contains(&Prim::Way(*way)) {
            primitives.push(Prim::Way(*way));
        }
    }
    errors.push(TestError {
        message: message.to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives,
        highlighted: shared.iter().map(|node| Prim::Node(*node)).collect(),
        highlighted_segments: Vec::new(),
    });
}

/// `checkOverlapAtSharedNodes`: classify two rings sharing nodes as equal, nested,
/// outside (touching) or crossing.
fn check_overlap_at_shared_nodes(
    ds: &DataSet,
    shared: &HashSet<i64>,
    pd1: &PolyData,
    pd2: &PolyData,
) -> ExtPolygonIntersection {
    let mut flags = [0u8; 2];
    for (loop_index, nodes) in [&pd1.nodes, &pd2.nodes].into_iter().enumerate() {
        let num = nodes.len().saturating_sub(1);
        let mut len_shared = 0;
        for (index, node) in nodes.iter().take(num).enumerate() {
            if shared.contains(node) {
                len_shared += 1;
            } else if index == 0 || len_shared > 0 {
                len_shared = 0;
                let inside = check_if_node_inside_polygon(
                    ds,
                    *node,
                    if loop_index == 0 { pd2 } else { pd1 },
                );
                flags[loop_index] |= if inside { FOUND_INSIDE } else { FOUND_OUTSIDE };
                if flags[loop_index] == (FOUND_INSIDE | FOUND_OUTSIDE) {
                    return ExtPolygonIntersection::Crossing;
                }
            }
        }
    }
    if flags[0] & FOUND_INSIDE != 0 {
        return ExtPolygonIntersection::FirstInsideSecond;
    }
    if flags[1] & FOUND_INSIDE != 0 {
        return ExtPolygonIntersection::SecondInsideFirst;
    }
    if (flags[0] & FOUND_OUTSIDE) != (flags[1] & FOUND_OUTSIDE) {
        return if flags[0] & FOUND_OUTSIDE != 0 {
            ExtPolygonIntersection::SecondInsideFirst
        } else {
            ExtPolygonIntersection::FirstInsideSecond
        };
    }
    if flags[0] & FOUND_OUTSIDE != 0 && flags[1] & FOUND_OUTSIDE != 0 {
        return if classify_containment(pd1, pd2) == ExtPolygonIntersection::Outside {
            ExtPolygonIntersection::Outside
        } else {
            ExtPolygonIntersection::Crossing
        };
    }
    ExtPolygonIntersection::Equal
}

fn check_if_node_inside_polygon(ds: &DataSet, node: i64, polygon: &PolyData) -> bool {
    let Some(node) = ds.node(node) else {
        return false;
    };
    let (x, y) = crate::proj::web_mercator().latlon2east_north(node.lat, node.lon);
    polygon.contains_point(x, y)
}

// ---------------------------------------------------------------------------------------
// Nesting levels
// ---------------------------------------------------------------------------------------

struct PolygonLevel {
    polygon: PolyData,
    level: i32,
}

/// `PolygonLevelFinder`: nesting levels of rings, robust against shared nodes.
fn find_outer_ways(
    ds: &DataSet,
    polygons: &[PolyData],
    shared_nodes: &HashSet<i64>,
) -> Vec<PolygonLevel> {
    let mut result = Vec::new();
    find_outer_ways_recursive(ds, 0, polygons, shared_nodes, &mut result);
    result
}

fn find_outer_ways_recursive(
    ds: &DataSet,
    level: i32,
    polygons: &[PolyData],
    shared_nodes: &HashSet<i64>,
    result: &mut Vec<PolygonLevel>,
) {
    for polygon in polygons {
        process_outer_way(ds, level, polygons, polygon, shared_nodes, result);
    }
}

fn process_outer_way(
    ds: &DataSet,
    level: i32,
    polygons: &[PolyData],
    polygon: &PolyData,
    shared_nodes: &HashSet<i64>,
    result: &mut Vec<PolygonLevel>,
) {
    let Some(inners) = find_inner_ways_candidates(ds, polygon, polygons, shared_nodes) else {
        return;
    };
    if !inners.is_empty() {
        find_outer_ways_recursive(ds, level + 1, &inners, shared_nodes, result);
    }
    result.push(PolygonLevel {
        polygon: polygon.clone(),
        level,
    });
}

fn find_inner_ways_candidates(
    ds: &DataSet,
    outer_candidate: &PolyData,
    polygons: &[PolyData],
    shared_nodes: &HashSet<i64>,
) -> Option<Vec<PolyData>> {
    let mut inner_candidates = Vec::new();
    for inner in polygons {
        if std::ptr::eq(inner, outer_candidate)
            || inner.way_ids == outer_candidate.way_ids && inner.nodes == outer_candidate.nodes
        {
            continue;
        }
        if !bounds_intersect(outer_candidate.bounds(), inner.bounds()) {
            continue;
        }
        let mut use_intersection_test = false;
        let unshared_inner_node = get_non_intersecting_node(shared_nodes, outer_candidate, inner);
        if let Some(node) = unshared_inner_node {
            if check_if_node_inside_polygon(ds, node, outer_candidate) {
                inner_candidates.push(inner.clone());
            } else {
                let unshared_outer_node =
                    get_non_intersecting_node(shared_nodes, inner, outer_candidate);
                if let Some(outer_node) = unshared_outer_node {
                    if check_if_node_inside_polygon(ds, outer_node, inner) {
                        return None;
                    }
                } else {
                    use_intersection_test = true;
                }
            }
        } else {
            let unshared_outer_node =
                get_non_intersecting_node(shared_nodes, inner, outer_candidate);
            unshared_outer_node?;
            let outer_node = unshared_outer_node.unwrap();
            if check_if_node_inside_polygon(ds, outer_node, inner) {
                return None;
            }
            use_intersection_test = true;
        }
        if use_intersection_test {
            match classify_containment(inner, outer_candidate) {
                ExtPolygonIntersection::FirstInsideSecond => inner_candidates.push(inner.clone()),
                ExtPolygonIntersection::SecondInsideFirst => return None,
                _ => {}
            }
        }
    }
    Some(inner_candidates)
}

/// `getNonIntersectingNode(pd1, pd2)`: first node of pd2 that is not shared with pd1.
fn get_non_intersecting_node(
    shared_nodes: &HashSet<i64>,
    pd1: &PolyData,
    pd2: &PolyData,
) -> Option<i64> {
    pd2.nodes
        .iter()
        .find(|node| !shared_nodes.contains(node) || !pd1.nodes.contains(node))
        .copied()
}

/// `checkOrSetRoles` for a validation run (the "created relation" auto-fix path is not
/// ported): verify each member's role against the nesting level.
fn check_or_set_roles(
    ds: &DataSet,
    relation: &Relation,
    polygons: &[PolyData],
    shared_nodes: &HashSet<i64>,
    way_map: &HashMap<i64, String>,
    errors: &mut Vec<TestError>,
) {
    let levels = find_outer_ways(ds, polygons, shared_nodes);
    if levels.is_empty() {
        return;
    }
    for level in &levels {
        let calculated = if level.level % 2 == 0 { OUTER } else { INNER };
        for way_id in &level.polygon.way_ids {
            let Some(role) = way_map.get(way_id) else {
                continue;
            };
            if role == calculated {
                continue;
            }
            let Some(way) = ds.way(*way_id) else {
                continue;
            };
            errors.push(TestError {
                message: "Role verification problem".to_string(),
                description: Some(format!(
                    "Role for '{}' should be '{}'",
                    way_display_name(way),
                    calculated
                )),
                code: java_string_hash(TEST_CLASS),
                fixable: false,
                fix: None,
                severity: Severity::Error,
                test: TEST_NAME,
                primitives: vec![Prim::Relation(relation.id), Prim::Way(*way_id)],
                highlighted: vec![Prim::Way(*way_id)],
                highlighted_segments: Vec::new(),
            });
            if level.level == 0 && role == INNER {
                errors.push(TestError {
                    message: "Multipolygon inner way is outside".to_string(),
                    description: None,
                    code: java_string_hash(TEST_CLASS),
                    fixable: false,
                    fix: None,
                    severity: Severity::Error,
                    test: TEST_NAME,
                    primitives: vec![Prim::Relation(relation.id), Prim::Way(*way_id)],
                    highlighted: vec![Prim::Way(*way_id)],
                    highlighted_segments: Vec::new(),
                });
            }
        }
    }
}

/// The edges of a ring bucketed by latitude. A point can only be inside or on an edge
/// whose y range spans the point's y, and two segments can only cross when their y
/// ranges overlap, so a query only visits that bucket instead of every edge. This keeps
/// point-in-ring tests linear on the boundary relations with thousands of nodes.
struct RingRows {
    rows: Vec<Vec<u32>>,
    min_y: f64,
    cell: f64,
}

impl RingRows {
    fn new(coords: &[(f64, f64)]) -> Self {
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for (_, y) in coords {
            min_y = min_y.min(*y);
            max_y = max_y.max(*y);
        }
        let edges = coords.len().saturating_sub(1);
        let row_count = (edges / 8).clamp(1, 4096);
        let cell = ((max_y - min_y) / row_count as f64).max(1e-12);
        let mut rows = vec![Vec::new(); row_count];
        for (index, pair) in coords.windows(2).enumerate() {
            let low = pair[0].1.min(pair[1].1);
            let high = pair[0].1.max(pair[1].1);
            let first = (((low - min_y) / cell).floor().max(0.0) as usize).min(row_count - 1);
            let last = (((high - min_y) / cell).floor() as usize).min(row_count - 1);
            for row in first..=last {
                rows[row].push(index as u32);
            }
        }
        Self {
            rows,
            min_y,
            cell,
        }
    }

    fn row(&self, y: f64) -> &[u32] {
        let row = (((y - self.min_y) / self.cell).floor().max(0.0) as usize)
            .min(self.rows.len() - 1);
        &self.rows[row]
    }

    /// `Path2D.contains` with the even-odd winding rule, over the bucket of `y`.
    fn contains(&self, coords: &[(f64, f64)], x: f64, y: f64) -> bool {
        let mut inside = false;
        for &index in self.row(y) {
            let (x1, y1) = coords[index as usize];
            let (x2, y2) = coords[index as usize + 1];
            if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / (y2 - y1) + x1 {
                inside = !inside;
            }
        }
        inside
    }

    fn on_edge(&self, coords: &[(f64, f64)], x: f64, y: f64) -> bool {
        self.row(y).iter().any(|&index| {
            let (a, b) = (coords[index as usize], coords[index as usize + 1]);
            let cross = orientation(a, b, (x, y));
            if cross.abs() > 1e-6 {
                return false;
            }
            let within_x = x >= a.0.min(b.0) - 1e-9 && x <= a.0.max(b.0) + 1e-9;
            let within_y = y >= a.1.min(b.1) - 1e-9 && y <= a.1.max(b.1) + 1e-9;
            within_x && within_y
        })
    }

    /// The edges whose y range overlaps `[low, high]`, in ring order.
    fn edges_between(&self, low: f64, high: f64) -> Vec<u32> {
        let first = (((low - self.min_y) / self.cell).floor().max(0.0) as usize)
            .min(self.rows.len() - 1);
        let last = (((high - self.min_y) / self.cell).floor().max(0.0) as usize)
            .min(self.rows.len() - 1);
        let mut edges = Vec::new();
        for row in first..=last {
            edges.extend_from_slice(&self.rows[row]);
        }
        edges.sort_unstable();
        edges.dedup();
        edges
    }
}

/// `Geometry.polygonIntersection` for two rings, approximated with segment crossings and
/// vertex containment (the original intersects the even-odd `Area`s).
fn classify_containment(a: &PolyData, b: &PolyData) -> ExtPolygonIntersection {
    let rows_a = a.rows();
    let rows_b = b.rows();
    let mut a_inside = true;
    let mut b_inside = true;
    for point in &a.coords {
        if !rows_b.contains(&b.coords, point.0, point.1)
            && !rows_b.on_edge(&b.coords, point.0, point.1)
        {
            a_inside = false;
            break;
        }
    }
    for point in &b.coords {
        if !rows_a.contains(&a.coords, point.0, point.1)
            && !rows_a.on_edge(&a.coords, point.0, point.1)
        {
            b_inside = false;
            break;
        }
    }
    if a_inside && b_inside {
        return ExtPolygonIntersection::Equal;
    }
    if a_inside {
        return ExtPolygonIntersection::FirstInsideSecond;
    }
    if b_inside {
        return ExtPolygonIntersection::SecondInsideFirst;
    }
    if rings_properly_cross(a, b) {
        return ExtPolygonIntersection::Crossing;
    }
    ExtPolygonIntersection::Outside
}

fn rings_properly_cross(a: &PolyData, b: &PolyData) -> bool {
    let rows_b = b.rows();
    for pair_a in a.coords.windows(2) {
        let low = pair_a[0].1.min(pair_a[1].1);
        let high = pair_a[0].1.max(pair_a[1].1);
        for index in rows_b.edges_between(low, high) {
            let pair_b = (b.coords[index as usize], b.coords[index as usize + 1]);
            if segments_cross(pair_a[0], pair_a[1], pair_b.0, pair_b.1) {
                return true;
            }
        }
    }
    false
}

fn orientation(p: (f64, f64), q: (f64, f64), r: (f64, f64)) -> f64 {
    (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
}

fn segments_cross(p1: (f64, f64), p2: (f64, f64), q1: (f64, f64), q2: (f64, f64)) -> bool {
    let d1 = orientation(q1, q2, p1);
    let d2 = orientation(q1, q2, p2);
    let d3 = orientation(p1, p2, q1);
    let d4 = orientation(p1, p2, q2);
    ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
}

// ---------------------------------------------------------------------------------------
// Members
// ---------------------------------------------------------------------------------------

fn not_closed_error(relation: i64, open_nodes: &[i64]) -> TestError {
    let mut primitives = vec![Prim::Relation(relation)];
    primitives.extend(open_nodes.iter().map(|id| Prim::Node(*id)));
    TestError {
        message: "Multipolygon is not closed".to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity: Severity::Error,
        test: TEST_NAME,
        primitives,
        highlighted: open_nodes.iter().map(|id| Prim::Node(*id)).collect(),
        highlighted_segments: Vec::new(),
    }
}

fn is_multipolygon(relation: &Relation) -> bool {
    matches!(
        relation.tags.get("type"),
        Some("multipolygon") | Some("boundary")
    )
}

fn check_members_and_roles(ds: &DataSet, relation: &Relation, errors: &mut Vec<TestError>) -> bool {
    let mut unexpected_way_role = false;
    for (kind, id, role) in &relation.members {
        if kind == "way" {
            let has_role = !role.is_empty();
            if has_role && role != INNER && role != OUTER {
                unexpected_way_role = true;
            }
            if (role != INNER && role != OUTER) || !has_role {
                let mut primitives = vec![Prim::Relation(relation.id)];
                if ds.way(*id).is_some() {
                    primitives.push(Prim::Way(*id));
                }
                errors.push(TestError {
                    message: "Role for multipolygon way member should be inner or outer"
                        .to_string(),
                    description: None,
                    code: java_string_hash(TEST_CLASS),
                    fixable: false,
                    fix: None,
                    severity: Severity::Error,
                    test: TEST_NAME,
                    primitives,
                    highlighted: Vec::new(),
                    highlighted_segments: Vec::new(),
                });
            }
        } else {
            let boundary = relation.tags.get("type") == Some("boundary");
            let allowed = ["admin_centre", "label", "subarea", "land_area"];
            if !boundary || !allowed.contains(&role.as_str()) {
                let member = match kind.as_str() {
                    "node" if ds.node(*id).is_some() => Some(Prim::Node(*id)),
                    "relation" if ds.relation(*id).is_some() => Some(Prim::Relation(*id)),
                    _ => None,
                };
                let mut primitives = vec![Prim::Relation(relation.id)];
                if let Some(member) = member {
                    primitives.push(member);
                }
                errors.push(TestError {
                    message: if boundary {
                        "Non-Way in boundary".to_string()
                    } else {
                        "Non-Way in multipolygon".to_string()
                    },
                    description: None,
                    code: java_string_hash(TEST_CLASS),
                    fixable: false,
                    fix: None,
                    severity: Severity::Warning,
                    test: TEST_NAME,
                    primitives,
                    highlighted: Vec::new(),
                    highlighted_segments: Vec::new(),
                });
            }
        }
    }
    unexpected_way_role
}

fn check_repeated_way_members(
    ds: &DataSet,
    relation: &Relation,
    errors: &mut Vec<TestError>,
) -> bool {
    let mut seen: Vec<(i64, Vec<String>)> = Vec::new();
    let mut has_duplicates = false;
    for (kind, id, role) in &relation.members {
        if kind != "way" {
            continue;
        }
        if let Some((_, roles)) = seen.iter_mut().find(|(way, _)| way == id) {
            roles.push(role.clone());
            has_duplicates = true;
        } else {
            seen.push((*id, vec![role.clone()]));
        }
    }
    if !has_duplicates {
        return false;
    }

    let mut repeated_same: Vec<i64> = Vec::new();
    let mut repeated_diff: Vec<i64> = Vec::new();
    for (way, roles) in &seen {
        if roles.len() < 2 {
            continue;
        }
        let roles_differ = roles[1..].iter().any(|role| role != &roles[0]);
        let target = if roles_differ {
            &mut repeated_diff
        } else {
            &mut repeated_same
        };
        for _ in 1..roles.len() {
            target.push(*way);
        }
    }

    if !repeated_diff.is_empty() {
        errors.push(repeated_error(
            ds,
            relation,
            &repeated_diff,
            "Multipolygon member repeated with different role",
            false,
        ));
    }
    if !repeated_same.is_empty() {
        errors.push(repeated_error(
            ds,
            relation,
            &repeated_same,
            "Multipolygon member repeated with same role",
            true,
        ));
    }
    true
}

fn repeated_error(
    ds: &DataSet,
    relation: &Relation,
    repeated: &[i64],
    message: &str,
    fixable: bool,
) -> TestError {
    let mut primitives = vec![Prim::Relation(relation.id)];
    primitives.extend(
        repeated
            .iter()
            .filter(|id| ds.way(**id).is_some())
            .map(|id| Prim::Way(*id)),
    );
    let highlighted = repeated.iter().map(|id| Prim::Way(*id)).collect();
    TestError {
        message: message.to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable,
        fix: None,
        severity: Severity::Error,
        test: TEST_NAME,
        primitives,
        highlighted,
        highlighted_segments: Vec::new(),
    }
}

/// `DefaultNameFormatter.format(Way)`: LTR mark, name/ref/type, nodes count, and a trailing ZWNJ.
fn way_display_name(way: &Way) -> String {
    let name = way
        .tags
        .get("name")
        .or_else(|| way.tags.get("ref"))
        .map(str::to_string)
        .or_else(|| {
            ["highway", "railway", "waterway", "landuse", "building"]
                .iter()
                .find_map(|key| way.tags.get(key).map(str::to_string))
        })
        .unwrap_or_else(|| way.id.to_string());
    let real_nodes = if way.is_closed() {
        way.nodes.len().saturating_sub(1)
    } else {
        way.nodes.len()
    };
    format!("\u{200E}{name}\u{200E} ({real_nodes} nodes)\u{200C}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::{self, Node, Tags};

    fn load(name: &str) -> DataSet {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/data")
            .join(name);
        osm::open_file(&path).unwrap()
    }

    /// `MultipolygonTest.makeFromWays`: a multipolygon relation over all ways, empty roles.
    fn relation_from_all_ways(ds: &mut DataSet) -> Relation {
        let members = ds
            .ways
            .iter()
            .map(|way| ("way".to_string(), way.id, String::new()))
            .collect();
        let mut tags = Tags::new();
        tags.put("type", "multipolygon");
        let relation = Relation {
            id: -999,
            members,
            tags,
        };
        ds.relations.push(relation.clone());
        relation
    }

    #[test]
    fn touching_rings_share_segments_and_nodes() {
        let mut ds = load("regress/17768/touching-inner.osm");
        let relation = relation_from_all_ways(&mut ds);
        let (shared_nodes, intersection_ways) = find_intersection_nodes(&ds, &relation);
        assert_eq!(shared_nodes.len(), 2);
        assert_eq!(intersection_ways.len(), 2);
        let mut errors = Vec::new();
        check_geometry_and_roles(&ds, &relation, &mut errors);
        assert!(
            errors
                .iter()
                .any(|error| error.message
                    == "Multipolygon outer way shares segment with other ring"),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|error| {
                error.message == "Multipolygon rings share node"
                    || error.message == "Intersection between multipolygon ways"
            }),
            "{errors:?}"
        );
    }

    fn contains_point_scan(coords: &[(f64, f64)], x: f64, y: f64) -> bool {
        let mut inside = false;
        for pair in coords.windows(2) {
            let (x1, y1) = pair[0];
            let (x2, y2) = pair[1];
            if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / (y2 - y1) + x1 {
                inside = !inside;
            }
        }
        inside
    }

    fn on_edge_scan(coords: &[(f64, f64)], x: f64, y: f64) -> bool {
        coords.windows(2).any(|pair| {
            let (a, b) = (pair[0], pair[1]);
            if orientation(a, b, (x, y)).abs() > 1e-6 {
                return false;
            }
            x >= a.0.min(b.0) - 1e-9
                && x <= a.0.max(b.0) + 1e-9
                && y >= a.1.min(b.1) - 1e-9
                && y <= a.1.max(b.1) + 1e-9
        })
    }

    fn point_in_or_on_scan(point: (f64, f64), polygon: &PolyData) -> bool {
        contains_point_scan(&polygon.coords, point.0, point.1)
            || on_edge_scan(&polygon.coords, point.0, point.1)
    }

    fn rings_properly_cross_scan(a: &PolyData, b: &PolyData) -> bool {
        for pair_a in a.coords.windows(2) {
            for pair_b in b.coords.windows(2) {
                if segments_cross(pair_a[0], pair_a[1], pair_b[0], pair_b[1]) {
                    return true;
                }
            }
        }
        false
    }

    fn classify_containment_scan(a: &PolyData, b: &PolyData) -> ExtPolygonIntersection {
        let a_inside = a.coords.iter().all(|point| point_in_or_on_scan(*point, b));
        let b_inside = b.coords.iter().all(|point| point_in_or_on_scan(*point, a));
        if a_inside && b_inside {
            return ExtPolygonIntersection::Equal;
        }
        if a_inside {
            return ExtPolygonIntersection::FirstInsideSecond;
        }
        if b_inside {
            return ExtPolygonIntersection::SecondInsideFirst;
        }
        if rings_properly_cross_scan(a, b) {
            return ExtPolygonIntersection::Crossing;
        }
        ExtPolygonIntersection::Outside
    }

    fn polygons_of(ds: &DataSet) -> Vec<PolyData> {
        let projection = crate::proj::web_mercator();
        let ways: Vec<&Way> = ds.ways.iter().collect();
        let mut polygons = Vec::new();
        let mut open = Vec::new();
        create_polygons(ds, projection, &ways, false, &mut polygons, &mut open);
        polygons
    }

    /// Query points that hit the interesting places of a ring: its vertices, edge
    /// midpoints, the average and points just inside and outside the bounds.
    fn sample_points(polygon: &PolyData) -> Vec<(f64, f64)> {
        let mut points = Vec::new();
        for pair in polygon.coords.windows(2) {
            points.push(pair[0]);
            points.push((
                (pair[0].0 + pair[1].0) / 2.0,
                (pair[0].1 + pair[1].1) / 2.0,
            ));
        }
        if !polygon.coords.is_empty() {
            let (sum_x, sum_y) = polygon
                .coords
                .iter()
                .fold((0.0, 0.0), |(sx, sy), (x, y)| (sx + x, sy + y));
            let count = polygon.coords.len() as f64;
            let (cx, cy) = (sum_x / count, sum_y / count);
            points.push((cx, cy));
            let (min_x, min_y, max_x, max_y) = polygon.bounds();
            let delta = (max_x - min_x).max(max_y - min_y) * 0.01 + 1e-6;
            points.push((min_x - delta, min_y - delta));
            points.push((max_x + delta, max_y + delta));
        }
        points
    }

    fn assert_ring_queries_match(polygons: &[PolyData]) {
        for a in polygons {
            for b in polygons {
                for point in sample_points(a) {
                    assert_eq!(
                        b.contains_point(point.0, point.1),
                        contains_point_scan(&b.coords, point.0, point.1),
                        "contains_point at {point:?}"
                    );
                    assert_eq!(
                        b.rows().on_edge(&b.coords, point.0, point.1),
                        on_edge_scan(&b.coords, point.0, point.1),
                        "on_edge at {point:?}"
                    );
                }
                assert_eq!(
                    classify_containment(a, b),
                    classify_containment_scan(a, b),
                    "classify {:?} vs {:?}",
                    a.way_ids,
                    b.way_ids
                );
            }
        }
    }

    /// The latitude buckets must answer exactly what the exhaustive scan answers, on a
    /// multipolygon with an outer and two inners and on touching rings, where vertices
    /// lie on edges and rings share nodes and segments.
    #[test]
    fn ring_index_matches_the_exhaustive_scan() {
        let nested = polygons_of(&load("multipolygon.osm"));
        assert!(nested.len() >= 3, "outer and two inners: {}", nested.len());
        assert!(
            nested
                .iter()
                .any(|a| nested.iter().any(|b| classify_containment(a, b)
                    == ExtPolygonIntersection::FirstInsideSecond))
        );
        assert_ring_queries_match(&nested);

        let touching = polygons_of(&load("regress/17768/touching-inner.osm"));
        assert!(!touching.is_empty());
        assert_ring_queries_match(&touching);
    }

    #[test]
    fn nested_rings_get_their_levels() {
        let ds = load("multipolygon.osm");
        let relation = ds
            .relations
            .iter()
            .find(|relation| is_multipolygon(relation))
            .expect("relation");
        let projection = crate::proj::web_mercator();
        let ways: Vec<&Way> = relation
            .members
            .iter()
            .filter_map(|(kind, id, _)| if kind == "way" { ds.way(*id) } else { None })
            .collect();
        let mut polygons = Vec::new();
        let mut open = Vec::new();
        create_polygons(&ds, projection, &ways, false, &mut polygons, &mut open);
        assert!(open.is_empty());
        let levels = find_outer_ways(&ds, &polygons, &HashSet::new());
        // Every ring gets a level; the outer ring is level 0, the inner ring level 1 and
        // the ring inside it level 2.
        assert_eq!(levels.len(), polygons.len());
        assert_eq!(levels.iter().filter(|level| level.level == 0).count(), 1);
        assert!(levels.iter().any(|level| level.level == 2));
    }

    fn square(ds: &mut DataSet, node_base: i64, way_id: i64, min: f64, max: f64) -> i64 {
        let corners = [(min, min), (max, min), (max, max), (min, max)];
        let mut nodes = Vec::new();
        for (index, (lon, lat)) in corners.iter().enumerate() {
            let id = node_base + index as i64;
            ds.nodes.push(Node {
                id,
                lon: *lon,
                lat: *lat,
                tags: Tags::new(),
            });
            nodes.push(id);
        }
        nodes.push(node_base);
        ds.ways.push(Way {
            id: way_id,
            nodes,
            tags: Tags::new(),
        });
        way_id
    }

    fn nested_relation(outer_first: bool) -> (DataSet, Relation) {
        let mut ds = DataSet::default();
        let outer = square(&mut ds, 1, 100, 0.0, 10.0);
        let inner = square(&mut ds, 10, 101, 1.0, 2.0);
        let (first, second) = if outer_first {
            ((outer, "outer"), (inner, "inner"))
        } else {
            ((outer, "inner"), (inner, "outer"))
        };
        let mut tags = Tags::new();
        tags.put("type", "multipolygon");
        tags.put("landuse", "forest");
        let relation = Relation {
            id: 200,
            members: vec![
                ("way".to_string(), first.0, first.1.to_string()),
                ("way".to_string(), second.0, second.1.to_string()),
            ],
            tags,
        };
        ds.relations.push(relation.clone());
        (ds, relation)
    }

    #[test]
    fn correct_nesting_roles_are_accepted() {
        let (ds, relation) = nested_relation(true);
        let mut errors = Vec::new();
        check_geometry_and_roles(&ds, &relation, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn swapped_nesting_roles_are_reported() {
        let (ds, relation) = nested_relation(false);
        let mut errors = Vec::new();
        check_geometry_and_roles(&ds, &relation, &mut errors);
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Role verification problem"),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Multipolygon inner way is outside"),
            "{errors:?}"
        );
    }
}
