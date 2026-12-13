//! Port of `org.openstreetmap.josm.data.validation.tests.DuplicateWay`.
//!
//! Two ways are compared by their ordered node coordinates (closed ways rotated to the node
//! with the lowest JOSM id) and their tags after discardable keys are removed. Identical
//! coordinates+tags is an error; identical coordinates with differing tags is a warning.
//! Directionless ways are reversed when that matches a previously seen coordinate list, as in
//! the original.

use std::collections::HashSet;

use crate::osm::{DataSet, Tags, Way};
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.DuplicateWay";
const TEST_NAME: &str = "Duplicated ways";

/// `AbstractPrimitive.getDiscardableKeys()` defaults.
pub(crate) const DISCARDABLE: &[&str] = &[
    "created_by",
    "current_id",
    "geobase:datasetName",
    "geobase:uuid",
    "KSJ2:ADS",
    "KSJ2:ARE",
    "KSJ2:AdminArea",
    "KSJ2:COP_label",
    "KSJ2:DFD",
    "KSJ2:INT",
    "KSJ2:INT_label",
    "KSJ2:LOC",
    "KSJ2:LPN",
    "KSJ2:OPC",
    "KSJ2:PubFacAdmin",
    "KSJ2:RAC",
    "KSJ2:RAC_label",
    "KSJ2:RIC",
    "KSJ2:RIN",
    "KSJ2:WSC",
    "KSJ2:coordinate",
    "KSJ2:curve_id",
    "KSJ2:curve_type",
    "KSJ2:filename",
    "KSJ2:lake_id",
    "KSJ2:lat",
    "KSJ2:long",
    "KSJ2:river_id",
    "LINZ:dataset",
    "LINZ:layer",
    "LINZ:source_version",
    "LINZ2OSM:dataset",
    "LINZ2OSM:layer",
    "linz2osm:objectid",
    "LINZ2OSM:source_version",
    "fid",
    "odbl",
    "odbl:note",
    "osmarender:nameDirection",
    "osmarender:renderName",
    "osmarender:renderRef",
    "osmarender:rendernames",
    "SK53_bulk:load",
    "sub_sea:type",
    "tiger:source",
    "tiger:separated",
    "tiger:tlid",
    "tiger:upload_uuid",
    "import_uuid",
    "gnis:import_uuid",
    "yh:LINE_NAME",
    "yh:LINE_NUM",
    "yh:STRUCTURE",
    "yh:TOTYUMONO",
    "yh:TYPE",
    "yh:WIDTH",
    "yh:WIDTH_RANK",
];

struct Group {
    hash: i32,
    coords: Vec<(f64, f64)>,
    tags: Vec<(String, String)>,
    ways: Vec<i64>,
}

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut known_hashes: HashSet<i32> = HashSet::new();
    let mut by_tags: Vec<Group> = Vec::new();
    let mut by_coords: Vec<Group> = Vec::new();
    // Hash → group indexes. Searching the group list linearly per way is quadratic
    // (minutes on a country extract); the map keeps the group order intact.
    let mut tags_groups: std::collections::HashMap<i32, Vec<usize>> =
        std::collections::HashMap::new();
    let mut coords_groups: std::collections::HashMap<i32, Vec<usize>> =
        std::collections::HashMap::new();

    for way in &ds.ways {
        let Some(mut coords) = ordered_coords(ds, way) else {
            continue;
        };
        if !has_direction_keys(&way.tags) {
            let hash = coords_hash(&coords);
            if !known_hashes.contains(&hash) {
                let mut reversed = coords.clone();
                reversed.reverse();
                let reverse_hash = coords_hash(&reversed);
                if !known_hashes.contains(&reverse_hash) {
                    known_hashes.insert(hash);
                } else {
                    coords = reversed;
                }
            }
        }
        let tags = filtered_tags(&way.tags);
        insert(
            &mut by_tags,
            &mut tags_groups,
            &coords,
            &tags,
            way.id,
            true,
        );
        insert(
            &mut by_coords,
            &mut coords_groups,
            &coords,
            &[],
            way.id,
            false,
        );
    }

    let mut errors = Vec::new();
    for group in ordered(&by_tags) {
        if group.ways.len() > 1 {
            errors.push(error(
                "Duplicated ways",
                Severity::Error,
                fixable(ds, &group.ways),
                &group.ways,
            ));
        }
    }
    for group in ordered(&by_coords) {
        if group.ways.len() <= 1 {
            continue;
        }
        // Report only when at least some tags differ; otherwise it was already an error above.
        let mut first: Option<Vec<(String, String)>> = None;
        let mut differs = false;
        for id in &group.ways {
            let tags = filtered_tags(&ds.way(*id).expect("grouped way").tags);
            match &first {
                None => first = Some(tags),
                Some(other) if other.as_slice() != tags.as_slice() => {
                    differs = true;
                    break;
                }
                Some(_) => {}
            }
        }
        if differs {
            errors.push(error(
                "Ways with same position",
                Severity::Warning,
                false,
                &group.ways,
            ));
        }
    }
    errors
}

