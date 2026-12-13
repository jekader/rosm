//! MapRoulette GeoJSON output for validation errors.
//!
//! Ports the observable shape of `GeoJSONMapRouletteWriter` + `GeoJSONWriter`: one
//! `FeatureCollection` per error, the error's properties merged into the first feature, the
//! affected primitive plus its highlighted primitives as features, and a record-separator
//! (`0x1e`) prefixed line per collection.

use std::collections::HashSet;
use std::io::{self, Write};

use crate::osm::{DataSet, Tags, Way};
use crate::validate::{Prim, SegmentRef, TestError};

/// `BigDecimal.valueOf(x).setScale(11, HALF_UP)` as written by JSON-P.
pub fn coordinate(x: f64) -> String {
    round_java_double(&crate::proj::java_double_to_string(x), 11)
}

fn round_java_double(text: &str, scale: usize) -> String {
    let (sign, digits, decimal_pos) = expand(text);
    if digits.is_empty() {
        return "0.00000000000".to_string();
    }
    let mut integer: Vec<u8> = Vec::new();
    if decimal_pos <= 0 {
        integer.push(b'0');
    } else {
        for i in 0..decimal_pos {
            integer.push(*digits.get(i as usize).unwrap_or(&b'0'));
        }
    }
    let mut fraction: Vec<u8> = Vec::new();
    for i in 0..scale {
        let index = decimal_pos + i as i64;
        if index <= 0 {
            fraction.push(b'0');
        } else {
            fraction.push(*digits.get(index as usize).unwrap_or(&b'0'));
        }
    }
    let round_index = decimal_pos + scale as i64;
    let round_digit = if round_index < 0 {
        b'0'
    } else {
        *digits.get(round_index as usize).unwrap_or(&b'0')
    };
    if round_digit >= b'5' {
        let mut carry = true;
        for digit in fraction.iter_mut().rev() {
            if !carry {
                break;
            }
            if *digit == b'9' {
                *digit = b'0';
            } else {
                *digit += 1;
                carry = false;
            }
        }
        if carry {
            let mut i = integer.len();
            while i > 0 {
                i -= 1;
                if integer[i] == b'9' {
                    integer[i] = b'0';
                } else {
                    integer[i] += 1;
                    carry = false;
                    break;
                }
            }
            if carry {
                integer.insert(0, b'1');
            }
        }
    }
    let mut out = String::new();
    if sign {
        out.push('-');
    }
    out.push_str(std::str::from_utf8(&integer).expect("ascii digits"));
    out.push('.');
    out.push_str(std::str::from_utf8(&fraction).expect("ascii digits"));
    out
}

