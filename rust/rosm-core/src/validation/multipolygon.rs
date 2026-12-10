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

use crate::model::{DataSet, Relation, Tags, Way};

use super::crossing_ways::{self, Segment};
use super::{Fix, Primitive, Severity, ValidationError, project_web_mercator};

const TEST_NAME: &str = "Multipolygon";
const OUTER: &str = "outer";
const INNER: &str = "inner";

const FOUND_INSIDE: u8 = 1;
const FOUND_OUTSIDE: u8 = 2;

pub(super) fn run(data: &DataSet) -> Vec<ValidationError> {
    let by_node = super::ways_by_node(data);
    let mut errors = Vec::new();
    for relation in data.relations.values() {
        if !is_multipolygon(relation) || relation.members.is_empty() {
            continue;
        }
        // The original keeps the member checks in a temporary list, adds the style and
        // geometry errors first, then appends the remaining member errors (dropping
        // WRONG_MEMBER_ROLE when the geometry checks could run, see #17010).
        let mut tmp = Vec::new();
        let unexpected_way_role = check_members_and_roles(data, relation, &mut tmp);
        let repeated = check_repeated_way_members(data, relation, &mut tmp);
        let mut found = Vec::new();
        if !unexpected_way_role && !repeated {
            if super::has_incomplete_members(data, relation) {
                // JOSM only runs the incomplete-member intersection pass here; the
                // style and geometry checks would guess at missing members.
                check_incomplete_intersections(data, relation, &mut found);
            } else {
                check_style_consistency(data, relation, &mut found);
                check_geometry_and_roles(data, relation, &by_node, &mut found);
                tmp.retain(|error| {
                    error.message != "Role for multipolygon way member should be inner or outer"
                });
            }
        }
        found.extend(tmp);
        errors.extend(found);
    }
    errors
}

fn error(
    message: impl Into<String>,
    description: Option<String>,
    severity: Severity,
    primitives: Vec<Primitive>,
) -> ValidationError {
    ValidationError::new(TEST_NAME, message, description, severity, primitives)
}

/// `checkStyleConsistency`: the default mappaint style's area style is
/// approximated by the first area tag family (JOSM's `ElemStyles` returns an
/// `AreaElement` per selector; comparing the family is the same answer for the
/// styles the default style sheet defines). Only when the style is known can
/// the inner/outer equality checks fire.
fn check_style_consistency(
    data: &DataSet,
    relation: &Relation,
    errors: &mut Vec<ValidationError>,
) {
    if relation.tags.get("type") == Some("boundary") {
        return;
    }
    let Some(style) = area_style_key(&relation.tags, true) else {
        errors.push(error(
            "No area style for multipolygon",
            None,
            Severity::Other,
            vec![Primitive::Relation(relation.id)],
        ));
        return;
    };
    for member in &relation.members {
        if member.kind != "way" {
            continue;
        }
        let Some(way) = data.way(member.id) else {
            continue;
        };
        let outer = member.role.is_empty() || member.role == OUTER;
        let inner = member.role == INNER;
        if !(outer || inner) {
            continue;
        }
        if inner && way.is_closed() {
            if area_style_key(&way.tags, false).as_deref() == Some(style.as_str()) {
                errors.push(error(
                    "With the currently used mappaint style the style for inner way equals the multipolygon style",
                    None,
                    Severity::Other,
                    vec![Primitive::Relation(relation.id), Primitive::Way(way.id)],
                ));
            }
            continue;
        }
        if !outer || !way_is_area(way) {
            continue;
        }
        let Some(outer_style) = area_style_key(&way.tags, false) else {
            continue;
        };
        if outer_style != style {
            errors.push(error(
                "With the currently used mappaint style the style for outer way mismatches the area style",
                None,
                Severity::Other,
                vec![Primitive::Relation(relation.id), Primitive::Way(way.id)],
            ));
        } else {
            errors.push(error(
                "Area style on outer way",
                None,
                Severity::Warning,
                vec![Primitive::Relation(relation.id), Primitive::Way(way.id)],
            ));
        }
    }
}

