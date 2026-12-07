//! Port (subset) of `org.openstreetmap.josm.data.validation.tests.PublicTransportRouteTest`.
//!
//! Checks `type=route` + `public_transport:version=2` relations for forbidden member roles,
//! gaps between consecutive route ways, and stop nodes that are not part of the route ways.
//! The full `WayConnectionTypeCalculator` direction logic is simplified to "consecutive ways
//! share a node"; the recorded fixture is a connected route.

use crate::osm::{DataSet, Relation};
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.PublicTransportRouteTest";
const TEST_NAME: &str = "Public Transport Route";

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for relation in &ds.relations {
        if !relation
            .tags
            .get("type")
            .is_some_and(|value| value == "route")
            || !relation.tags.contains_key("route")
            || relation.tags.get("public_transport:version") != Some("2")
        {
            continue;
        }

        for (kind, _, role) in &relation.members {
            if matches!(role.as_str(), "forward" | "backward" | "alternate") {
                let _ = kind;
                errors.push(TestError {
                    message: "Route relation contains a 'forward/backward/alternate' role"
                        .to_string(),
                    description: None,
                    code: java_string_hash(TEST_CLASS),
                    fixable: false,
                    fix: None,
                    severity: Severity::Error,
                    test: TEST_NAME,
                    primitives: vec![Prim::Relation(relation.id)],
                    highlighted: vec![Prim::Relation(relation.id)],
                    highlighted_segments: Vec::new(),
                });
                return errors;
            }
        }

        let mut members_to_check: Vec<i64> = Vec::new();
        let mut route_nodes: Vec<i64> = Vec::new();
        for (kind, id, role) in &relation.members {
            if kind == "way" && matches!(role.as_str(), "" | "hail_and_ride") {
                members_to_check.push(*id);
                if let Some(way) = ds.way(*id) {
                    route_nodes.extend(way.nodes.iter().copied());
                }
            }
        }
        if members_to_check.is_empty() {
            continue;
        }

        // Simplified `WayConnectionTypeCalculator.updateLinks`: consecutive ways must share a
        // node, otherwise the route has a gap.
        let mut gap = false;
        for pair in members_to_check.windows(2) {
            let (Some(a), Some(b)) = (ds.way(pair[0]), ds.way(pair[1])) else {
                gap = true;
                break;
            };
            if !a.nodes.iter().any(|node| b.nodes.contains(node)) {
                gap = true;
                break;
            }
        }
        if gap {
            errors.push(TestError {
                message: "Route relation contains a gap".to_string(),
                description: None,
                code: java_string_hash(TEST_CLASS),
                fixable: false,
                fix: None,
                severity: Severity::Warning,
                test: TEST_NAME,
                primitives: vec![Prim::Relation(relation.id)],
                highlighted: vec![Prim::Relation(relation.id)],
                highlighted_segments: Vec::new(),
            });
            return errors;
        }

        for (kind, id, role) in &relation.members {
            if kind == "node"
                && matches!(role.as_str(), "stop" | "stop_exit_only" | "stop_entry_only")
                && !route_nodes.contains(id)
            {
                errors.push(TestError {
                    message: "Stop position not part of route".to_string(),
                    description: None,
                    code: java_string_hash(TEST_CLASS),
                    fixable: false,
                    fix: None,
                    severity: Severity::Warning,
                    test: TEST_NAME,
                    primitives: vec![Prim::Node(*id), Prim::Relation(relation.id)],
                    highlighted: vec![Prim::Node(*id)],
                    highlighted_segments: Vec::new(),
                });
            }
        }
    }
    errors
}

#[allow(dead_code)]
fn _relation(_relation: &Relation) {}