/// Returns `(negative, significand digits, decimal position)` for a Java `Double.toString`
/// value. `decimal position` is the number of digits before the decimal point.
fn expand(text: &str) -> (bool, Vec<u8>, i64) {
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (mantissa, exponent) = match text.split_once(['E', 'e']) {
        Some((mantissa, exponent)) => (mantissa, exponent.parse::<i64>().unwrap_or(0)),
        None => (text, 0),
    };
    let (integer, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mut digits: Vec<u8> = Vec::with_capacity(integer.len() + fraction.len());
    digits.extend_from_slice(integer.as_bytes());
    digits.extend_from_slice(fraction.as_bytes());
    let decimal_pos = integer.len() as i64 + exponent;
    (sign, digits, decimal_pos)
}

fn write_json_string(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_tags(out: &mut String, tags: &Tags) {
    for (i, (key, value)) in tags.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_json_string(out, key);
        out.push(':');
        write_json_string(out, value);
    }
}

fn geometry_json(ds: &DataSet, primitive: Prim) -> Option<String> {
    Some(match primitive {
        Prim::Node(id) => {
            let node = ds.node(id)?;
            let mut out = String::from("{\"type\":\"Point\",\"coordinates\":[");
            out.push_str(&coordinate(node.lon));
            out.push(',');
            out.push_str(&coordinate(node.lat));
            out.push_str("]}");
            out
        }
        Prim::Way(id) => {
            let way = ds.way(id)?;
            let polygon = way.is_closed() && way.has_area_style();
            let mut out = String::from("{\"type\":\"");
            out.push_str(if polygon { "Polygon" } else { "LineString" });
            out.push_str("\",\"coordinates\":");
            if polygon {
                out.push('[');
            }
            write_way_coordinates(&mut out, ds, way);
            if polygon {
                out.push(']');
            }
            out.push('}');
            out
        }
        Prim::Relation(id) => relation_geometry(ds, ds.relation(id)?)?,
    })
}

/// `GeoJSONWriter` for a multipolygon relation: one `MultiPolygon` whose single polygon holds
/// the outer rings (right-hand rule) followed by the inner rings.
fn relation_geometry(ds: &DataSet, relation: &crate::osm::Relation) -> Option<String> {
    if relation.tags.get("type") != Some("multipolygon")
        && relation.tags.get("type") != Some("boundary")
    {
        return None;
    }
    for (kind, id, _) in &relation.members {
        let exists = match kind.as_str() {
            "node" => ds.node(*id).is_some(),
            "way" => ds.way(*id).is_some(),
            "relation" => ds.relation(*id).is_some(),
            _ => false,
        };
        if !exists {
            return None;
        }
    }

    let mut outer: Vec<Vec<i64>> = Vec::new();
    let mut inner: Vec<Vec<i64>> = Vec::new();
    let mut seen_outer: HashSet<i64> = HashSet::new();
    let mut seen_inner: HashSet<i64> = HashSet::new();
    let mut fallback_to_lines = false;
    for (kind, id, role) in &relation.members {
        if kind != "way" || !matches!(role.as_str(), "outer" | "inner" | "") {
            continue;
        }
        let way = ds.way(*id)?;
        if !way.is_closed() {
            fallback_to_lines = true;
            continue;
        }
        let open: Vec<i64> = way.nodes[..way.nodes.len() - 1].to_vec();
        let (target, seen) = if role == "inner" {
            (&mut inner, &mut seen_inner)
        } else {
            (&mut outer, &mut seen_outer)
        };
        if seen.insert(*id) {
            target.push(open);
        }
    }

    if fallback_to_lines {
        // `MultipolygonBuilder.joinWays` failed: the writer falls back to a MultiLineString when
        // every member is a way.
        if !relation.members.iter().all(|(kind, _, _)| kind == "way") {
            return None;
        }
        let mut out = String::from("{\"type\":\"MultiLineString\",\"coordinates\":[");
        for (index, (_, id, _)) in relation.members.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            let way = ds.way(*id)?;
            out.push('[');
            let mut first = true;
            for node_id in way.nodes.iter().chain(way.nodes.first()) {
                let Some(node) = ds.node(*node_id) else {
                    continue;
                };
                if !first {
                    out.push(',');
                }
                first = false;
                out.push('[');
                out.push_str(&coordinate(node.lon));
                out.push(',');
                out.push_str(&coordinate(node.lat));
                out.push(']');
            }
            out.push(']');
        }
        out.push_str("]}");
        return Some(out);
    }

    let mut rings: Vec<Vec<i64>> = Vec::new();
    for mut ring in outer {
        if is_clockwise(ds, &ring) {
            ring.reverse();
        }
        rings.push(ring);
    }
    for mut ring in inner {
        if !is_clockwise(ds, &ring) {
            ring.reverse();
        }
        rings.push(ring);
    }

    let mut out = String::from("{\"type\":\"MultiPolygon\",\"coordinates\":[[");
    for (index, ring) in rings.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push('[');
        let mut first = true;
        for id in ring.iter().chain(ring.first()) {
            let node = ds.node(*id)?;
            if !first {
                out.push(',');
            }
            first = false;
            out.push('[');
            out.push_str(&coordinate(node.lon));
            out.push(',');
            out.push_str(&coordinate(node.lat));
            out.push(']');
        }
        out.push(']');
    }
    out.push_str("]]}");
    Some(out)
}