/// `Way.isArea()`: closed with at least three distinct nodes.
fn way_is_area(way: &Way) -> bool {
    if !way.is_closed() {
        return false;
    }
    let mut first: Option<i64> = None;
    let mut second: Option<i64> = None;
    for node in &way.nodes[1..way.nodes.len().saturating_sub(1)] {
        if *node == way.nodes[0] {
            continue;
        }
        match first {
            None => first = Some(*node),
            Some(value) if value == *node => {}
            Some(_) => {
                second = Some(*node);
                break;
            }
        }
    }
    second.is_some()
}

/// The area style family the default mappaint style selects, in the style's
/// precedence order. `None` means the primitive has no area style.
fn area_style_key(tags: &Tags, relation: bool) -> Option<String> {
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
        "piste:type",
        "highway",
    ];
    if tags.get("area") == Some("no") {
        return None;
    }
    for key in AREA_KEYS {
        let Some(value) = tags.get(key) else {
            continue;
        };
        // A multipolygon relation is an area by definition; a closed way
        // only takes the area style when it is explicitly one (or a value the
        // default style renders as an area).
        if *key == "highway"
            && !relation
            && tags.get("area") != Some("yes")
            && !["pedestrian", "services", "rest_area"].contains(&value)
        {
            continue;
        }
        if *key == "waterway"
            && !["riverbank", "dam", "dock", "boatyard", "fuel"].contains(&value)
        {
            continue;
        }
        return Some(format!("{key}={value}"));
    }
    None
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

    /// `Path2D.contains` with the even-odd winding rule.
    fn contains_point(&self, x: f64, y: f64) -> bool {
        let mut inside = false;
        for pair in self.coords.windows(2) {
            let (x1, y1) = pair[0];
            let (x2, y2) = pair[1];
            if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / (y2 - y1) + x1 {
                inside = !inside;
            }
        }
        inside
    }
}

fn bounds_intersect(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    a.0 < b.2 && a.2 > b.0 && a.1 < b.3 && a.3 > b.1
}

fn poly_from_nodes(ds: &DataSet, way_ids: Vec<i64>, nodes: Vec<i64>, inner: bool) -> PolyData {
    let coords = nodes
        .iter()
        .filter_map(|id| ds.node(*id))
        .map(|node| project_web_mercator(node.lat, node.lon))
        .collect();
    PolyData {
        way_ids,
        nodes,
        coords,
        inner,
    }
}