fn insert(
    groups: &mut Vec<Group>,
    index: &mut std::collections::HashMap<i32, Vec<usize>>,
    coords: &[(f64, f64)],
    tags: &[(String, String)],
    way: i64,
    with_tags: bool,
) {
    let hash = if with_tags {
        let coords_hash = coords_hash(coords);
        let tags_hash = tags_hash(tags);
        961i32
            .wrapping_add(31i32.wrapping_mul(coords_hash))
            .wrapping_add(tags_hash)
    } else {
        31i32.wrapping_add(coords_hash(coords))
    };
    if let Some(candidates) = index.get(&hash) {
        for &group_index in candidates {
            let group = &mut groups[group_index];
            if group.coords.as_slice() == coords && (!with_tags || group.tags.as_slice() == tags) {
                group.ways.push(way);
                return;
            }
        }
    }
    index.entry(hash).or_default().push(groups.len());
    groups.push(Group {
        hash,
        coords: coords.to_vec(),
        tags: tags.to_vec(),
        ways: vec![way],
    });
}

/// Java `HashMap` iteration order: bucket, then insertion order (capacity 16, growing).
fn ordered(groups: &[Group]) -> Vec<&Group> {
    let mut capacity = 16usize;
    while groups.len() > capacity * 3 / 4 {
        capacity *= 2;
    }
    let mut result: Vec<&Group> = groups.iter().collect();
    // `sort_by_key` is stable, so equal buckets keep insertion order, like a Java HashMap bin.
    result.sort_by_key(|group| {
        ((group.hash ^ ((group.hash as u32 >> 16) as i32)) as u32) & (capacity as u32 - 1)
    });
    result
}

/// `DuplicateWay.getOrderedNodes`: closed ways start at the node with the lowest JOSM id.
/// JOSM assigns local ids in file order (later nodes get lower ids), so the last-seen node is
/// the lowest.
fn ordered_coords(ds: &DataSet, way: &Way) -> Option<Vec<(f64, f64)>> {
    let coords: Vec<Option<(f64, f64)>> = way
        .nodes
        .iter()
        .map(|id| ds.node(*id).map(|node| (node.lat, node.lon)))
        .collect();
    if coords.iter().any(Option::is_none) {
        return None;
    }
    let coords: Vec<(f64, f64)> = coords.into_iter().map(Option::unwrap).collect();
    if !way.is_closed() || way.nodes.len() < 2 {
        return Some(coords);
    }
    let mut lowest_index = 0;
    let mut lowest_position = 0;
    for (index, id) in way.nodes.iter().enumerate() {
        let position = ds.node_position(*id).unwrap_or(0);
        if position >= lowest_position {
            lowest_position = position;
            lowest_index = index;
        }
    }
    let mut result = Vec::with_capacity(coords.len());
    result.extend_from_slice(&coords[lowest_index..coords.len().saturating_sub(1)]);
    result.extend_from_slice(&coords[..lowest_index]);
    result.push(coords[lowest_index]);
    Some(result)
}

fn filtered_tags(tags: &Tags) -> Vec<(String, String)> {
    let mut result: Vec<(String, String)> = tags
        .iter()
        .filter(|(key, _)| !DISCARDABLE.contains(key))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    result.sort();
    result
}

fn coords_hash(coords: &[(f64, f64)]) -> i32 {
    let mut result = 1i32;
    for (lat, lon) in coords {
        let latlon = 961i32
            .wrapping_add(31i32.wrapping_mul(double_hash(*lat)))
            .wrapping_add(double_hash(*lon));
        result = 31i32.wrapping_mul(result).wrapping_add(latlon);
    }
    result
}