/// `Geometry.isClockwise` on the lon/lat shoelace of a closed ring.
fn is_clockwise(ds: &DataSet, open: &[i64]) -> bool {
    if open.is_empty() {
        return false;
    }
    let mut closed: Vec<(f64, f64)> = Vec::with_capacity(open.len() + 1);
    for id in open {
        let Some(node) = ds.node(*id) else {
            return false;
        };
        closed.push((node.lon, node.lat));
    }
    closed.push(closed[0]);
    let count = closed.len();
    let mut area2 = 0.0;
    for index in 1..=count {
        let previous = closed[index - 1];
        let current = closed[index % count];
        area2 += previous.0 * current.1;
        area2 -= current.0 * previous.1;
    }
    area2 < 0.0
}

fn write_way_coordinates(out: &mut String, ds: &DataSet, way: &Way) {
    out.push('[');
    let mut first = true;
    for id in &way.nodes {
        let Some(node) = ds.node(*id) else {
            continue;
        };
        if !first {
            out.push(',');
        }
        first = false;
        out.push('[');
        out.push_str(&coordinate(node.lon));
        out.push(',');
        out.push_str(&coordinate(node.lat));
        out.push(']');
    }
    out.push(']');
}

/// Writes one feature. Returns `false` when the primitive has no geometry (a non-multipolygon
/// relation, or a relation with missing members), which `appendPrimitive` skips in the original.
fn write_feature(
    out: &mut String,
    ds: &DataSet,
    primitive: Prim,
    error: Option<&TestError>,
    processed_multipolygon_ways: &mut HashSet<i64>,
) -> bool {
    if let Prim::Way(id) = primitive
        && ds
            .way(id)
            .is_some_and(|way| !crate::validate::is_tagged(&way.tags))
        && processed_multipolygon_ways.contains(&id)
    {
        return false;
    }
    let Some(geometry) = geometry_json(ds, primitive) else {
        return false;
    };
    if let Prim::Relation(id) = primitive
        && let Some(relation) = ds.relation(id)
    {
        for (kind, member, _) in &relation.members {
            if kind == "way" {
                processed_multipolygon_ways.insert(*member);
            }
        }
    }

    out.push_str("{\"type\":\"Feature\",\"properties\":{");
    match primitive {
        Prim::Node(id) => {
            if let Some(node) = ds.node(id) {
                write_tags(out, &node.tags);
                if !node.tags.is_empty() {
                    out.push(',');
                }
            }
        }
        Prim::Way(id) => {
            if let Some(way) = ds.way(id) {
                write_tags(out, &way.tags);
                if !way.tags.is_empty() {
                    out.push(',');
                }
            }
        }
        Prim::Relation(id) => {
            if let Some(relation) = ds.relation(id) {
                write_tags(out, &relation.tags);
                if !relation.tags.is_empty() {
                    out.push(',');
                }
            }
        }
    }
    out.push_str("\"@id\":\"");
    match primitive {
        Prim::Node(_) => out.push_str("node/"),
        Prim::Way(_) => out.push_str("way/"),
        Prim::Relation(_) => out.push_str("relation/"),
    }
    let id = match primitive {
        Prim::Node(id) | Prim::Way(id) | Prim::Relation(id) => id,
    };
    out.push_str(&id.to_string());
    out.push('"');
    if has_relation_referrer(ds, primitive) {
        // JOSM writes the array but never appends its `relationObject` entries, so it is empty.
        out.push_str(",\"@relations\":[]");
    }
    if let Some(error) = error {
        out.push_str(",\"message\":");
        write_json_string(out, &error.message);
        if let Some(description) = &error.description {
            out.push_str(",\"description\":");
            write_json_string(out, description);
        }
        out.push_str(",\"code\":");
        out.push_str(&error.code.to_string());
        out.push_str(",\"fixable\":");
        out.push_str(if error.fixable { "true" } else { "false" });
        out.push_str(",\"severity\":");
        write_json_string(out, error.severity.as_str());
        out.push_str(",\"severityInteger\":");
        out.push_str(&error.severity.level().to_string());
        out.push_str(",\"test\":");
        write_json_string(out, error.test);
    }
    out.push_str("},\"geometry\":");
    out.push_str(&geometry);
    out.push('}');
    true
}

fn has_relation_referrer(ds: &DataSet, primitive: Prim) -> bool {
    let (kind, id) = match primitive {
        Prim::Node(id) => ("node", id),
        Prim::Way(id) => ("way", id),
        Prim::Relation(id) => ("relation", id),
    };
    ds.relations.iter().any(|relation| {
        relation
            .members
            .iter()
            .any(|(member_kind, member_id, _)| member_kind == kind && *member_id == id)
    })
}

