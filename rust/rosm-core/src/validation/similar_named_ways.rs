//! Port (subset) of `org.openstreetmap.josm.data.validation.tests.SimilarNamedWays`.
//!
//! Compares names of ways whose endpoint cells coincide (the validator's 100 m grid for
//! EPSG:3857) using Levenshtein distance after the same normalization rules as the original.

use std::collections::HashMap;

use crate::model::{DataSet, Way};

use super::{Primitive, Severity, ValidationError, project_web_mercator};

const TEST_NAME: &str = "Similarly named ways";
/// `OsmValidator.getGridDetail()` for the Mercator projection used by the validator.
const GRID_DETAIL: f64 = 0.01;

pub(super) fn run(data: &DataSet) -> Vec<ValidationError> {
    let mut cells: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    let mut error_pairs: Vec<(usize, usize)> = Vec::new();
    let mut errors = Vec::new();
    let ways: Vec<&Way> = data.ways.values().collect();

    for (index, way) in ways.iter().enumerate() {
        let Some(name) = way.tags.get("name") else {
            continue;
        };
        if name.chars().count() < 6 {
            continue;
        }
        let cell_keys = way_cells(data, way);
        for key in &cell_keys {
            if let Some(existing) = cells.get(key) {
                for other_index in existing.clone() {
                    if error_pairs.contains(&(index, other_index))
                        || error_pairs.contains(&(other_index, index))
                    {
                        continue;
                    }
                    let other = ways[other_index];
                    let Some(other_name) = other.tags.get("name") else {
                        continue;
                    };
                    if other_name.chars().count() < 6 {
                        continue;
                    }
                    if similar_name(name, other_name) {
                        errors.push(ValidationError::new(
                            TEST_NAME,
                            "Similarly named ways",
                            None,
                            Severity::Warning,
                            vec![Primitive::Way(way.id), Primitive::Way(other.id)],
                        ));
                        error_pairs.push((index, other_index));
                    }
                }
            }
        }
        for key in cell_keys {
            cells.entry(key).or_default().push(index);
        }
    }
    errors
}

fn way_cells(data: &DataSet, way: &Way) -> Vec<(i64, i64)> {
    let mut keys = Vec::new();
    let (Some(first), Some(last)) = (way.nodes.first(), way.nodes.last()) else {
        return keys;
    };
    // The original uses the first/last nodes only, rounded and floored.
    for node_id in [*first, *last] {
        let Some(node) = data.node(node_id) else {
            continue;
        };
        let (east, north) = project_web_mercator(node.lat, node.lon);
        for (x, y) in [
            (
                (east * GRID_DETAIL).round() as i64,
                (north * GRID_DETAIL).round() as i64,
            ),
            (
                (east * GRID_DETAIL).floor() as i64,
                (north * GRID_DETAIL).floor() as i64,
            ),
        ] {
            if !keys.contains(&(x, y)) {
                keys.push((x, y));
            }
        }
    }
    keys
}

fn similar_name(name: &str, name2: &str) -> bool {
    let mut similar = is_similar(name, name2);
    for rule in 0..6 {
        let distance = levenshtein(&normalize(name, rule), &normalize(name2, rule));
        if distance == 0 {
            return false;
        } else if distance <= 2 {
            similar = true;
        }
    }
    similar
}

fn is_similar(a: &str, b: &str) -> bool {
    let distance = levenshtein(a, b);
    if distance > 2 && a.chars().count() == b.chars().count() {
        a.eq_ignore_ascii_case(b)
    } else {
        distance > 0 && distance <= 2
    }
}

fn normalize(name: &str, rule: usize) -> String {
    match rule {
        0 => replace_unicode_numbers(name),
        1 => replace_roman(name),
        2 => replace_ordinal(name),
        3 => replace_initial(name),
        4 => replace_synonym(name, &["east", "west", "north", "south"]),
        _ => replace_synonym(name, &["first", "second", "third"]),
    }
}

fn replace_unicode_numbers(name: &str) -> String {
    let mut out = String::new();
    let mut in_number = false;
    for c in name.chars() {
        if c.is_numeric() {
            if !in_number {
                out.push('0');
                in_number = true;
            }
        } else {
            in_number = false;
            out.push(c);
        }
    }
    out
}

/// The roman-numeral tail of the name (`M{0,4}(CM|CD|D?C{0,3})(XC|XL|L?X{0,3})(IX|IV|V?I{0,3})$`),
/// replaced by `0` without pulling in a regex engine.
fn replace_roman(name: &str) -> String {
    let suffix_start = name
        .char_indices()
        .rev()
        .take_while(|(_, c)| "IVXLCDM".contains(*c))
        .last()
        .map(|(index, _)| index);
    let Some(start) = suffix_start else {
        return name.to_string();
    };
    // A longer roman run may still be a valid numeral; the regex is anchored at the end and
    // matches any (possibly empty) numeral, so the longest suffix of roman letters is fine.
    format!("{}0", &name[..start])
}

/// `\d+(st|nd|rd|th)` replaced by `0st`.
fn replace_ordinal(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let chars: Vec<char> = name.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index].is_ascii_digit() {
            let start = index;
            while index < chars.len() && chars[index].is_ascii_digit() {
                index += 1;
            }
            let suffix: String = chars[index..(index + 2).min(chars.len())].iter().collect();
            if ["st", "nd", "rd", "th"].contains(&suffix.as_str()) {
                out.push_str("0st");
                index += 2;
            } else {
                out.extend(&chars[start..index]);
            }
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }
    out
}

/// `^[A-Z] ` replaced by `X`.
fn replace_initial(name: &str) -> String {
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(first), Some(' ')) if first.is_ascii_uppercase() => format!("X{}", &name[2..]),
        _ => name.to_string(),
    }
}

fn replace_synonym(name: &str, words: &[&str]) -> String {
    let lower = name.to_lowercase();
    for word in words {
        if let Some(start) = lower.find(word) {
            let end = start + word.len();
            let matched = &name[start..end];
            let replacement = words[0];
            let mut replacement: Vec<char> = replacement.chars().collect();
            for (index, c) in matched.chars().enumerate() {
                if index < replacement.len() && c.is_uppercase() {
                    replacement[index] = replacement[index].to_ascii_uppercase();
                }
            }
            let replacement: String = replacement.into_iter().collect();
            return format!("{}{}{}", &name[..start], replacement, &name[end..]);
        }
    }
    name.to_string()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            current[j + 1] = (previous[j] + cost)
                .min(previous[j + 1] + 1)
                .min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_numbers_ordinals_and_initials() {
        assert_eq!(replace_unicode_numbers("Street 12a"), "Street 0a");
        assert_eq!(replace_roman("King Street IV"), "King Street 0");
        assert_eq!(replace_ordinal("3rd Avenue"), "0st Avenue");
        assert_eq!(replace_initial("N Main Street"), "XMain Street");
    }

    #[test]
    fn flags_similar_names_sharing_a_cell() {
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="52.5" lon="13.4"/>
                 <node id="2" lat="52.5" lon="13.4"/>
                 <way id="10"><nd ref="1"/><nd ref="2"/><tag k="name" v="Hauptstrasse"/></way>
                 <way id="11"><nd ref="1"/><nd ref="2"/><tag k="name" v="Hauptstraße"/></way>
               </osm>"#,
        );
        let errors = run(&data);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let mut primitives = errors[0].primitives.clone();
        primitives.sort_by_key(|primitive| primitive.id());
        assert_eq!(primitives, [Primitive::Way(10), Primitive::Way(11)]);
    }
}
