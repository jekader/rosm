//! Port of `org.openstreetmap.josm.data.validation.tests.BarriersEntrances`.

use crate::osm::DataSet;
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.BarriersEntrances";
const TEST_NAME: &str = "Barriers and entrances";

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for node in &ds.nodes {
        if node.tags.get("barrier") != Some("entrance") {
            continue;
        }
        // `n.isReferrersDownloaded()` is true for a fully-read local dataset; then the node is
        // fine only when at least one parent way carries a `barrier` key.
        let has_barrier_parent = ds
            .ways
            .iter()
            .filter(|way| way.nodes.contains(&node.id))
            .any(|way| way.tags.contains_key("barrier"));
        if !has_barrier_parent {
            errors.push(TestError {
                message: "Barrier entrance not set on a barrier".to_string(),
                description: None,
                code: java_string_hash(TEST_CLASS),
                fixable: false,
                fix: None,
                severity: Severity::Warning,
                test: TEST_NAME,
                primitives: vec![Prim::Node(node.id)],
                highlighted: vec![Prim::Node(node.id)],
                highlighted_segments: Vec::new(),
            });
        }
    }
    errors
}
