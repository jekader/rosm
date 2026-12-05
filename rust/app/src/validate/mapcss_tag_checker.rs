//! The subset of `MapCSSTagChecker`'s `combinations.mapcss` rules that the headless
//! validator needs: the "incomplete object: only …" checks for objects with a single tag
//! (and the two-tag pairs that share the same message group).
//!
//! The full MapCSS engine (`gui/mappaint/mapcss`) is a later wave. These rules are keyed by
//! the same tag names and evaluate the same `number_of_tags()` condition, so the errors they
//! produce have the original's message, description, severity, tester name and unique code.

use crate::osm::{DataSet, Tags};
use crate::validate::{java_string_hash, Prim, Severity, TestError};

const TEST_CLASS: &str =
    "org.openstreetmap.josm.data.validation.tests.MapCSSTagChecker$MapCSSTagCheckerAndRule";
const TEST_NAME: &str = "Tag checker (MapCSS based)";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Node,
    Way,
}

/// `node[x][eval(number_of_tags()) = 1]` / `way[x][…]` as in `combinations.mapcss`.
fn single_tag_rule(kind: Kind, key: &str) -> bool {
    match key {
        "access" | "area" | "lanes" | "layer" | "lit" | "name" | "ref" | "surface" => true,
        "level" => kind == Kind::Way,
        _ => false,
    }
}

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for node in &ds.nodes {
        if let Some(description) = incomplete(Kind::Node, &node.tags) {
            errors.push(error(Prim::Node(node.id), description));
        }
    }
    for way in &ds.ways {
        if let Some(description) = incomplete(Kind::Way, &way.tags) {
            errors.push(error(Prim::Way(way.id), description));
        }
    }
    errors
}

fn incomplete(kind: Kind, tags: &Tags) -> Option<String> {
    match tags.len() {
        1 => {
            let (key, value) = tags.iter().next().expect("one tag");
            if key == "tourism" && value == "attraction" {
                return Some("incomplete object: only tourism=attraction".to_string());
            }
            if single_tag_rule(kind, key) {
                return Some(format!("incomplete object: only {key}"));
            }
            None
        }
        2 => {
            let has = |key: &str| tags.get(key).is_some();
            if has("name") && has("area") {
                Some("incomplete object: only name and area".to_string())
            } else if has("name") && has("ref") {
                Some("incomplete object: only name and ref".to_string())
            } else if has("name") && tags.get("tourism") == Some("attraction") {
                Some("incomplete object: only name and tourism=attraction".to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn error(primitive: Prim, description: String) -> TestError {
    TestError {
        message: "missing tag".to_string(),
        description: Some(description),
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        severity: Severity::Warning,
        test: TEST_NAME,
        primitives: vec![primitive],
        highlighted: vec![primitive],
        highlighted_segments: Vec::new(),
    }
}
