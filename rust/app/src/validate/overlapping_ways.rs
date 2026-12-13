//! Port (subset) of `org.openstreetmap.josm.data.validation.tests.OverlappingWays`.
//!
//! Detects the same node pair used by more than one non-area way segment, plus ways that
//! contain the same segment twice. Layer separation and the highway/railway/waterway/linear
//! message table are implemented; area-only overlaps are ignored as in the original.

use std::collections::HashMap;

use crate::osm::{DataSet, Tags};
use crate::validate::{Prim, SegmentRef, Severity, TestError, is_tagged, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.OverlappingWays";
const TEST_NAME: &str = "Overlapping ways";

const IGNORED_KEYS: &[&str] = &[
    "barrier",
    "indoor",
    "building",
    "building:part",
    "historic:building",
    "demolished:building",
    "removed:building",
    "disused:building",
    "abandoned:building",
    "proposed:building",
    "man_made",
];

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    let mut pairs: Vec<((i64, i64), Vec<SegmentRef>)> = Vec::new();
    // Searching `pairs` linearly for every segment is quadratic on a country
    // extract; the map keeps the pair order while making the lookup O(1).
    let mut pair_index: HashMap<(i64, i64), usize> = HashMap::new();

    for way in &ds.ways {
        let mut seen: HashMap<(i64, i64), usize> = HashMap::new();
        let mut duplicates: Vec<SegmentRef> = Vec::new();
        for (index, pair) in way.nodes.windows(2).enumerate() {
            let key = (pair[0].min(pair[1]), pair[0].max(pair[1]));
            if seen.insert(key, index).is_some() {
                duplicates.push(SegmentRef {
                    way: way.id,
                    first: pair[0],
                    second: pair[1],
                });
            }
        }
        if !duplicates.is_empty() {
            errors.push(TestError {
                message: "Way contains segment twice".to_string(),
                description: None,
                code: java_string_hash(TEST_CLASS),
                fixable: false,
                fix: None,
                severity: Severity::Error,
                test: TEST_NAME,
                primitives: vec![Prim::Way(way.id)],
                highlighted: Vec::new(),
                highlighted_segments: duplicates,
            });
            continue;
        }
        if ignored(&way.tags) || (concerns_area(&way.tags) || !is_tagged(&way.tags)) {
            continue;
        }
        for (index, pair) in way.nodes.windows(2).enumerate() {
            let key = (pair[0].min(pair[1]), pair[0].max(pair[1]));
            let segment = SegmentRef {
                way: way.id,
                first: pair[0],
                second: pair[1],
            };
            if let Some(&pair) = pair_index.get(&key) {
                pairs[pair].1.push(segment);
            } else {
                pair_index.insert(key, pairs.len());
                pairs.push((key, vec![segment]));
            }
            let _ = index;
        }
    }

    let mut seen_ways: Vec<Vec<i64>> = Vec::new();
    for (_, segments) in pairs {
        if segments.len() <= 1 {
            continue;
        }
        // Group by layer (null and "0" are the same).
        let mut layers: Vec<(Option<String>, Vec<SegmentRef>)> = Vec::new();
        for segment in &segments {
            let layer = ds
                .way(segment.way)
                .and_then(|way| way.tags.get("layer"))
                .filter(|layer| *layer != "0")
                .map(str::to_string);
            if let Some((_, list)) = layers.iter_mut().find(|(value, _)| *value == layer) {
                list.push(*segment);
            } else {
                layers.push((layer, vec![*segment]));
            }
        }
        for (_, group) in layers {
            if group.len() <= 1 {
                continue;
            }
            analyse(ds, &group, &mut seen_ways, &mut errors);
        }
    }
    errors
}

fn ignored(tags: &Tags) -> bool {
    IGNORED_KEYS.iter().any(|key| tags.contains_key(key))
        || tags.get("tourism") == Some("camp_site")
}

fn concerns_area(tags: &Tags) -> bool {
    const AREA_KEYS: &[&str] = &[
        "building",
        "building:part",
        "landuse",
        "leisure",
        "natural",
        "amenity",
        "shop",
        "tourism",
        "place",
        "area:highway",
        "man_made",
        "waterway",
        "boundary",
    ];
    tags.contains_key("area") || AREA_KEYS.iter().any(|key| tags.contains_key(key))
}

fn other_linear(tags: &Tags) -> bool {
    tags.contains_key("barrier")
        || tags.contains_key("addr:interpolation")
        || tags.contains_key("route")
        || tags.contains_key("ford")
        || matches!(
            tags.get("natural"),
            Some("tree_row") | Some("cliff") | Some("ridge")
        )
        || matches!(
            tags.get("power"),
            Some("line") | Some("minor_line") | Some("cable") | Some("portal")
        )
        || tags.get("man_made") == Some("pipeline")
}

fn analyse(
    ds: &DataSet,
    group: &[SegmentRef],
    seen_ways: &mut Vec<Vec<i64>>,
    errors: &mut Vec<TestError>,
) {
    let ways: Vec<i64> = group.iter().map(|segment| segment.way).collect();
    if seen_ways.contains(&ways) {
        return;
    }
    let mut count_highway = 0;
    let mut count_railway = 0;
    let mut count_waterway = 0;
    let mut count_other = 0;
    let mut areas = 0;
    for segment in group {
        let Some(way) = ds.way(segment.way) else {
            continue;
        };
        let area = concerns_area(&way.tags);
        if way.tags.contains_key("highway") {
            if !area {
                count_highway += 1;
            }
        } else if way.tags.contains_key("railway") {
            if !area {
                count_railway += 1;
            }
        } else if way.tags.contains_key("waterway") {
            if !area {
                count_waterway += 1;
            }
        } else if !area && other_linear(&way.tags) {
            count_other += 1;
        }
        if area {
            areas += 1;
        }
    }
    if areas == group.len() {
        return;
    }
    let all_known = count_highway + count_railway + count_waterway + count_other;
    let (message, severity) = if count_highway > 1 {
        ("Overlapping highways", Severity::Error)
    } else if count_railway > 1 {
        ("Overlapping railways", Severity::Error)
    } else if count_waterway > 1 {
        ("Overlapping waterways", Severity::Error)
    } else if count_highway > 0 && count_highway < all_known {
        ("Highway shares segment with linear way", Severity::Warning)
    } else if count_railway > 0 && count_railway < all_known {
        ("Railway shares segment with linear way", Severity::Warning)
    } else if count_waterway > 0 && count_waterway < all_known {
        ("Waterway shares segment with linear way", Severity::Warning)
    } else {
        return;
    };
    seen_ways.push(ways.clone());
    errors.push(TestError {
        message: message.to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives: ways.into_iter().map(Prim::Way).collect(),
        highlighted: Vec::new(),
        highlighted_segments: group.to_vec(),
    });
}
