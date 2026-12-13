//! Port (subset) of `org.openstreetmap.josm.data.validation.tests.SimilarNamedWays`.
//!
//! Compares names of ways whose endpoint cells coincide (the validator's 100 m grid for
//! EPSG:3857) using Levenshtein distance after the same normalization rules as the original.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::osm::{DataSet, Way};
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.SimilarNamedWays";
const TEST_NAME: &str = "Similarly named ways";
/// `OsmValidator.getGridDetail()` for the Mercator projection used by the CLI.
const GRID_DETAIL: f64 = 0.01;

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let projection = crate::proj::build_projection("+init=epsg:3857").expect("EPSG:3857");
    let mut cells: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    let mut error_pairs: HashSet<(usize, usize)> = HashSet::new();
    let mut errors = Vec::new();

    for (index, way) in ds.ways.iter().enumerate() {
        let Some(name) = way.tags.get("name") else {
            continue;
        };
        if name.chars().count() < 6 {
            continue;
        }
        let cell_keys = way_cells(&projection, ds, way);
        for key in &cell_keys {
            if let Some(existing) = cells.get(key) {
                for other_index in existing.clone() {
                    if error_pairs.contains(&(index, other_index))
                        || error_pairs.contains(&(other_index, index))
                    {
                        continue;
                    }
                    let other = &ds.ways[other_index];
                    let Some(other_name) = other.tags.get("name") else {
                        continue;
                    };
                    if other_name.chars().count() < 6 {
                        continue;
                    }
                    if similar_name(name, other_name) {
                        errors.push(TestError {
                            message: "Similarly named ways".to_string(),
                            description: None,
                            code: java_string_hash(TEST_CLASS),
                            fixable: false,
                            fix: None,
                            severity: Severity::Warning,
                            test: TEST_NAME,
                            primitives: vec![Prim::Way(way.id), Prim::Way(other.id)],
                            highlighted: vec![Prim::Way(way.id), Prim::Way(other.id)],
                            highlighted_segments: Vec::new(),
                        });
                        error_pairs.insert((index, other_index));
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

fn way_cells(projection: &crate::proj::Projection, ds: &DataSet, way: &Way) -> Vec<(i64, i64)> {
    let mut keys = Vec::new();
    let (Some(first), Some(last)) = (way.nodes.first(), way.nodes.last()) else {
        return keys;
    };
    // The original uses the first/last nodes only, rounded and floored.
    for node_id in [*first, *last] {
        let Some(node) = ds.node(node_id) else {
            continue;
        };
        let (east, north) = projection.latlon2east_north(node.lat, node.lon);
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

/// Compiling a `fancy_regex` costs milliseconds, and `similar_name` used to recompile
/// these three for every candidate pair; the fixtures spent seconds just parsing them.
static ROMAN: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    fancy_regex::Regex::new("M{0,4}(CM|CD|D?C{0,3})(XC|XL|L?X{0,3})(IX|IV|V?I{0,3})$")
        .expect("roman regex")
});
static ORDINAL: LazyLock<fancy_regex::Regex> =
    LazyLock::new(|| fancy_regex::Regex::new("\\d+(st|nd|rd|th)").expect("ordinal regex"));
static INITIAL: LazyLock<fancy_regex::Regex> =
    LazyLock::new(|| fancy_regex::Regex::new("^[A-Z] ").expect("initial regex"));

fn replace_roman(name: &str) -> String {
    ROMAN.replace_all(name, "0").into_owned()
}

fn replace_ordinal(name: &str) -> String {
    ORDINAL.replace_all(name, "0st").into_owned()
}

fn replace_initial(name: &str) -> String {
    INITIAL.replace(name, "X").into_owned()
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
    fn identical_names_are_not_similar() {
        // The rule distances are 0, and 0 means "the same name", which duplicate_way owns.
        assert!(!similar_name("Bahnhofstraße", "Bahnhofstraße"));
    }

    #[test]
    fn a_typo_is_similar() {
        assert!(similar_name("Rathausplatz", "Rathausplaz"));
    }

    #[test]
    fn differing_house_numbers_are_not_similar() {
        // The first normalization rule collapses every number to one 0, so the
        // normalized names are equal and the pair is rejected.
        assert!(!similar_name("Hauptstraße 1", "Hauptstraße 2"));
    }
}
