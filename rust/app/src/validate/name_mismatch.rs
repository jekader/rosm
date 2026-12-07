//! Port of `org.openstreetmap.josm.data.validation.tests.NameMismatch`.

use std::collections::HashSet;

use crate::osm::{DataSet, Tags};
use crate::validate::{Prim, Severity, TestError, is_tagged, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.NameMismatch";
const TEST_NAME: &str = "Missing name:* translation";

const EXCLUSIONS: &[&str] = &[
    "name:botanical",
    "name:etymology:wikidata",
    "name:full",
    "name:genitive",
    "name:left",
    "name:prefix",
    "name:right",
    "name:source",
];

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for node in &ds.nodes {
        check(&mut errors, Prim::Node(node.id), &node.tags);
    }
    for way in &ds.ways {
        check(&mut errors, Prim::Way(way.id), &way.tags);
    }
    for relation in &ds.relations {
        check(&mut errors, Prim::Relation(relation.id), &relation.tags);
    }
    errors
}

fn check(errors: &mut Vec<TestError>, primitive: Prim, tags: &Tags) {
    if !is_tagged(tags) {
        return;
    }
    let names: HashSet<&str> = tags
        .iter()
        .filter(|(key, _)| key.starts_with("name:") && !EXCLUSIONS.contains(key))
        .map(|(_, value)| value)
        .collect();
    if names.is_empty() {
        return;
    }
    let Some(name) = tags.get("name") else {
        errors.push(error(
            primitive,
            "A name is missing, even though name:* exists.",
            None,
        ));
        return;
    };
    if names.contains(name) {
        return;
    }
    let parts: Vec<&str> = name.split(" - ").collect();
    if parts.len() == 1 {
        errors.push(error(
            primitive,
            "Missing name:* translation",
            Some(format!(
                "Missing name:*={name}. Add tag with correct language key."
            )),
        ));
        return;
    }
    for part in parts {
        if !names.contains(part) {
            errors.push(error(
                primitive,
                "Missing name:* translation",
                Some(format!(
                    "Missing name:*={part}. Add tag with correct language key."
                )),
            ));
        }
    }
}

fn error(primitive: Prim, message: &str, description: Option<String>) -> TestError {
    TestError {
        message: message.to_string(),
        description,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity: Severity::Other,
        test: TEST_NAME,
        primitives: vec![primitive],
        highlighted: vec![primitive],
        highlighted_segments: Vec::new(),
    }
}
