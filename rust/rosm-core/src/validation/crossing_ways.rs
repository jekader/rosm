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
    let mut processed: Vec<Segment> = Vec::new();
    for id in candidates {
        let Some(way) = data.way(id) else {
            continue;
        };
        for segment in segments(way) {
            for other in &processed {
                if !intersects(data, &segment, other) {
                    continue;
                }
                if !share_boundary_tags(data, segment.way, other.way) {
                    continue;
                }
                let primitives = [segment.way, other.way];
                if seen.contains_key(primitives.as_slice()) {
                    continue;
                }
                seen.insert(primitives.to_vec(), errors.len());
                errors.push(ValidationError::new(
                    "Crossing boundaries",
                    "Crossing boundaries",
                    None,
                    Severity::Warning,
                    vec![Primitive::Way(segment.way), Primitive::Way(other.way)],
                ));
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
        if relation.tags.get("type") != Some("multipolygon") {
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
        let mut processed: Vec<Segment> = Vec::new();
        let mut found = false;
        for segment in segments(way) {
            for other in &processed {
                if !intersects(data, &segment, other) {
                    continue;
                }
                found = true;
            }
            processed.push(segment);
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
    let mut processed: Vec<Segment> = Vec::new();
    for way in data.ways.values().filter(|way| is_primitive_usable(way)) {
        for segment in segments(way) {
            for other in &processed {
                if !intersects(data, &segment, other) {
                    continue;
                }
                if segment.way == other.way || ignore_way_segment_combination(data, way, other.way)
                {
                    continue;
                }
                let primitives = [segment.way, other.way];
                if seen.contains_key(primitives.as_slice()) {
                    continue;
                }
                let message = create_message(data, segment.way, other.way);
                seen.insert(primitives.to_vec(), errors.len());
                errors.push(ValidationError::new(
                    "Crossing ways",
                    message,
                    None,
                    Severity::Warning,
                    vec![Primitive::Way(segment.way), Primitive::Way(other.way)],
                ));
            }
            processed.push(segment);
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

fn east_north(data: &DataSet, id: i64) -> Option<(f64, f64)> {
    let node = data.node(id)?;
    Some(project_web_mercator(node.lat, node.lon))
}

pub(super) fn intersects(data: &DataSet, a: &Segment, b: &Segment) -> bool {
    if a.first == b.first || a.second == b.second || a.first == b.second || a.second == b.first {
        return false;
    }
    let (Some(a1), Some(a2), Some(b1), Some(b2)) = (
        east_north(data, a.first),
        east_north(data, a.second),
        east_north(data, b.first),
        east_north(data, b.second),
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