fn features(error: &TestError) -> Vec<Prim> {
    let mut result: Vec<Prim> = Vec::new();
    for primitive in error.primitives.iter().chain(error.highlighted.iter()) {
        if !result.contains(primitive) {
            result.push(*primitive);
        }
    }
    result
}

fn write_segment_feature(
    out: &mut String,
    ds: &DataSet,
    segment: SegmentRef,
    synthetic_id: i64,
    error: Option<&TestError>,
) {
    out.push_str("{\"type\":\"Feature\",\"properties\":{\"@id\":\"way/");
    out.push_str(&synthetic_id.to_string());
    out.push('"');
    if let Some(error) = error {
        out.push_str(",\"message\":");
        write_json_string(out, &error.message);
        if let Some(description) = &error.description {
            out.push_str(",\"description\":");
            write_json_string(out, description);
        }
        out.push_str(",\"code\":");
        out.push_str(&error.code.to_string());
        out.push_str(",\"fixable\":");
        out.push_str(if error.fixable { "true" } else { "false" });
        out.push_str(",\"severity\":");
        write_json_string(out, error.severity.as_str());
        out.push_str(",\"severityInteger\":");
        out.push_str(&error.severity.level().to_string());
        out.push_str(",\"test\":");
        write_json_string(out, error.test);
    }
    out.push_str("},\"geometry\":{\"type\":\"LineString\",\"coordinates\":[");
    let mut first = true;
    for id in [segment.first, segment.second] {
        let Some(node) = ds.node(id) else {
            continue;
        };
        if !first {
            out.push(',');
        }
        first = false;
        out.push('[');
        out.push_str(&coordinate(node.lon));
        out.push(',');
        out.push_str(&coordinate(node.lat));
        out.push(']');
    }
    out.push_str("]}}");
}

/// Writes `errors` as record-separated GeoJSON lines, as `ValidatorCLI.writeErrors` does.
pub fn write_errors(out: &mut impl Write, ds: &DataSet, errors: &[TestError]) -> io::Result<()> {
    let mut processed_multipolygon_ways: HashSet<i64> = HashSet::new();
    for error in errors {
        let primitives = features(error);
        if primitives.is_empty() && error.highlighted_segments.is_empty() {
            continue;
        }
        let mut line = String::from("{\"type\":\"FeatureCollection\",\"features\":[");
        let mut emitted_any = false;
        for primitive in &primitives {
            let mut feature = String::new();
            let wrote = write_feature(
                &mut feature,
                ds,
                *primitive,
                if emitted_any { None } else { Some(error) },
                &mut processed_multipolygon_ways,
            );
            if wrote {
                if emitted_any {
                    line.push(',');
                }
                line.push_str(&feature);
                emitted_any = true;
            }
        }
        let mut emitted_segments: Vec<SegmentRef> = Vec::new();
        for (index, segment) in error.highlighted_segments.iter().enumerate() {
            if emitted_segments.contains(segment) {
                continue;
            }
            emitted_segments.push(*segment);
            if emitted_any {
                line.push(',');
            }
            write_segment_feature(
                &mut line,
                ds,
                *segment,
                -1_000_000 - index as i64,
                if emitted_any { None } else { Some(error) },
            );
            emitted_any = true;
        }
        if !emitted_any {
            continue;
        }
        line.push_str("]}");
        out.write_all(&[0x1e])?;
        out.write_all(line.as_bytes())?;
        out.write_all(b"\n")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_like_big_decimal_scale_11() {
        assert_eq!(coordinate(47.256162699461036), "47.25616269946");
        assert_eq!(coordinate(47.25354089820264), "47.25354089820");
        assert_eq!(coordinate(11.282305449039825), "11.28230544904");
    }

    #[test]
    fn a_small_coordinate_is_written_without_hanging() {
        // This is the fixture coordinate that used to allocate until OOM.
        assert_eq!(coordinate(0.005), "0.00500000000");
        assert_eq!(coordinate(0.5), "0.50000000000");
        assert_eq!(coordinate(-0.001), "-0.00100000000");
    }
}
