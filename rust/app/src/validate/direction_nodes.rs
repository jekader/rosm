//! Port of `org.openstreetmap.josm.data.validation.tests.DirectionNodes`.

use crate::osm::{DataSet, Node, Way};
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.DirectionNodes";
const TEST_NAME: &str = "Direction nodes";
const INVALID_USE_MSG: &str = "Invalid usage of direction on node";
const DISPUTED_USE_MSG: &str = "Disputed usage of direction on node";

const CLASSIFIED_HIGHWAYS: &[&str] = &[
    "motorway",
    "motorway_link",
    "trunk",
    "trunk_link",
    "primary",
    "primary_link",
    "secondary",
    "secondary_link",
    "tertiary",
    "tertiary_link",
    "unclassified",
    "residential",
    "living_street",
];

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for node in &ds.nodes {
        if !is_tagged_dir(&node.tags) {
            continue;
        }
        for (key, value) in node.tags.iter() {
            if (value == "forward" || value == "backward")
                && (key == "direction" || key.ends_with(":direction"))
            {
                check_parents(&mut errors, ds, node, &format!("{key}=forward|backward"));
            }
        }
    }
    errors
}

fn is_tagged_dir(tags: &crate::osm::Tags) -> bool {
    crate::validate::is_tagged(tags)
}

fn is_suitable_parent_way(way: &Way) -> bool {
    way.tags.contains_key("highway")
        || way.tags.contains_key("railway")
        || way.tags.contains_key("waterway")
        || way.tags.get("man_made") == Some("pipeline")
}

fn check_parents(errors: &mut Vec<TestError>, ds: &DataSet, node: &Node, tag: &str) {
    let mut ways: Vec<&Way> = Vec::new();
    let mut count = 0;
    let mut count_highways = 0;
    for way in ds
        .referrers()
        .node_ways
        .get(&node.id)
        .into_iter()
        .flatten()
        .filter_map(|id| ds.way(*id))
    {
        if is_suitable_parent_way(way) {
            ways.push(way);
            if way.tags.contains_key("highway") {
                count_highways += 1;
            }
        }
        count += 1;
    }

    // Ignore minor highways (footway, path, …) if a major highway is found.
    if count_highways > 1
        && (node.tags.contains_key("highway")
            || node.tags.get("traffic_sign") == Some("city_limit"))
    {
        let minor: Vec<&Way> = ways
            .iter()
            .copied()
            .filter(|way| {
                way.tags
                    .get("highway")
                    .is_none_or(|h| !CLASSIFIED_HIGHWAYS.contains(&h))
            })
            .collect();
        if minor.len() != count_highways {
            ways.retain(|way| !minor.iter().any(|m| std::ptr::eq(*m, *way)));
        }
    }

    // All nodes here are new (negative ids), so `needsParentWays` is true.
    let needs_parent_ways = node.id <= 0;
    let mut message = None;
    let mut severity = Severity::Error;
    if ways.is_empty() && needs_parent_ways {
        if count == 0 {
            message = Some(format!(
                "Unconnected node with {tag}. Use angle or cardinal direction"
            ));
            severity = Severity::Error;
        } else {
            message = Some(format!(
                "Node with {tag} should be connected to a linear way"
            ));
            severity = Severity::Warning;
        }
        // `INVALID_USE_MSG` for both.
    } else if ways.len() == 1 {
        let way = ways[0];
        if way.nodes.first() == Some(&node.id) || way.nodes.last() == Some(&node.id) {
            message = Some(format!("Node with {tag} on end of way"));
            severity = Severity::Other;
        }
    } else if ways.len() > 1 {
        message = Some(format!("Node with {tag} on a connection of multiple ways"));
        severity = Severity::Other;
    }
    let Some(description) = message else {
        return;
    };
    let message_text = if severity == Severity::Other {
        DISPUTED_USE_MSG
    } else {
        INVALID_USE_MSG
    };
    let mut primitives = vec![Prim::Node(node.id)];
    primitives.extend(ways.iter().map(|way| Prim::Way(way.id)));
    errors.push(TestError {
        message: message_text.to_string(),
        description: Some(description),
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives,
        highlighted: vec![Prim::Node(node.id)],
        highlighted_segments: Vec::new(),
    });
}
