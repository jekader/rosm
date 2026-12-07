//! Port of `org.openstreetmap.josm.data.validation.tests.WayConnectedToArea`.

use crate::osm::{DataSet, Node, Way};
use crate::validate::{java_string_hash, Prim, Severity, TestError};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.WayConnectedToArea";
const TEST_NAME: &str = "Way connected to Area";

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for way in &ds.ways {
        if way.is_closed() || !way.tags.contains_key("highway") {
            continue;
        }
        let (Some(first), Some(last)) = (way.nodes.first(), way.nodes.last()) else {
            continue;
        };
        check_end(ds, way, *first, &mut errors);
        check_end(ds, way, *last, &mut errors);
    }
    errors
}

fn check_end(ds: &DataSet, way: &Way, node_id: i64, errors: &mut Vec<TestError>) {
    let referrers: Vec<&Way> = ds
        .ways
        .iter()
        .filter(|other| other.nodes.contains(&node_id))
        .collect();
    let has_highway = referrers
        .iter()
        .any(|other| other.id != way.id && other.tags.contains_key("highway"));
    if has_highway {
        return;
    }
    if referrers
        .iter()
        .any(|other| other.tags.get("route") == Some("ferry"))
    {
        return;
    }
    let Some(node) = ds.node(node_id) else {
        return;
    };
    for other in referrers {
        if is_area(other) {
            add_possible_error(way, node, other, errors);
        }
        // The multipolygon-relation branch is not ported yet.
    }
}

fn add_possible_error(way: &Way, node: &Node, area: &Way, errors: &mut Vec<TestError>) {
    // Avoid "legal" cases (see #10655 and #17036).
    if way.tags.contains_key("highway")
        && node.tags.get("leisure") == Some("slipway")
        && area.tags.get("natural") == Some("water")
    {
        return;
    }
    if node.tags.get("noexit") == Some("yes") {
        return;
    }
    errors.push(TestError {
        message: "Way terminates on Area".to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity: Severity::Warning,
        test: TEST_NAME,
        primitives: vec![Prim::Way(way.id), Prim::Way(area.id)],
        highlighted: vec![Prim::Node(node.id)],
        highlighted_segments: Vec::new(),
    });
}

/// `WayConnectedToArea.isArea`: `landuse` or `natural`, plus an area map style.
fn is_area(way: &Way) -> bool {
    (way.tags.contains_key("landuse") || way.tags.contains_key("natural")) && way.has_area_style()
}
