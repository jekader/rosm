//! MapRoulette GeoJSON output for validation errors.
//!
//! Ports the observable shape of `GeoJSONMapRouletteWriter` + `GeoJSONWriter`: one
//! `FeatureCollection` per error, the error's properties merged into the first feature, the
//! affected primitive plus its highlighted primitives as features, and a record-separator
//! (`0x1e`) prefixed line per collection.

use std::io::{self, Write};

use crate::osm::{DataSet, Node, Tags, Way};
use crate::validate::{Prim, TestError};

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

fn write_geometry(out: &mut String, ds: &DataSet, primitive: Prim) {
    match primitive {
        Prim::Node(id) => {
            let Some(node) = ds.node(id) else {
                out.push_str("null");
                return;
            };
            out.push_str("{\"type\":\"Point\",\"coordinates\":[");
            out.push_str(&coordinate(node.lon));
            out.push(',');
            out.push_str(&coordinate(node.lat));
            out.push(']');
            out.push('}');
        }
        Prim::Way(id) => {
            let Some(way) = ds.way(id) else {
                out.push_str("null");
                return;
            };
            let polygon = way.is_closed() && way.has_area_style();
            out.push_str("{\"type\":\"");
            out.push_str(if polygon { "Polygon" } else { "LineString" });
            out.push_str("\",\"coordinates\":");
            if polygon {
                out.push('[');
            }
            write_way_coordinates(out, ds, way);
            if polygon {
                out.push(']');
            }
            out.push('}');
        }
        Prim::Relation(_) => out.push_str("null"),
    }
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

fn write_feature(out: &mut String, ds: &DataSet, primitive: Prim, error: Option<&TestError>) {
    out.push_str("{\"type\":\"Feature\",\"properties\":{");
    match primitive {
        Prim::Node(id) => {
            if let Some(node) = ds.node(id) {
                write_tags(out, &node.tags);
            }
            if ds.node(id).is_some_and(|n: &Node| !n.tags.is_empty()) {
                out.push(',');
            }
            out.push_str("\"@id\":\"node/");
            out.push_str(&id.to_string());
            out.push('"');
        }
        Prim::Way(id) => {
            if let Some(way) = ds.way(id) {
                write_tags(out, &way.tags);
                if !way.tags.is_empty() {
                    out.push(',');
                }
            }
            out.push_str("\"@id\":\"way/");
            out.push_str(&id.to_string());
            out.push('"');
        }
        Prim::Relation(id) => {
            if let Some(relation) = ds.relation(id) {
                write_tags(out, &relation.tags);
                if !relation.tags.is_empty() {
                    out.push(',');
                }
            }
            out.push_str("\"@id\":\"relation/");
            out.push_str(&id.to_string());
            out.push('"');
        }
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
    write_geometry(out, ds, primitive);
    out.push('}');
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
    segment: (i64, i64),
    synthetic_id: i64,
) {
    out.push_str("{\"type\":\"Feature\",\"properties\":{\"@id\":\"way/");
    out.push_str(&synthetic_id.to_string());
    out.push_str("\"},\"geometry\":{\"type\":\"LineString\",\"coordinates\":[");
    let mut first = true;
    for id in [segment.0, segment.1] {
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
    for error in errors {
        let primitives = features(error);
        if primitives.is_empty() && error.highlighted_segments.is_empty() {
            continue;
        }
        let mut line = String::from("{\"type\":\"FeatureCollection\",\"features\":[");
        let mut is_first = true;
        for primitive in &primitives {
            if !is_first {
                line.push(',');
            }
            write_feature(&mut line, ds, *primitive, if is_first { Some(error) } else { None });
            is_first = false;
        }
        let mut emitted: Vec<(i64, i64)> = Vec::new();
        for (index, segment) in error.highlighted_segments.iter().enumerate() {
            if emitted.contains(segment) {
                continue;
            }
            emitted.push(*segment);
            if !is_first {
                line.push(',');
            }
            write_segment_feature(&mut line, ds, *segment, -1_000_000 - index as i64);
            is_first = false;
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
}
