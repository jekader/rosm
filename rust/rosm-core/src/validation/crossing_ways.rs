//! Port of `CrossingWays.SelfCrossing`, `CrossingWays.Ways` and `CrossingWays.Boundaries`.
//!
//! Crossing detection uses the same EPSG:3857 EastNorth coordinates and the same
//! `Line2D.linesIntersect` predicate as the original, so segment touching/crossing agrees.

use std::collections::HashMap;

use crate::model::{DataSet, Tags, Way};

use super::{Primitive, Severity, ValidationError, project_web_mercator};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Segment {
    pub(super) way: i64,
    pub(super) first: i64,
    pub(super) second: i64,
}

/// Cell size of the segment lookup grid: JOSM's `OsmValidator.getGridDetail()`
/// of 0.01 on the EPSG:3857 plane, i.e. roughly 100 m cells.
const SEGMENT_GRID_DETAIL: f64 = 0.01;

#[derive(Clone, Copy)]
pub(super) struct GridSegment {
    segment: Segment,
    a: (f64, f64),
    b: (f64, f64),
}

impl GridSegment {
    pub(super) fn segment(&self) -> &Segment {
        &self.segment
    }

    pub(super) fn points(&self) -> ((f64, f64), (f64, f64)) {
        (self.a, self.b)
    }
}

/// Uniform grid of the segments seen so far, so a new segment is only tested
/// against segments whose bounding box shares a cell. This replaces the
/// quadratic "compare with every processed segment" loop, which is minutes on
/// a country extract. `segments` keeps insertion order, and candidates are
/// returned in that order, so the reported pairs stay in the same order as the
/// exhaustive scan.
#[derive(Default)]
pub(super) struct SegmentGrid {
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
    pub(super) fn insert(&mut self, segment: Segment, a: (f64, f64), b: (f64, f64)) {
        let min = grid_cell(a.0.min(b.0), a.1.min(b.1));
        let max = grid_cell(a.0.max(b.0), a.1.max(b.1));
        let index = self.segments.len() as u32;
        for row in min.1..=max.1 {
            for col in min.0..=max.0 {
                self.cells.entry((col, row)).or_default().push(index);
            }
        }
        self.segments.push(GridSegment {
            segment,
            a,
            b,
        });
    }

