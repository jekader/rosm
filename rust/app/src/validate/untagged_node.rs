//! Port of `org.openstreetmap.josm.data.validation.tests.UntaggedNode`.

use crate::osm::DataSet;
use crate::validate::{Prim, Severity, TestError, is_tagged, java_string_hash, referrer_nodes};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.UntaggedNode";
const TEST_NAME: &str = "Untagged and unconnected nodes";
const MESSAGE: &str = "Unconnected nodes without physical tags";

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let referenced = referrer_nodes(ds);
    let mut errors = Vec::new();
    for node in &ds.nodes {
        if is_tagged(&node.tags) || referenced.contains(&node.id) {
            continue;
        }
        if node.tags.is_empty() {
            errors.push(error(Prim::Node(node.id), "No tags", true));
            continue;
        }
        for (key, value) in node.tags.iter() {
            let lower_key = key.to_lowercase();
            let lower_value = value.to_lowercase();
            let (description, fixable) =
                if lower_key.contains("fixme") || lower_value.contains("fixme") {
                    ("Has tag containing 'fixme'".to_string(), false)
                } else if key.starts_with("note")
                    || key.starts_with("comment")
                    || key.starts_with("description")
                {
                    (
                        "Has key 'note' or 'comment' or 'description'".to_string(),
                        false,
                    )
                } else if key.starts_with("created_by") {
                    ("Has key 'created_by'".to_string(), true)
                } else if key.starts_with("watch") {
                    ("Has key 'watch'".to_string(), true)
                } else if key.starts_with("source") {
                    ("Has key 'source'".to_string(), true)
                } else {
                    ("Other".to_string(), false)
                };
            errors.push(error(Prim::Node(node.id), &description, fixable));
        }
    }
    errors
}

fn error(primitive: Prim, description: &str, fixable: bool) -> TestError {
    TestError {
        message: MESSAGE.to_string(),
        description: Some(description.to_string()),
        code: java_string_hash(TEST_CLASS),
        fixable,
        fix: None,
        severity: Severity::Warning,
        test: TEST_NAME,
        primitives: vec![primitive],
        highlighted: vec![primitive],
        highlighted_segments: Vec::new(),
    }
}
