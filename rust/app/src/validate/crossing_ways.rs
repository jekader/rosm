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

    let mut errors: Vec<TestError> = Vec::new();
    let mut seen: HashMap<Vec<i64>, usize> = HashMap::new();
    let mut processed: Vec<Segment> = Vec::new();
    for id in candidates {
        let Some(way) = ds.way(id) else {
            continue;
        };
        for segment in segments(way) {
            for other in &processed {
                if !intersects(ds, &projection, &segment, other) {
                    continue;
                }
                if !share_boundary_tags(ds, segment.way, other.way) {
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
                    seen.insert(primitives.to_vec(), errors.len());
                    errors.push(TestError {
                        message: "Crossing boundaries".to_string(),
                        description: None,
                        code: java_string_hash(BOUNDARIES_CLASS),
                        fixable: false,
                        fix: None,
                        severity: Severity::Warning,
                        test: "Crossing boundaries",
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
        let mut processed: Vec<Segment> = Vec::new();
        let mut highlights: Vec<SegmentRef> = Vec::new();
        let mut found = false;
        for segment in segments(way) {
            for other in &processed {
                if !intersects(ds, &projection, &segment, other) {
                    continue;
                }
                if !found {
                    found = true;
                }
                highlights.push(SegmentRef {
                    way: segment.way,
                    first: segment.first,
                    second: segment.second,
                });
                highlights.push(SegmentRef {
                    way: other.way,
                    first: other.first,
                    second: other.second,
                });
            }
            processed.push(segment);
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
    let mut processed: Vec<Segment> = Vec::new();
    for way in ds.ways.iter().filter(|way| is_primitive_usable(way)) {
        for segment in segments(way) {
            for other in &processed {
                if !intersects(ds, &projection, &segment, other) {
                    continue;
                }
                if segment.way == other.way || ignore_way_segment_combination(ds, way, other.way) {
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
