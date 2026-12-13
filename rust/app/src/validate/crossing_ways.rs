//! Port of `CrossingWays.SelfCrossing` and `CrossingWays.Ways`.
//!
//! Crossing detection uses the same EPSG:3857 EastNorth coordinates and the same
//! `Line2D.linesIntersect` predicate as the original, so segment touching/crossing agrees.
//! `CrossingWays.Boundaries` (boundary tags / multipolygons) is not ported yet.

use std::collections::HashMap;

use crate::osm::{DataSet, Tags, Way};
use crate::validate::{Prim, SegmentRef, Severity, TestError, java_string_hash};

const SELF_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.CrossingWays$SelfCrossing";
const WAYS_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.CrossingWays$Ways";
const BOUNDARIES_CLASS: &str =
    "org.openstreetmap.josm.data.validation.tests.CrossingWays$Boundaries";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Segment {
    pub way: i64,
    pub first: i64,
    pub second: i64,
}

/// Cell size of the segment lookup grid: JOSM's `OsmValidator.getGridDetail()`
/// of 0.01 on the EPSG:3857 plane, i.e. roughly 100 m cells.
const SEGMENT_GRID_DETAIL: f64 = 0.01;

#[derive(Clone, Copy)]
struct GridSegment {
    segment: Segment,
    a: (f64, f64),
    b: (f64, f64),
}

/// Uniform grid of the segments seen so far, so a new segment is only tested
/// against segments whose bounding box shares a cell. This replaces the
/// quadratic "compare with every processed segment" loop, which runs for hours
/// on a country extract. `segments` keeps insertion order, and candidates are
/// returned in that order, so the reported pairs stay in the same order as the
/// exhaustive scan.
#[derive(Default)]
struct SegmentGrid {
    cells: HashMap<(i64, i64), Vec<u32>>,
    segments: Vec<GridSegment>,
}

fn grid_cell(x: f64, y: f64) -> (i64, i64) {
    (
        (x * SEGMENT_GRID_DETAIL).floor() as i64,
        (y * SEGMENT_GRID_DETAIL).floor() as i64,
    )
}

impl SegmentGrid {
    /// Inserts a segment whose endpoints are already projected.
    fn insert(&mut self, segment: Segment, a: (f64, f64), b: (f64, f64)) {
        let min = grid_cell(a.0.min(b.0), a.1.min(b.1));
        let max = grid_cell(a.0.max(b.0), a.1.max(b.1));
        let index = self.segments.len() as u32;
        for row in min.1..=max.1 {
            for col in min.0..=max.0 {
                self.cells.entry((col, row)).or_default().push(index);
            }
        }
        self.segments.push(GridSegment { segment, a, b });
    }