    /// Indices of the previously inserted segments whose bounding box shares a
    /// cell with this segment, in insertion order and without duplicates.
    pub(super) fn candidates(&self, a: (f64, f64), b: (f64, f64), out: &mut Vec<u32>) {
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

    pub(super) fn segment(&self, index: u32) -> &GridSegment {
        &self.segments[index as usize]
    }}

pub(super) fn run(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = run_self_crossing(data);
    errors.extend(run_ways(data));
    errors.extend(run_boundaries(data));
    errors
}

fn run_boundaries(data: &DataSet) -> Vec<ValidationError> {
    let mut candidates: Vec<i64> = Vec::new();
    for way in data.ways.values() {
        if is_boundary_usable(way) {
            candidates.push(way.id);
        }
    }
    // `Boundaries.visit(Relation)` feeds every member way of every relation.
    for relation in data.relations.values() {
        for member in &relation.members {
            if member.kind == "way"
                && data.way(member.id).is_some()
                && !candidates.contains(&member.id)
            {
                candidates.push(member.id);
            }
        }
    }

    let mut errors: Vec<ValidationError> = Vec::new();
    let mut seen: HashMap<Vec<i64>, usize> = HashMap::new();
    let mut grid = SegmentGrid::default();
    let mut near = Vec::new();
    for id in candidates {
        let Some(way) = data.way(id) else {
            continue;
        };
        for segment in segments(way) {
            let Some((a, b)) = projected(data, &segment) else {
                continue;
            };
            grid.candidates(a, b, &mut near);
            for &index in &near {
                let other = grid.segment(index);
                if !crosses(&segment, (a, b), &other.segment, (other.a, other.b)) {
                    continue;
                }
                if !share_boundary_tags(data, segment.way, other.segment.way) {
                    continue;
                }
                let primitives = [segment.way, other.segment.way];
                if seen.contains_key(primitives.as_slice()) {
                    continue;
                }
                seen.insert(primitives.to_vec(), errors.len());
                errors.push(ValidationError::new(
                    "Crossing boundaries",
                    "Crossing boundaries",
                    None,
                    Severity::Warning,
                    vec![Primitive::Way(segment.way), Primitive::Way(other.segment.way)],
                ));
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

fn share_boundary_tags(data: &DataSet, w1: i64, w2: i64) -> bool {
    let a = boundary_tags(data, w1);
    let b = boundary_tags(data, w2);
    a.iter().any(|value| b.contains(value))
}

fn boundary_tags(data: &DataSet, way_id: i64) -> Vec<String> {
    let mut types = Vec::new();
    if let Some(way) = data.way(way_id)
        && let Some(value) = way.tags.get("boundary")
    {
        types.push(value.to_string());
    }
    for relation in data.relations.values() {
        if !matches!(
            relation.tags.get("type"),
            Some("multipolygon") | Some("boundary")
        ) {
            continue;
        }
        if !relation
            .members
            .iter()
            .any(|member| member.kind == "way" && member.id == way_id)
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

fn run_self_crossing(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    for way in data.ways.values() {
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
            .map(|id| east_north(data, *id))
            .collect();
        let mut found = false;
        for second in 1..way.nodes.len().saturating_sub(1) {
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
                if let (Some(a), Some(a_next)) = (a, a_next)
                    && a.0.min(a_next.0) <= max_x
                    && a.0.max(a_next.0) >= min_x
                    && a.1.min(a_next.1) <= max_y
                    && a.1.max(a_next.1) >= min_y
                    && lines_intersect(a, a_next, b, b_next)
                {
                    found = true;
                }
            }
        }
        if found {
            errors.push(ValidationError::new(
                "Self crossing ways",
                "Self crossing ways",
                None,
                Severity::Warning,
                vec![Primitive::Way(way.id)],
            ));
        }
    }
    errors
}

fn run_ways(data: &DataSet) -> Vec<ValidationError> {
    let mut errors: Vec<ValidationError> = Vec::new();
    let mut seen: HashMap<Vec<i64>, usize> = HashMap::new();
    let mut grid = SegmentGrid::default();
    let mut near = Vec::new();
    for way in data.ways.values().filter(|way| is_primitive_usable(way)) {
        for segment in segments(way) {
            let Some((a, b)) = projected(data, &segment) else {
                // Java warns and skips a segment with a missing node; it can
                // never intersect, so leaving it out of the grid is the same.
                continue;
            };
            grid.candidates(a, b, &mut near);
            for &index in &near {
                let other = grid.segment(index);
                if !crosses(&segment, (a, b), &other.segment, (other.a, other.b)) {
                    continue;
                }
                if segment.way == other.segment.way
                    || ignore_way_segment_combination(data, way, other.segment.way)
                {
                    continue;
                }
                let primitives = [segment.way, other.segment.way];
                if seen.contains_key(primitives.as_slice()) {
                    continue;
                }
                let message = create_message(data, segment.way, other.segment.way);
                seen.insert(primitives.to_vec(), errors.len());
                errors.push(ValidationError::new(
                    "Crossing ways",
                    message,
                    None,
                    Severity::Warning,
                    vec![Primitive::Way(segment.way), Primitive::Way(other.segment.way)],
                ));
            }
            grid.insert(segment, a, b);
        }
    }
    errors
}

pub(super) fn segments(way: &Way) -> impl Iterator<Item = Segment> + '_ {
    way.nodes.windows(2).map(|pair| Segment {
        way: way.id,
        first: pair[0],
        second: pair[1],
    })
}

/// Projected endpoints of one segment, or `None` when a node is missing.
pub(super) fn projected(data: &DataSet, segment: &Segment) -> Option<((f64, f64), (f64, f64))> {
    Some((
        east_north(data, segment.first)?,
        east_north(data, segment.second)?,
    ))
}

fn east_north(data: &DataSet, id: i64) -> Option<(f64, f64)> {
    let node = data.node(id)?;
    Some(project_web_mercator(node.lat, node.lon))
}

/// `intersects` on endpoints that the caller has already projected.
pub(super) fn crosses(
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

fn ignore_way_segment_combination(data: &DataSet, w1: &Way, w2_id: i64) -> bool {
    let Some(w2) = data.way(w2_id) else {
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

fn create_message(data: &DataSet, w1: i64, w2: i64) -> &'static str {
    let empty = Tags::new();
    let t1 = data.way(w1).map(|way| &way.tags).unwrap_or(&empty);
    let t2 = data.way(w2).map(|way| &way.tags).unwrap_or(&empty);
    let mut types = [way_type(t1), way_type(t2)];
    types.sort_unstable();
    if types[0] == types[1] {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_crossing_highways() {
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"/>
                 <node id="2" lat="1" lon="1"/>
                 <node id="3" lat="0" lon="1"/>
                 <node id="4" lat="1" lon="0"/>
                 <way id="10"><nd ref="1"/><nd ref="2"/><tag k="highway" v="residential"/></way>
                 <way id="11"><nd ref="3"/><nd ref="4"/><tag k="highway" v="residential"/></way>
               </osm>"#,
        );
        let errors = run(&data);
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Crossing highways"),
            "{errors:?}"
        );
    }

    #[test]
    fn flags_self_crossing_way() {
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"/>
                 <node id="2" lat="1" lon="1"/>
                 <node id="3" lat="0" lon="1"/>
                 <node id="4" lat="1" lon="0"/>
                 <way id="10"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="4"/><nd ref="1"/><tag k="highway" v="residential"/></way>
               </osm>"#,
        );
        let errors = run(&data);
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Self crossing ways"),
            "{errors:?}"
        );
    }
}
