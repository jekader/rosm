//! Port of `org.openstreetmap.josm.data.validation.tests.DuplicatedWayNodes`.

use crate::osm::DataSet;
use crate::validate::{java_string_hash, Prim, Severity, TestError};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.DuplicatedWayNodes";
const TEST_NAME: &str = "Duplicated way nodes";

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for way in &ds.ways {
        for pair in way.nodes.windows(2) {
            if pair[0] == pair[1] {
                errors.push(TestError {
                    message: "Duplicated way nodes".to_string(),
                    description: None,
                    code: java_string_hash(TEST_CLASS),
                    fixable: true,
                    fix: None,
                    severity: Severity::Error,
                    test: TEST_NAME,
                    primitives: vec![Prim::Way(way.id)],
                    highlighted: vec![Prim::Node(pair[1])],
                    highlighted_segments: Vec::new(),
                });
                break;
            }
        }
    }
    errors
}
