//! Port of `org.openstreetmap.josm.data.validation.tests.DuplicateNode`.
//!
//! Groups nodes by their OSM-precision-rounded coordinates, then reports same-tag groups with
//! a type-specific message (from the keys of their parent ways) and remaining differently
//! tagged nodes as "Nodes at same position". Groups where every node has a distinct `ele` are
//! left alone, as in the original.

use std::collections::HashMap;

use crate::osm::{DataSet, Node, Tags};
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.DuplicateNode";
const TEST_NAME: &str = "Duplicated nodes";

const TYPES: &[&str] = &[
    "none", "highway", "railway", "waterway", "boundary", "power", "natural", "landuse", "building",
];

pub fn run(ds: &DataSet) -> Vec<TestError> {
    // Nodes are grouped by their rounded position. A linear search over the groups
    // seen so far is quadratic (minutes on a country extract); the map keeps the
    // group order while making the lookup O(1).
    let mut groups: Vec<((f64, f64), Vec<usize>)> = Vec::new();
    let mut by_position: HashMap<(u64, u64), usize> = HashMap::new();
    for (index, node) in ds.nodes.iter().enumerate() {
        let key = (
            round_to_osm_precision(node.lat),
            round_to_osm_precision(node.lon),
        );
        let position = (key.0.to_bits(), key.1.to_bits());
        if let Some(group) = by_position.get(&position) {
            groups[*group].1.push(index);
        } else {
            by_position.insert(position, groups.len());
            groups.push((key, vec![index]));
        }
    }

    let mut errors = Vec::new();
    for (_, members) in groups {
        if members.len() < 2 {
            continue;
        }
        let nodes: Vec<&Node> = members.iter().map(|index| &ds.nodes[*index]).collect();
        if distinct_elevations(&nodes) {
            continue;
        }
        errors.extend(build_errors(ds, &nodes));
    }
    errors
}

fn round_to_osm_precision(value: f64) -> f64 {
    // Java's Math.round: floor(value * 1e7 + 0.5).
    (value * 1e7 + 0.5).floor() / 1e7
}

fn distinct_elevations(nodes: &[&Node]) -> bool {
    let mut elevations: Vec<&str> = nodes
        .iter()
        .filter_map(|node| node.tags.get("ele"))
        .collect();
    elevations.sort_unstable();
    elevations.dedup();
    elevations.len() == nodes.len()
}

fn canonical_tags(tags: &Tags) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = tags
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    entries.sort();
    entries
}

/// `AbstractMap.hashCode()` of a tag map: the sum of its entries' `Tag.hashCode()`.
fn tag_map_hash(tags: &Tags) -> i32 {
    tags.iter().fold(0i32, |hash, (key, value)| {
        let entry = 961i32
            .wrapping_add(31i32.wrapping_mul(java_string_hash(key)))
            .wrapping_add(java_string_hash(value));
        hash.wrapping_add(entry)
    })
}

/// The `HashMap` bucket a key hash falls into (default capacity 16).
fn bucket(hash: i32) -> u32 {
    let spread = hash ^ ((hash as u32 >> 16) as i32);
    (spread as u32) & 15
}

fn build_errors(ds: &DataSet, nodes: &[&Node]) -> Vec<TestError> {
    // Group by tag set. `MultiMap` keys are `HashMap` keys, so same-tag groups are visited in
    // Java HashMap bucket order (capacity 16 for small inputs), not insertion order.
    type TagGroup<'a> = (i32, usize, Vec<(String, String)>, Vec<&'a Node>);
    let mut groups: Vec<TagGroup> = Vec::new();
    for node in nodes {
        let key = canonical_tags(&node.tags);
        if let Some((_, _, _, members)) = groups
            .iter_mut()
            .find(|(_, _, group_key, _)| *group_key == key)
        {
            members.push(node);
        } else {
            let hash = tag_map_hash(&node.tags);
            groups.push((hash, groups.len(), key, vec![*node]));
        }
    }
    groups.sort_by_key(|(hash, index, _, _)| (bucket(*hash), *index));

    let mut errors = Vec::new();
    let mut remaining: Vec<&Node> = Vec::new();
    for (_, _, _, members) in groups {
        if members.len() > 1 {
            errors.push(same_tag_error(ds, &members));
        } else {
            remaining.extend(members);
        }
    }
    if remaining.len() > 1 {
        errors.push(TestError {
            message: "Nodes at same position".to_string(),
            description: None,
            code: java_string_hash(TEST_CLASS),
            fixable: false,
            fix: None,
            severity: Severity::Warning,
            test: TEST_NAME,
            primitives: remaining.iter().map(|node| Prim::Node(node.id)).collect(),
            highlighted: remaining.iter().map(|node| Prim::Node(node.id)).collect(),
            highlighted_segments: Vec::new(),
        });
    }
    errors
}

fn same_tag_error(ds: &DataSet, nodes: &[&Node]) -> TestError {
    let mut types: HashMap<&str, bool> = TYPES.iter().map(|kind| (*kind, false)).collect();
    for node in nodes {
        for way in &ds.ways {
            if !way.nodes.contains(&node.id) {
                continue;
            }
            let mut typed = false;
            for kind in TYPES {
                if way.tags.contains_key(kind) {
                    types.insert(kind, true);
                    typed = true;
                }
            }
            if !typed {
                types.insert("none", true);
            }
        }
    }
    let type_count = types.values().filter(|value| **value).count();
    let (message, severity) = if type_count > 1 {
        ("Mixed type duplicated nodes", Severity::Warning)
    } else if types["highway"] {
        ("Highway duplicated nodes", Severity::Error)
    } else if types["railway"] {
        ("Railway duplicated nodes", Severity::Error)
    } else if types["waterway"] {
        ("Waterway duplicated nodes", Severity::Error)
    } else if types["boundary"] {
        ("Boundary duplicated nodes", Severity::Error)
    } else if types["power"] {
        ("Power duplicated nodes", Severity::Error)
    } else if types["natural"] {
        ("Natural duplicated nodes", Severity::Error)
    } else if types["building"] {
        ("Building duplicated nodes", Severity::Error)
    } else if types["landuse"] {
        ("Landuse duplicated nodes", Severity::Error)
    } else {
        ("Other duplicated nodes", Severity::Warning)
    };
    TestError {
        message: message.to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: true,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives: nodes.iter().map(|node| Prim::Node(node.id)).collect(),
        highlighted: nodes.iter().map(|node| Prim::Node(node.id)).collect(),
        highlighted_segments: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: i64, lat: f64, lon: f64) -> Node {
        Node {
            id,
            lat,
            lon,
            tags: Tags::new(),
        }
    }

    #[test]
    fn nodes_at_the_same_position_still_group() {
        let mut ds = DataSet::default();
        for (id, name) in [(1, "A"), (2, "B")] {
            let mut node = node(id, 1.0, 2.0);
            node.tags.put("name", name);
            ds.nodes.push(node);
        }
        let errors = run(&ds);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].message, "Nodes at same position");
        assert_eq!(errors[0].primitives.len(), 2);
    }

    /// The group search used to be a linear scan per node, which is minutes on a
    /// country extract; 50k distinct positions must stay well under the budget.
    #[test]
    fn many_distinct_positions_finish_quickly() {
        let mut ds = DataSet::default();
        for index in 0..50_000i64 {
            ds.nodes.push(node(index, index as f64 * 1e-4, index as f64 * 1e-4));
        }
        let started = std::time::Instant::now();
        let errors = run(&ds);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "grouping 50k nodes took {:?}",
            started.elapsed()
        );
    }
}