fn tags_hash(tags: &[(String, String)]) -> i32 {
    tags.iter().fold(0i32, |hash, (key, value)| {
        let entry = 961i32
            .wrapping_add(31i32.wrapping_mul(java_string_hash(key)))
            .wrapping_add(java_string_hash(value));
        hash.wrapping_add(entry)
    })
}

fn double_hash(value: f64) -> i32 {
    let bits = value.to_bits();
    (bits ^ (bits >> 32)) as u32 as i32
}

/// `Way.hasDirectionKeys()` for the default direction-key search pattern.
fn has_direction_keys(tags: &Tags) -> bool {
    let oneway = tags.get("oneway");
    let oneway_false = oneway == Some("no");
    if oneway.is_some_and(|value| !["no", "false", "0"].contains(&value)) {
        return true;
    }
    if tags.get("waterway").is_some_and(|value| {
        ["stream", "river", "ditch", "drain", "tidal_channel"].contains(&value)
    }) {
        return true;
    }
    if tags
        .get("piste:type")
        .is_some_and(|value| ["downhill", "sled"].contains(&value))
        && tags.get("area") != Some("yes")
    {
        return true;
    }
    if tags.get("man_made") == Some("piste:halfpipe") && tags.get("area") != Some("yes") {
        return true;
    }
    if tags.get("junction") == Some("circular") && tags.get("oneway") != Some("no") {
        return true;
    }
    if tags.get("junction") == Some("roundabout") {
        return true;
    }
    if tags
        .get("highway")
        .is_some_and(|value| ["motorway", "motorway_link"].contains(&value))
        && !oneway_false
        && tags.get("oneway") != Some("reversible")
    {
        return true;
    }
    if tags.get("aerialway").is_some_and(|value| {
        [
            "chair_lift",
            "rope_tow",
            "magic_carpet",
            "zip_line",
            "drag_lift",
            "t-bar",
            "j-bar",
            "platter",
        ]
        .contains(&value)
    }) && !oneway_false
    {
        return true;
    }
    false
}

fn fixable(ds: &DataSet, ways: &[i64]) -> bool {
    if ways.len() < 2 {
        return false;
    }
    let with_relations = ways
        .iter()
        .filter(|id| {
            ds.relations.iter().any(|relation| {
                relation
                    .members
                    .iter()
                    .any(|(kind, member, _)| kind == "way" && member == *id)
            })
        })
        .count();
    with_relations <= 1
}

fn error(message: &str, severity: Severity, fixable: bool, ways: &[i64]) -> TestError {
    TestError {
        message: message.to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives: ways.iter().map(|id| Prim::Way(*id)).collect(),
        highlighted: ways.iter().map(|id| Prim::Way(*id)).collect(),
        highlighted_segments: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::Node;

    #[test]
    fn identical_ways_are_grouped() {
        let mut ds = DataSet::default();
        for id in [1, 2] {
            ds.nodes.push(Node {
                id,
                lat: id as f64,
                lon: 0.0,
                tags: Tags::new(),
            });
        }
        for way in [10, 11] {
            ds.ways.push(Way {
                id: way,
                nodes: vec![1, 2],
                tags: Tags::new(),
            });
        }
        let errors = run(&ds);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].message, "Duplicated ways");
        assert_eq!(errors[0].primitives.len(), 2);
    }

    /// Grouping used to scan every group seen so far, which is minutes on a
    /// country extract; 50k distinct ways must stay well under the budget.
    #[test]
    fn many_distinct_ways_finish_quickly() {
        let mut ds = DataSet::default();
        for index in 0..50_000i64 {
            ds.nodes.push(Node {
                id: index * 2,
                lat: index as f64,
                lon: 1.0,
                tags: Tags::new(),
            });
            ds.nodes.push(Node {
                id: index * 2 + 1,
                lat: index as f64,
                lon: 2.0,
                tags: Tags::new(),
            });
            ds.ways.push(Way {
                id: index,
                nodes: vec![index * 2, index * 2 + 1],
                tags: Tags::new(),
            });
        }
        ds.rebuild_indexes();
        let started = std::time::Instant::now();
        let errors = run(&ds);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "grouping 50k ways took {:?}",
            started.elapsed()
        );
    }
}
