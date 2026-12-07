//! Port of `org.openstreetmap.josm.data.validation.tests.SelfIntersectingWay`.

use std::collections::HashSet;

use crate::osm::DataSet;
use crate::validate::{java_string_hash, Prim, Severity, TestError};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.SelfIntersectingWay";
const TEST_NAME: &str = "Self-intersecting ways";

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for way in &ds.ways {
        let last = way.nodes.len();
        if last < 2 {
            continue;
        }
        let first = way.nodes[0];
        let mut nodes: HashSet<i64> = HashSet::new();
        nodes.insert(first);
        let mut count_first = 0;
        let mut count_last = 0;
        for i in 1..last {
            let node = way.nodes[i];
            if nodes.contains(&node) {
                let mut ok = false;
                if node == first {
                    if count_first == 0 {
                        ok = true;
                    }
                    count_first += 1;
                } else if i + 1 == last {
                    if count_last == 0 {
                        ok = true;
                    }
                    count_last += 1;
                }
                if !ok || count_first + count_last > 1 {
                    errors.push(TestError {
                        message: "Self-intersecting ways".to_string(),
                        description: None,
                        code: java_string_hash(TEST_CLASS),
                        fixable: false,
                        fix: None,
                        severity: Severity::Warning,
                        test: TEST_NAME,
                        primitives: vec![Prim::Way(way.id)],
                        highlighted: vec![Prim::Node(node)],
                        highlighted_segments: Vec::new(),
                    });
                    break;
                }
            } else {
                nodes.insert(node);
            }
        }
    }
    errors
}