/// `Multipolygon.createPolygons`: closed ways become rings directly, open ways are joined.
fn create_polygons(
    ds: &DataSet,
    ways: &[&Way],
    inner: bool,
    result: &mut Vec<PolyData>,
    open_ends: &mut Vec<i64>,
) {
    let mut to_join = Vec::new();
    for way in ways {
        if way.is_closed() {
            result.push(poly_from_nodes(ds, vec![way.id], way.nodes.clone(), inner));
        } else {
            to_join.push(*way);
        }
    }
    for (way_ids, nodes) in join_ways(&to_join) {
        let polygon = poly_from_nodes(ds, way_ids, nodes, inner);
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

fn check_geometry_and_roles(
    ds: &DataSet,
    relation: &Relation,
    by_node: &HashMap<i64, Vec<&Way>>,
    errors: &mut Vec<ValidationError>,
) {
    let old_errors = errors.len();

    let mut way_map: HashMap<i64, String> = HashMap::new();
    for member in &relation.members {
        if member.kind == "way" {
            way_map.insert(member.id, member.role.clone());
        }
    }
    let outer_ways: Vec<&Way> = relation
        .members
        .iter()
        .filter(|member| member.kind == "way" && (member.role.is_empty() || member.role == OUTER))
        .filter_map(|member| ds.way(member.id))
        .collect();
    let inner_ways: Vec<&Way> = relation
        .members
        .iter()
        .filter(|member| member.kind == "way" && member.role == INNER)
        .filter_map(|member| ds.way(member.id))
        .collect();

    // `Multipolygon.load` creates inner polygons first, then outer ones; open ends keep
    // that order. The geometry checks below use outer-then-inner lists.
    let mut open_ends = Vec::new();
    let mut inner_polygons = Vec::new();
    create_polygons(ds, &inner_ways, true, &mut inner_polygons, &mut open_ends);
    let mut outer_polygons = Vec::new();
    create_polygons(ds, &outer_ways, false, &mut outer_polygons, &mut open_ends);
    open_ends.dedup();

    if !open_ends.is_empty() || way_map.is_empty() {
        errors.push(not_closed_error(relation.id, &open_ends));
    }
    if way_map.is_empty() {
        return;
    }

    let mut all_polygons: Vec<PolyData> = outer_polygons;
    all_polygons.extend(inner_polygons);

    let (shared_nodes, intersection_ways) = find_intersection_nodes(ds, relation, by_node);
    let (crossing_pairs, _blocking) = check_ring_segments(ds, relation, &all_polygons, errors);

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
    errors: &mut Vec<ValidationError>,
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
    let mut primitives = vec![Primitive::Relation(relation.id)];
    primitives.extend(is_nodes.iter().map(|node| Primitive::Node(*node)));
    errors.push(error(
        "Self-intersecting polygon ring",
        None,
        Severity::Warning,
        primitives,
    ));
}

/// `findIntersectionNodes`: nodes used by more than two member ways (or twice by one way and
/// once by another) and the ways involved.
///
/// The node referrer count comes from the run-wide parent index; scanning every way for
/// every member node is quadratic and takes minutes on a country extract.
fn find_intersection_nodes(
    ds: &DataSet,
    relation: &Relation,
    by_node: &HashMap<i64, Vec<&Way>>,
) -> (HashSet<i64>, HashSet<i64>) {
    let mut node_map: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut shared_nodes = HashSet::new();
    let mut intersection_ways = HashSet::new();
    for member in &relation.members {
        if member.kind != "way" {
            continue;
        }
        let Some(way) = ds.way(member.id) else {
            continue;
        };
        let num_nodes = way.nodes.len();
        for (index, node) in way.nodes.iter().enumerate() {
            let referrers = by_node.get(node).map_or(0, Vec::len);
            if referrers <= 1 {
                continue;
            }
            let ways = node_map.entry(*node).or_default();
            ways.push(member.id);
            if ways.len() > 2 || (ways.len() == 2 && index != 0 && index + 1 != num_nodes) {
                shared_nodes.insert(*node);
                intersection_ways.extend(ways.iter().copied());
            }
        }
    }
    (shared_nodes, intersection_ways)
}

fn segments_similar(a: &Segment, b: &Segment) -> bool {
    (a.first == b.first && a.second == b.second) || (a.first == b.second && a.second == b.first)
}

/// JOSM's `findIntersectingWaysIncomplete`: the same crossing/shared-segment
/// scan, but over the present member ways of a relation with missing members.
/// It reports crossings and outer-ring shared segments only.
fn check_incomplete_intersections(
    ds: &DataSet,
    relation: &Relation,
    errors: &mut Vec<ValidationError>,
) {
    let outer: HashSet<i64> = relation
        .members
        .iter()
        .filter(|member| member.kind == "way" && (member.role.is_empty() || member.role == OUTER))
        .map(|member| member.id)
        .collect();
    let mut grid = crossing_ways::SegmentGrid::default();
    let mut near = Vec::new();
    let mut processed: Vec<Segment> = Vec::new();
    let mut unlocated: Vec<Segment> = Vec::new();
    let mut crossings: Vec<(i64, i64)> = Vec::new();
    let mut shared: Vec<(i64, i64)> = Vec::new();
    let mut add = |list: &mut Vec<(i64, i64)>, a: i64, b: i64| {
        let pair = (a.min(b), a.max(b));
        if !list.contains(&pair) {
            list.push(pair);
        }
    };
    for member in &relation.members {
        if member.kind != "way" {
            continue;
        }
        let Some(way) = ds.way(member.id) else {
            continue;
        };
        for segment in crossing_ways::segments(way) {
            let located = crossing_ways::projected(ds, &segment);
            if let Some((a, b)) = located {
                grid.candidates(a, b, &mut near);
                for &index in &near {
                    let other = grid.segment(index);
                    if segment.way == other.segment().way {
                        continue;
                    }
                    if crossing_ways::crosses(&segment, (a, b), other.segment(), other.points()) {
                        add(&mut crossings, segment.way, other.segment().way);
                    } else if segments_similar(&segment, other.segment()) {
                        add(&mut shared, segment.way, other.segment().way);
                    }
                }
                for other in &unlocated {
                    if segment.way != other.way && segments_similar(&segment, other) {
                        add(&mut shared, segment.way, other.way);
                    }
                }
                grid.insert(segment, a, b);
            } else {
                for other in &processed {
                    if segment.way != other.way && segments_similar(&segment, other) {
                        add(&mut shared, segment.way, other.way);
                    }
                }
                unlocated.push(segment);
            }
            processed.push(segment);
        }
    }
    for (a, b) in crossings {
        errors.push(ring_segment_error(
            relation.id,
            &[a, b],
            "Intersection between multipolygon ways",
            Severity::Error,
        ));
    }
    for (a, b) in shared {
        if outer.contains(&a) || outer.contains(&b) {
            errors.push(ring_segment_error(
                relation.id,
                &[a, b],
                "Multipolygon outer way shares segment with other ring",
                Severity::Error,
            ));
        }
    }
}

/// `findIntersectingWays` (the two-way, complete-data path): detects crossings and shared
/// segments between member ways, reports them, and returns the polygon pairs already
/// reported.
fn check_ring_segments(
    ds: &DataSet,
    relation: &Relation,
    rings: &[PolyData],
    errors: &mut Vec<ValidationError>,
) -> (HashSet<(usize, usize)>, bool) {
    let ring_of = |way: i64| rings.iter().position(|ring| ring.way_ids.contains(&way));
    let mut grid = crossing_ways::SegmentGrid::default();
    let mut near = Vec::new();
    let mut processed: Vec<Segment> = Vec::new();
    let mut unlocated: Vec<Segment> = Vec::new();
    let mut crossings: Vec<(Vec<i64>, ())> = Vec::new();
    let mut shared: Vec<(Vec<i64>, ())> = Vec::new();

    for member in &relation.members {
        if member.kind != "way" {
            continue;
        }
        let Some(way) = ds.way(member.id) else {
            continue;
        };
        for segment in crossing_ways::segments(way) {
            let located = crossing_ways::projected(ds, &segment);
            if let Some((a, b)) = located {
                grid.candidates(a, b, &mut near);
                for &index in &near {
                    let other = grid.segment(index);
                    if segment.way == other.segment().way {
                        continue;
                    }
                    if crossing_ways::crosses(&segment, (a, b), other.segment(), other.points()) {
                        let key = vec![segment.way, other.segment().way];
                        if !crossings.iter().any(|(k, _)| *k == key) {
                            crossings.push((key, ()));
                        }
                    } else if segments_similar(&segment, other.segment()) {
                        let key = vec![segment.way, other.segment().way];
                        if !shared.iter().any(|(k, _)| *k == key) {
                            shared.push((key, ()));
                        }
                    }
                }
                // A member segment whose node is missing cannot cross, but it
                // can still be the same node pair as this one.
                for other in &unlocated {
                    if segment.way != other.way && segments_similar(&segment, other) {
                        let key = vec![segment.way, other.way];
                        if !shared.iter().any(|(k, _)| *k == key) {
                            shared.push((key, ()));
                        }
                    }
                }
                grid.insert(segment, a, b);
            } else {
                // Compare an unlocatable segment with everything seen so far:
                // its only possible finding is a shared node pair.
                for other in &processed {
                    if segment.way != other.way && segments_similar(&segment, other) {
                        let key = vec![segment.way, other.way];
                        if !shared.iter().any(|(k, _)| *k == key) {
                            shared.push((key, ()));
                        }
                    }
                }
                unlocated.push(segment);
            }
            processed.push(segment);
        }
    }

    let mut crossing_pairs = HashSet::new();
    let mut blocking = false;
    for (ways, ()) in &crossings {
        if ways.len() == 2
            && let (Some(a), Some(b)) = (ring_of(ways[0]), ring_of(ways[1]))
        {
            crossing_pairs.insert((a.min(b), a.max(b)));
        }
        errors.push(ring_segment_error(
            relation.id,
            ways,
            "Intersection between multipolygon ways",
            Severity::Error,
        ));
        blocking = true;
    }
    for (ways, ()) in &shared {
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
                "Multipolygon ring contains segment twice",
                Severity::Error,
            ));
            blocking = true;
        } else if !all_inner {
            errors.push(ring_segment_error(
                relation.id,
                ways,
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
    message: &str,
    severity: Severity,
) -> ValidationError {
    let mut primitives = vec![Primitive::Relation(relation)];
    primitives.extend(ways.iter().map(|way| Primitive::Way(*way)));
    error(message, None, severity, primitives)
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
    errors: &mut Vec<ValidationError>,
) {
    let mut shared_ids: Vec<i64> = all_shared_nodes.iter().copied().collect();
    shared_ids.sort_unstable();
    let shared: Vec<i64> = shared_ids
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
    let mut primitives = vec![Primitive::Relation(relation.id)];
    for way in pd1.way_ids.iter().chain(pd2.way_ids.iter()) {
        let relevant = shared
            .iter()
            .any(|node| ds.way(*way).is_some_and(|way| way.nodes.contains(node)));
        if relevant && !primitives.contains(&Primitive::Way(*way)) {
            primitives.push(Primitive::Way(*way));
        }
    }
    errors.push(error(message, None, severity, primitives));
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
    let (x, y) = project_web_mercator(node.lat, node.lon);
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
            let outer_node = unshared_outer_node?;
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
    errors: &mut Vec<ValidationError>,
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
            errors.push(error(
                "Role verification problem",
                Some(format!(
                    "Role for '{}' should be '{}'",
                    way_display_name(way),
                    calculated
                )),
                Severity::Error,
                vec![Primitive::Relation(relation.id), Primitive::Way(*way_id)],
            ));
            if level.level == 0 && role == INNER {
                errors.push(error(
                    "Multipolygon inner way is outside",
                    None,
                    Severity::Error,
                    vec![Primitive::Relation(relation.id), Primitive::Way(*way_id)],
                ));
            }
        }
    }
}

/// `Geometry.polygonIntersection` for two rings, approximated with segment crossings and
/// vertex containment (the original intersects the even-odd `Area`s).
fn classify_containment(a: &PolyData, b: &PolyData) -> ExtPolygonIntersection {
    let mut a_inside = true;
    let mut b_inside = true;
    for point in &a.coords {
        if !point_in_or_on(*point, b) {
            a_inside = false;
            break;
        }
    }
    for point in &b.coords {
        if !point_in_or_on(*point, a) {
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
    for pair_a in a.coords.windows(2) {
        for pair_b in b.coords.windows(2) {
            if segments_cross(pair_a[0], pair_a[1], pair_b[0], pair_b[1]) {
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

fn point_in_or_on(point: (f64, f64), polygon: &PolyData) -> bool {
    if polygon.contains_point(point.0, point.1) {
        return true;
    }
    polygon.coords.windows(2).any(|pair| {
        let (a, b) = (pair[0], pair[1]);
        let cross = orientation(a, b, point);
        if cross.abs() > 1e-6 {
            return false;
        }
        let within_x = point.0 >= a.0.min(b.0) - 1e-9 && point.0 <= a.0.max(b.0) + 1e-9;
        let within_y = point.1 >= a.1.min(b.1) - 1e-9 && point.1 <= a.1.max(b.1) + 1e-9;
        within_x && within_y
    })
}

// ---------------------------------------------------------------------------------------
// Members
// ---------------------------------------------------------------------------------------

fn not_closed_error(relation: i64, open_nodes: &[i64]) -> ValidationError {
    let mut primitives = vec![Primitive::Relation(relation)];
    primitives.extend(open_nodes.iter().map(|id| Primitive::Node(*id)));
    error(
        "Multipolygon is not closed",
        None,
        Severity::Error,
        primitives,
    )
}

fn is_multipolygon(relation: &Relation) -> bool {
    matches!(
        relation.tags.get("type"),
        Some("multipolygon") | Some("boundary")
    )
}

fn check_members_and_roles(
    ds: &DataSet,
    relation: &Relation,
    errors: &mut Vec<ValidationError>,
) -> bool {
    let mut unexpected_way_role = false;
    for member in &relation.members {
        let role = member.role.as_str();
        if member.kind == "way" {
            let has_role = !role.is_empty();
            if has_role && role != INNER && role != OUTER {
                unexpected_way_role = true;
            }
            if (role != INNER && role != OUTER) || !has_role {
                let mut primitives = vec![Primitive::Relation(relation.id)];
                if ds.way(member.id).is_some() {
                    primitives.push(Primitive::Way(member.id));
                }
                errors.push(error(
                    "Role for multipolygon way member should be inner or outer",
                    None,
                    Severity::Error,
                    primitives,
                ));
            }
        } else {
            let boundary = relation.tags.get("type") == Some("boundary");
            let allowed = ["admin_centre", "label", "subarea", "land_area"];
            if !boundary || !allowed.contains(&role) {
                let member_primitive = match member.kind.as_str() {
                    "node" if ds.node(member.id).is_some() => Some(Primitive::Node(member.id)),
                    "relation" if ds.relation(member.id).is_some() => {
                        Some(Primitive::Relation(member.id))
                    }
                    _ => None,
                };
                let mut primitives = vec![Primitive::Relation(relation.id)];
                if let Some(member_primitive) = member_primitive {
                    primitives.push(member_primitive);
                }
                errors.push(error(
                    if boundary {
                        "Non-Way in boundary"
                    } else {
                        "Non-Way in multipolygon"
                    },
                    None,
                    Severity::Warning,
                    primitives,
                ));
            }
        }
    }
    unexpected_way_role
}

fn check_repeated_way_members(
    ds: &DataSet,
    relation: &Relation,
    errors: &mut Vec<ValidationError>,
) -> bool {
    let mut seen: Vec<(i64, Vec<String>)> = Vec::new();
    let mut has_duplicates = false;
    for member in &relation.members {
        if member.kind != "way" {
            continue;
        }
        if let Some((_, roles)) = seen.iter_mut().find(|(way, _)| *way == member.id) {
            roles.push(member.role.clone());
            has_duplicates = true;
        } else {
            seen.push((member.id, vec![member.role.clone()]));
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
) -> ValidationError {
    let mut primitives = vec![Primitive::Relation(relation.id)];
    primitives.extend(
        repeated
            .iter()
            .filter(|id| ds.way(**id).is_some())
            .map(|id| Primitive::Way(*id)),
    );
    let mut result = error(message, None, Severity::Error, primitives);
    if fixable {
        result.fixes.push(Fix::RemoveRepeatedRelationMembers {
            relation: relation.id,
            members: repeated.iter().map(|id| Primitive::Way(*id)).collect(),
        });
    }
    result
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
    use crate::model::{Member, Node, Tags};

    fn load(name: &str) -> DataSet {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join(name);
        crate::xml::read_file(&path).unwrap()
    }

    /// `MultipolygonTest.makeFromWays`: a multipolygon relation over all ways, empty roles.
    fn relation_from_all_ways(ds: &mut DataSet) -> Relation {
        let members = ds
            .ways
            .values()
            .map(|way| Member {
                kind: "way".to_string(),
                id: way.id,
                role: String::new(),
            })
            .collect();
        let mut tags = Tags::new();
        tags.put("type", "multipolygon");
        let relation = Relation {
            id: -999,
            members,
            tags,
            meta: Default::default(),
            deleted: false,
            modified: false,
        };
        ds.insert_relation(relation.clone());
        relation
    }

    #[test]
    fn touching_rings_share_segments_and_nodes() {
        let mut ds = load("regress/17768/touching-inner.osm");
        let relation = relation_from_all_ways(&mut ds);
        let by_node = crate::validation::ways_by_node(&ds);
        let (shared_nodes, intersection_ways) =
            find_intersection_nodes(&ds, &relation, &by_node);
        assert_eq!(shared_nodes.len(), 2);
        assert_eq!(intersection_ways.len(), 2);
        let mut errors = Vec::new();
        check_geometry_and_roles(&ds, &relation, &by_node, &mut errors);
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

    #[test]
    fn nested_rings_get_their_levels() {
        let ds = load("multipolygon.osm");
        let relation = ds
            .relations
            .values()
            .find(|relation| is_multipolygon(relation))
            .expect("relation");
        let ways: Vec<&Way> = relation
            .members
            .iter()
            .filter_map(|member| {
                if member.kind == "way" {
                    ds.way(member.id)
                } else {
                    None
                }
            })
            .collect();
        let mut polygons = Vec::new();
        let mut open = Vec::new();
        create_polygons(&ds, &ways, false, &mut polygons, &mut open);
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
            ds.insert_node(Node::new(id, *lat, *lon));
            nodes.push(id);
        }
        nodes.push(node_base);
        let mut way = Way::new(way_id);
        way.nodes = nodes;
        ds.insert_way(way);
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
        let mut relation = Relation::new(200);
        relation.members = vec![
            Member {
                kind: "way".to_string(),
                id: first.0,
                role: first.1.to_string(),
            },
            Member {
                kind: "way".to_string(),
                id: second.0,
                role: second.1.to_string(),
            },
        ];
        relation.tags = tags;
        ds.insert_relation(relation.clone());
        (ds, relation)
    }

    #[test]
    fn correct_nesting_roles_are_accepted() {
        let (ds, relation) = nested_relation(true);
        let by_node = crate::validation::ways_by_node(&ds);
        let mut errors = Vec::new();
        check_geometry_and_roles(&ds, &relation, &by_node, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn swapped_nesting_roles_are_reported() {
        let (ds, relation) = nested_relation(false);
        let by_node = crate::validation::ways_by_node(&ds);
        let mut errors = Vec::new();
        check_geometry_and_roles(&ds, &relation, &by_node, &mut errors);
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

    #[test]
    fn repeated_way_members_are_reported() {
        let mut ds = DataSet::default();
        let way = square(&mut ds, 1, 100, 0.0, 10.0);
        let mut relation = Relation::new(200);
        relation.members = vec![
            Member {
                kind: "way".to_string(),
                id: way,
                role: "outer".to_string(),
            },
            Member {
                kind: "way".to_string(),
                id: way,
                role: "outer".to_string(),
            },
        ];
        relation.tags.put("type", "multipolygon");
        ds.insert_relation(relation.clone());
        let mut errors = Vec::new();
        assert!(check_repeated_way_members(&ds, &relation, &mut errors));
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].message,
            "Multipolygon member repeated with same role"
        );
        assert!(matches!(
            errors[0].fixes.as_slice(),
            [Fix::RemoveRepeatedRelationMembers { relation: 200, .. }]
        ));
    }
    #[test]
    fn complete_style_checks_report_inner_equality_and_outer_mismatch() {
        let mut ds = DataSet::default();
        let outer = square(&mut ds, 1, 100, 0.0, 10.0);
        let inner = square(&mut ds, 10, 101, 1.0, 2.0);
        ds.way_mut(outer).unwrap().tags.put("natural", "grassland");
        ds.way_mut(inner).unwrap().tags.put("landuse", "meadow");
        let mut relation = Relation::new(200);
        relation.members = vec![
            Member {
                kind: "way".to_string(),
                id: outer,
                role: "outer".to_string(),
            },
            Member {
                kind: "way".to_string(),
                id: inner,
                role: "inner".to_string(),
            },
        ];
        relation.tags.put("type", "multipolygon");
        relation.tags.put("landuse", "meadow");
        ds.insert_relation(relation.clone());
        let mut errors = Vec::new();
        check_style_consistency(&ds, &relation, &mut errors);
        assert!(errors.iter().any(|error| error
            .message
            .contains("style for outer way mismatches the area style")));
        assert!(errors.iter().any(|error| error
            .message
            .contains("style for inner way equals the multipolygon style")));

        ds.way_mut(outer).unwrap().tags = Tags::new();
        ds.way_mut(outer).unwrap().tags.put("landuse", "meadow");
        let mut errors = Vec::new();
        check_style_consistency(&ds, &relation, &mut errors);
        assert!(errors
            .iter()
            .any(|error| error.message == "Area style on outer way"));
    }

    #[test]
    fn incomplete_relations_still_report_intersections() {
        let mut ds = DataSet::default();
        let first = square(&mut ds, 1, 100, 0.0, 10.0);
        let second = square(&mut ds, 10, 101, 5.0, 15.0);
        let mut relation = Relation::new(200);
        relation.members = vec![
            Member {
                kind: "way".to_string(),
                id: first,
                role: "outer".to_string(),
            },
            Member {
                kind: "way".to_string(),
                id: second,
                role: "outer".to_string(),
            },
            // Not in the data set: the relation is incomplete, so JOSM only
            // runs the intersection pass.
            Member {
                kind: "way".to_string(),
                id: 999,
                role: "outer".to_string(),
            },
        ];
        relation.tags.put("type", "multipolygon");
        relation.tags.put("landuse", "meadow");
        ds.insert_relation(relation.clone());
        assert!(crate::validation::has_incomplete_members(&ds, &relation));
        let errors = run(&ds);
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Intersection between multipolygon ways"),
            "{errors:?}"
        );
    }

}