    /// Indices of the previously inserted segments whose bounding box shares a
    /// cell with this segment, in insertion order and without duplicates.
    fn candidates(&self, a: (f64, f64), b: (f64, f64), out: &mut Vec<u32>) {
        out.clear();
        let min = grid_cell(a.0.min(b.0), a.1.min(b.1));
        let max = grid_cell(a.0.max(b.0), a.1.max(b.1));
        for row in min.1..=max.1 {
            for col in min.0..=max.0 {
                if let Some(list) = self.cells.get(&(col, row)) {
                    out.extend_from_slice(list);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
    }

    fn segment(&self, index: u32) -> &GridSegment {
        &self.segments[index as usize]
    }
}

/// Projected endpoints of one segment, or `None` when a node is missing.
pub(crate) fn projected(
    ds: &DataSet,
    projection: &crate::proj::Projection,
    segment: &Segment,
) -> Option<((f64, f64), (f64, f64))> {
    Some((
        east_north(ds, projection, segment.first)?,
        east_north(ds, projection, segment.second)?,
    ))
}

/// `intersects` on endpoints that the caller has already projected.
pub(crate) fn crosses(
    a: &Segment,
    a_points: ((f64, f64), (f64, f64)),
    b: &Segment,
    b_points: ((f64, f64), (f64, f64)),
) -> bool {
    if a.first == b.first || a.second == b.second || a.first == b.second || a.second == b.first {
        return false;
    }
    lines_intersect(a_points.0, a_points.1, b_points.0, b_points.1)
}

pub fn run_boundaries(ds: &DataSet) -> Vec<TestError> {
    let projection = projection();
    let mut candidates: Vec<i64> = Vec::new();
    for way in &ds.ways {
        if is_boundary_usable(way) {
            candidates.push(way.id);
        }
    }
    // `Boundaries.visit(Relation)` feeds every member way of every relation.
    for relation in &ds.relations {
        for (kind, id, _) in &relation.members {
            if kind == "way" && ds.way(*id).is_some() && !candidates.contains(id) {
                candidates.push(*id);
            }
        }
    }

    crate::validate::trace(&format!(
        "boundaries: {} candidate ways",
        candidates.len()
    ));
    let mut errors: Vec<TestError> = Vec::new();
    let mut seen: HashMap<Vec<i64>, usize> = HashMap::new();
    let mut grid = SegmentGrid::default();
    let mut near = Vec::new();
    for id in candidates {
        let Some(way) = ds.way(id) else {
            continue;
        };
        for segment in segments(way) {
            let Some((a, b)) = projected(ds, &projection, &segment) else {
                // A missing node can never intersect; leaving the segment out
                // of the grid is the same as never matching it.
                continue;
            };
            grid.candidates(a, b, &mut near);
            for &index in &near {
                let other = grid.segment(index);
                if !crosses(&segment, (a, b), &other.segment, (other.a, other.b)) {
                    continue;
                }
                if !share_boundary_tags(ds, segment.way, other.segment.way) {
                    continue;
                }
                let primitives = [segment.way, other.segment.way];
                if let Some(index) = seen.get(primitives.as_slice()) {
                    errors[*index].highlighted_segments.push(SegmentRef {
                        way: segment.way,
                        first: segment.first,
                        second: segment.second,
                    });
                    errors[*index].highlighted_segments.push(SegmentRef {
                        way: other.segment.way,
                        first: other.segment.first,
                        second: other.segment.second,
                    });
                } else {
                    seen.insert(primitives.to_vec(), errors.len());
                    errors.push(TestError {
                        message: "Crossing boundaries".to_string(),
                        description: None,
                        code: java_string_hash(BOUNDARIES_CLASS),
                        fixable: false,
                        fix: None,
                        severity: Severity::Warning,
                        test: "Crossing boundaries",
                        primitives: vec![Prim::Way(segment.way), Prim::Way(other.segment.way)],
                        highlighted: Vec::new(),
                        highlighted_segments: vec![
                            SegmentRef {
                                way: segment.way,
                                first: segment.first,
                                second: segment.second,
                            },
                            SegmentRef {
                                way: other.segment.way,
                                first: other.segment.first,
                                second: other.segment.second,
                            },
                        ],
                    });
                }
            }
            grid.insert(segment, a, b);
        }
    }
    errors
}

fn is_boundary_usable(way: &Way) -> bool {
    way.tags
        .get("boundary")
        .is_some_and(|value| value != "protected_area")
}

fn share_boundary_tags(ds: &DataSet, w1: i64, w2: i64) -> bool {
    let a = boundary_tags(ds, w1);
    let b = boundary_tags(ds, w2);
    a.iter().any(|value| b.contains(value))
}

fn boundary_tags(ds: &DataSet, way_id: i64) -> Vec<String> {
    let mut types = Vec::new();
    if let Some(way) = ds.way(way_id)
        && let Some(value) = way.tags.get("boundary")
    {
        types.push(value.to_string());
    }
    for relation in &ds.relations {
        if relation.tags.get("type") != Some("multipolygon") {
            continue;
        }
        if !relation
            .members
            .iter()
            .any(|(kind, id, _)| kind == "way" && *id == way_id)
        {
            continue;
        }
        if let Some(value) = relation.tags.get("boundary") {
            types.push(value.to_string());
        }
    }
    types.retain(|value| value != "protected_area");
    types
}

pub fn run_self_crossing(ds: &DataSet) -> Vec<TestError> {
    let projection = projection();
    let mut errors = Vec::new();
    for way in &ds.ways {
        // Fewer than four nodes is at most two segments, which only meet at a
        // shared node (the equality checks below skip those).
        if way.nodes.len() < 4 {
            continue;
        }
        // Project every node once; the pairwise loop below would otherwise
        // repeat the node lookup and projection for both segments.
        let points: Vec<Option<(f64, f64)>> = way
            .nodes
            .iter()
            .map(|id| east_north(ds, &projection, *id))
            .collect();
        let mut highlights: Vec<SegmentRef> = Vec::new();
        let mut found = false;
        for second in 1..way.nodes.len() - 1 {
            let (b, b_next) = (points[second], points[second + 1]);
            let (Some(b), Some(b_next)) = (b, b_next) else {
                continue;
            };
            let (min_x, max_x) = (b.0.min(b_next.0), b.0.max(b_next.0));
            let (min_y, max_y) = (b.1.min(b_next.1), b.1.max(b_next.1));
            for first in 0..second {
                if way.nodes[first] == way.nodes[second]
                    || way.nodes[first + 1] == way.nodes[second + 1]
                    || way.nodes[first] == way.nodes[second + 1]
                    || way.nodes[first + 1] == way.nodes[second]
                {
                    continue;
                }
                let (a, a_next) = (points[first], points[first + 1]);
                let (Some(a), Some(a_next)) = (a, a_next) else {
                    continue;
                };
                if a.0.min(a_next.0) <= max_x
                    && a.0.max(a_next.0) >= min_x
                    && a.1.min(a_next.1) <= max_y
                    && a.1.max(a_next.1) >= min_y
                    && lines_intersect(a, a_next, b, b_next)
                {
                    found = true;
                    highlights.push(SegmentRef {
                        way: way.id,
                        first: way.nodes[second],
                        second: way.nodes[second + 1],
                    });
                    highlights.push(SegmentRef {
                        way: way.id,
                        first: way.nodes[first],
                        second: way.nodes[first + 1],
                    });
                }
            }
        }
        if found {
            errors.push(TestError {
                message: "Self crossing ways".to_string(),
                description: None,
                code: java_string_hash(SELF_CLASS),
                fixable: false,
                fix: None,
                severity: Severity::Warning,
                test: "Self crossing ways",
                primitives: vec![Prim::Way(way.id)],
                highlighted: Vec::new(),
                highlighted_segments: highlights,
            });
        }
    }
    errors
}

pub fn run_ways(ds: &DataSet) -> Vec<TestError> {
    let projection = projection();
    let mut errors: Vec<TestError> = Vec::new();
    let mut seen: HashMap<Vec<i64>, usize> = HashMap::new();
    let mut grid = SegmentGrid::default();
    let mut near = Vec::new();
    for way in ds.ways.iter().filter(|way| is_primitive_usable(way)) {
        for segment in segments(way) {
            let Some((a, b)) = projected(ds, &projection, &segment) else {
                continue;
            };
            grid.candidates(a, b, &mut near);
            for &index in &near {
                let other = grid.segment(index);
                if !crosses(&segment, (a, b), &other.segment, (other.a, other.b)) {
                    continue;
                }
                if segment.way == other.segment.way
                    || ignore_way_segment_combination(ds, way, other.segment.way)
                {
                    continue;
                }
                let primitives = [segment.way, other.segment.way];
                if let Some(index) = seen.get(primitives.as_slice()) {
                    errors[*index].highlighted_segments.push(SegmentRef {
                        way: segment.way,
                        first: segment.first,
                        second: segment.second,
                    });
                    errors[*index].highlighted_segments.push(SegmentRef {
                        way: other.segment.way,
                        first: other.segment.first,
                        second: other.segment.second,
                    });
                } else {
                    let (message, code) = create_message(ds, segment.way, other.segment.way);
                    seen.insert(primitives.to_vec(), errors.len());
                    errors.push(TestError {
                        message: message.to_string(),
                        description: None,
                        code,
                        fixable: false,
                        fix: None,
                        severity: Severity::Warning,
                        test: "Crossing ways",
                        primitives: vec![Prim::Way(segment.way), Prim::Way(other.segment.way)],
                        highlighted: Vec::new(),
                        highlighted_segments: vec![
                            SegmentRef {
                                way: segment.way,
                                first: segment.first,
                                second: segment.second,
                            },
                            SegmentRef {
                                way: other.segment.way,
                                first: other.segment.first,
                                second: other.segment.second,
                            },
                        ],
                    });
                }
            }
            grid.insert(segment, a, b);
        }
    }
    errors
}

pub(crate) fn projection() -> crate::proj::Projection {
    crate::proj::build_projection("+init=epsg:3857").expect("EPSG:3857 projection")
}

pub(crate) fn segments(way: &Way) -> impl Iterator<Item = Segment> + '_ {
    way.nodes.windows(2).map(|pair| Segment {
        way: way.id,
        first: pair[0],
        second: pair[1],
    })
}

fn east_north(ds: &DataSet, projection: &crate::proj::Projection, id: i64) -> Option<(f64, f64)> {
    let node = ds.node(id)?;
    Some(projection.latlon2east_north(node.lat, node.lon))
}

pub(crate) fn intersects(
    ds: &DataSet,
    projection: &crate::proj::Projection,
    a: &Segment,
    b: &Segment,
) -> bool {
    if a.first == b.first || a.second == b.second || a.first == b.second || a.second == b.first {
        return false;
    }
    let (Some(a1), Some(a2), Some(b1), Some(b2)) = (
        east_north(ds, projection, a.first),
        east_north(ds, projection, a.second),
        east_north(ds, projection, b.first),
        east_north(ds, projection, b.second),
    ) else {
        return false;
    };
    lines_intersect(a1, a2, b1, b2)
}

/// `java.awt.geom.Line2D.linesIntersect`.
fn lines_intersect(
    (x1, y1): (f64, f64),
    (x2, y2): (f64, f64),
    (x3, y3): (f64, f64),
    (x4, y4): (f64, f64),
) -> bool {
    relative_ccw(x1, y1, x2, y2, x3, y3) * relative_ccw(x1, y1, x2, y2, x4, y4) <= 0
        && relative_ccw(x3, y3, x4, y4, x1, y1) * relative_ccw(x3, y3, x4, y4, x2, y2) <= 0
}

fn relative_ccw(x1: f64, y1: f64, x2: f64, y2: f64, px: f64, py: f64) -> i32 {
    let x2 = x2 - x1;
    let y2 = y2 - y1;
    let mut px = px - x1;
    let mut py = py - y1;
    let mut ccw = px * y2 - py * x2;
    if ccw == 0.0 {
        ccw = px * x2 + py * y2;
        if ccw > 0.0 {
            px -= x2;
            py -= y2;
            ccw = px * x2 + py * y2;
            if ccw < 0.0 {
                ccw = 0.0;
            }
        }
    }
    if ccw < 0.0 {
        -1
    } else if ccw > 0.0 {
        1
    } else {
        0
    }
}

fn is_primitive_usable(way: &Way) -> bool {
    let tags = &way.tags;
    !is_proposed_or_abandoned(tags)
        && (is_highway(tags)
            || tags.contains_key("waterway")
            || is_railway(tags)
            || is_coastline(tags)
            || is_building(tags)
            || tags.contains_key("barrier")
            || is_residential_area(tags))
}

fn is_building(tags: &Tags) -> bool {
    tags.get("building")
        .is_some_and(|value| value != "no" && value != "entrance")
}

fn is_residential_area(tags: &Tags) -> bool {
    tags.get("landuse") == Some("residential")
}

fn is_highway(tags: &Tags) -> bool {
    tags.get("highway")
        .is_some_and(|value| !["rest_area", "services", "bus_stop", "platform"].contains(&value))
}

fn is_railway(tags: &Tags) -> bool {
    tags.contains_key("railway") && !is_subway_or_tram_or_razed(tags)
}

fn is_subway_or_tram_or_razed(tags: &Tags) -> bool {
    let railway = tags.get("railway");
    railway.is_some_and(|value| ["subway", "tram", "razed"].contains(&value))
        || (railway == Some("construction") && tags.get("construction") == Some("tram"))
        || (railway == Some("disused") && tags.get("disused") == Some("tram"))
}

fn is_proposed_or_abandoned(tags: &Tags) -> bool {
    tags.get("highway") == Some("proposed")
        || matches!(tags.get("railway"), Some("proposed") | Some("abandoned"))
}

fn is_coastline(tags: &Tags) -> bool {
    matches!(tags.get("natural"), Some("water") | Some("coastline"))
        || tags.get("landuse") == Some("reservoir")
}

fn is_water_area(tags: &Tags) -> bool {
    tags.get("natural") == Some("water")
        || tags.get("waterway") == Some("riverbank")
        || tags.get("landuse") == Some("reservoir")
}

fn is_water_area_or_fairway(tags: &Tags) -> bool {
    is_water_area(tags) || tags.get("waterway") == Some("fairway")
}

fn get_layer(tags: &Tags) -> Option<&str> {
    tags.get("layer").filter(|layer| *layer != "0")
}

fn ignore_way_segment_combination(ds: &DataSet, w1: &Way, w2_id: i64) -> bool {
    let Some(w2) = ds.way(w2_id) else {
        return true;
    };
    let a = &w1.tags;
    let b = &w2.tags;
    if get_layer(a) != get_layer(b) || a.get("level") != b.get("level") {
        return true;
    }
    if is_building(a) && is_building(b) {
        return true;
    }
    if ((is_residential_area(a)
        || has_any_key(a, &["barrier", "highway", "railway", "waterway"])
        || is_water_area(a))
        && is_residential_area(b))
        || ((is_residential_area(b)
            || has_any_key(b, &["barrier", "highway", "railway", "waterway"])
            || is_water_area(b))
            && is_residential_area(a))
    {
        return true;
    }
    if is_water_area(a) && is_water_area(b) {
        return true;
    }
    if a.contains_key("railway")
        && b.contains_key("railway")
        && ((a.get("railway") == Some("yard")) != (b.get("railway") == Some("yard"))
            || (a.get("railway") == Some("halt")) != (b.get("railway") == Some("halt")))
    {
        return true;
    }
    if a.get("waterway") == Some("fairway") && b.get("waterway") == Some("fairway") {
        return true;
    }
    let linear = |tags: &Tags| {
        tags.get("waterway")
            .is_some_and(|value| ["river", "stream", "canal", "drain", "ditch"].contains(&value))
    };
    (linear(a) && is_water_area_or_fairway(b)) || (linear(b) && is_water_area_or_fairway(a))
}

fn has_any_key(tags: &Tags, keys: &[&str]) -> bool {
    keys.iter().any(|key| tags.contains_key(key))
}

fn way_type(tags: &Tags) -> u8 {
    if tags.contains_key("barrier") {
        0 // BARRIER
    } else if is_building(tags) {
        1 // BUILDING
    } else if tags.contains_key("highway") {
        2 // HIGHWAY
    } else if is_railway(tags) {
        3 // RAILWAY
    } else if is_residential_area(tags) {
        4 // RESIDENTIAL_AREA
    } else if tags.contains_key("waterway") {
        5 // WATERWAY
    } else {
        6 // WAY
    }
}

fn create_message(ds: &DataSet, w1: i64, w2: i64) -> (&'static str, i32) {
    let empty = Tags::new();
    let t1 = ds.way(w1).map(|way| &way.tags).unwrap_or(&empty);
    let t2 = ds.way(w2).map(|way| &way.tags).unwrap_or(&empty);
    let mut types = [way_type(t1), way_type(t2)];
    types.sort_unstable();
    let code = java_string_hash(WAYS_CLASS);
    let message = if types[0] == types[1] {
        match types[0] {
            0 => "Crossing barriers",
            2 => "Crossing highways",
            3 => "Crossing railways",
            5 => "Crossing waterways",
            _ => "Crossing ways",
        }
    } else {
        match types[0] {
            0 => match types[1] {
                1 => "Crossing barrier/building",
                2 => "Crossing barrier/highway",
                3 => "Crossing barrier/railway",
                5 => "Crossing barrier/waterway",
                _ => "Crossing barrier/way",
            },
            1 => match types[1] {
                2 => "Crossing building/highway",
                3 => "Crossing building/railway",
                4 => "Crossing building/residential area",
                5 => "Crossing building/waterway",
                _ => "Crossing building/way",
            },
            2 => match types[1] {
                3 => "Crossing highway/railway",
                5 => "Crossing highway/waterway",
                _ => "Crossing highway/way",
            },
            3 => match types[1] {
                5 => "Crossing railway/waterway",
                _ => "Crossing railway/way",
            },
            4 => "Crossing residential area/way",
            _ => "Crossing waterway/way",
        }
    };
    (message, code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::Node;

    fn node(ds: &mut DataSet, id: i64, lat: f64, lon: f64) {
        ds.nodes.push(Node {
            id,
            lat,
            lon,
            tags: Tags::new(),
        });
    }

    fn boundary_way(ds: &mut DataSet, id: i64, nodes: &[i64]) {
        let mut tags = Tags::new();
        tags.put("boundary", "administrative");
        ds.ways.push(Way {
            id,
            nodes: nodes.to_vec(),
            tags,
        });
    }

    #[test]
    fn crossing_boundary_ways_are_reported() {
        let mut ds = DataSet::default();
        // Two straight boundary ways crossing in the middle.
        node(&mut ds, 1, 0.0, 0.0);
        node(&mut ds, 2, 0.0, 2.0);
        node(&mut ds, 3, -1.0, 1.0);
        node(&mut ds, 4, 1.0, 1.0);
        boundary_way(&mut ds, 10, &[1, 2]);
        boundary_way(&mut ds, 11, &[3, 4]);

        let errors = run_boundaries(&ds);

        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].message, "Crossing boundaries");
        // The later way is the segment under test, so it comes first.
        assert_eq!(errors[0].primitives, vec![Prim::Way(11), Prim::Way(10)]);
        assert_eq!(errors[0].highlighted_segments.len(), 2);
    }

    /// The exhaustive segment scan took over 18 minutes on this 8.8k-node fixture; the
    /// grid makes it finish in well under a second. A 30 s budget keeps debug builds
    /// honest without depending on machine speed.
    #[test]
    fn liechtenstein_boundaries_finish_within_budget() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../gui/fixtures/liechtenstein.osm");
        let ds = crate::osm::open_file(&path).expect("fixture loads");
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let errors = run_boundaries(&ds);
            let _ = sender.send(errors.len());
        });
        let count = receiver
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("CrossingWays.Boundaries did not finish within 30 s");
        assert_eq!(count, 0);
    }

    /// The pre-grid algorithm: every segment is compared with every segment processed
    /// before it, in insertion order, re-projecting both for each pair.
    fn run_ways_exhaustive(ds: &DataSet) -> Vec<TestError> {
        let projection = projection();
        let mut errors: Vec<TestError> = Vec::new();
        let mut seen: HashMap<Vec<i64>, usize> = HashMap::new();
        let mut processed: Vec<Segment> = Vec::new();
        for way in ds.ways.iter().filter(|way| is_primitive_usable(way)) {
            for segment in segments(way) {
                for other in &processed {
                    if segment.way == other.way
                        || ignore_way_segment_combination(ds, way, other.way)
                    {
                        continue;
                    }
                    if !intersects(ds, &projection, &segment, other) {
                        continue;
                    }
                    let primitives = [segment.way, other.way];
                    if let Some(index) = seen.get(primitives.as_slice()) {
                        errors[*index].highlighted_segments.push(SegmentRef {
                            way: segment.way,
                            first: segment.first,
                            second: segment.second,
                        });
                        errors[*index].highlighted_segments.push(SegmentRef {
                            way: other.way,
                            first: other.first,
                            second: other.second,
                        });
                    } else {
                        let (message, code) = create_message(ds, segment.way, other.way);
                        seen.insert(primitives.to_vec(), errors.len());
                        errors.push(TestError {
                            message: message.to_string(),
                            description: None,
                            code,
                            fixable: false,
                            fix: None,
                            severity: Severity::Warning,
                            test: "Crossing ways",
                            primitives: vec![Prim::Way(segment.way), Prim::Way(other.way)],
                            highlighted: Vec::new(),
                            highlighted_segments: vec![
                                SegmentRef {
                                    way: segment.way,
                                    first: segment.first,
                                    second: segment.second,
                                },
                                SegmentRef {
                                    way: other.way,
                                    first: other.first,
                                    second: other.second,
                                },
                            ],
                        });
                    }
                }
                processed.push(segment);
            }
        }
        errors
    }

    fn summary(errors: &[TestError]) -> Vec<(String, i32, Vec<Prim>, Vec<SegmentRef>)> {
        errors
            .iter()
            .map(|error| {
                (
                    error.message.clone(),
                    error.code,
                    error.primitives.clone(),
                    error.highlighted_segments.clone(),
                )
            })
            .collect()
    }

    #[test]
    fn ways_grid_matches_the_exhaustive_scan() {
        let mut ds = DataSet::default();
        let nodes: &[(i64, f64, f64)] = &[
            (1, 0.000, 0.000),
            (2, 0.000, 0.010),
            (3, 0.005, -0.005),
            (4, 0.005, 0.015),
            (5, -0.005, 0.002),
            (6, 0.010, 0.002),
            (7, -0.005, 0.007),
            (8, 0.010, 0.007),
            (9, 0.002, -0.005),
            (10, 0.002, 0.015),
            (11, 0.001, -0.005),
            (12, 0.001, 0.015),
            (13, 0.0002, 0.000),
            (14, -0.005, 0.000),
            (15, 0.010, 0.000),
            (16, 0.003, -0.005),
            (17, 0.003, 0.015),
            (18, 0.004, 0.004),
            (19, 0.004, 0.012),
            (22, 0.001, 0.003),
            (23, 0.001, 0.011),
        ];
        for &(id, lat, lon) in nodes {
            node(&mut ds, id, lat, lon);
        }
        let way = |ds: &mut DataSet, id: i64, nodes: &[i64], tags: &[(&str, &str)]| {
            let mut tags_map = Tags::new();
            for (key, value) in tags {
                tags_map.put(*key, *value);
            }
            ds.ways.push(Way {
                id,
                nodes: nodes.to_vec(),
                tags: tags_map,
            });
        };
        // Two horizontal highways, crossed by a highway, a railway and a waterway.
        way(&mut ds, 100, &[1, 2], &[("highway", "residential")]);
        way(&mut ds, 101, &[3, 4], &[("highway", "residential")]);
        way(&mut ds, 102, &[5, 6], &[("highway", "residential")]);
        way(&mut ds, 103, &[7, 8], &[("railway", "rail")]);
        way(&mut ds, 104, &[9, 10], &[("waterway", "stream")]);
        // A parallel highway, a way sharing an end node, a bridge over everything,
        // a building crossing highways, and a way with a missing node in the middle.
        way(&mut ds, 105, &[11, 12], &[("highway", "residential")]);
        way(&mut ds, 106, &[2, 13], &[("highway", "residential")]);
        way(&mut ds, 107, &[14, 15], &[("highway", "residential"), ("layer", "1")]);
        way(&mut ds, 108, &[16, 17], &[("building", "yes")]);
        way(&mut ds, 109, &[18, 19], &[("landuse", "residential")]);
        way(&mut ds, 110, &[22, 999, 23], &[("highway", "residential")]);

        let grid = run_ways(&ds);
        let exhaustive = run_ways_exhaustive(&ds);

        assert!(!exhaustive.is_empty());
        assert_eq!(summary(&grid), summary(&exhaustive));
    }
}
