//! Port of `org.openstreetmap.josm.data.validation.tests.UntaggedWay`.

use std::collections::HashSet;

use crate::osm::DataSet;
use crate::validate::{is_tagged, java_string_hash, Prim, Severity, TestError};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.UntaggedWay";
const TEST_NAME: &str = "Untagged, empty and one node ways";

const NAMED_WAYS: &[&str] = &[
    "motorway", "trunk", "primary", "secondary", "tertiary", "residential", "pedestrian",
];
const WHITELIST: &[&str] = &["outer", "inner", "perimeter", "edge", "outline"];

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let used_in_relations = ways_used_in_relations(ds);
    let mut errors = Vec::new();
    for way in &ds.ways {
        let tags = &way.tags;
        if !tags.is_empty() {
            if let Some(highway) = tags.get("highway") {
                if NAMED_WAYS.contains(&highway)
                    && !tags.contains_key("name")
                    && !tags.contains_key("ref")
                    && tags.get("noname") != Some("yes")
                {
                    let mut is_junction = false;
                    let mut has_name = false;
                    for (key, _) in tags.iter() {
                        has_name = key.starts_with("name:")
                            || key.ends_with("_name")
                            || key.ends_with("_ref");
                        if has_name {
                            break;
                        }
                        if key == "junction" {
                            is_junction = true;
                            break;
                        }
                    }
                    if !has_name && !is_junction {
                        errors.push(error(way.id, "Unnamed ways", Severity::Warning, false));
                    } else if is_junction {
                        errors.push(error(way.id, "Unnamed junction", Severity::Other, false));
                    }
                }
            }
        }

        if !is_tagged(tags)
            && tags.get("area") != Some("yes")
            && !used_in_relations.contains(&way.id)
        {
            if tags.is_empty() {
                errors.push(error(way.id, "Untagged ways", Severity::Warning, false));
            } else {
                errors.push(error(way.id, "Untagged ways (commented)", Severity::Warning, false));
            }
        }

        if way.nodes.is_empty() {
            errors.push(error(way.id, "Empty ways", Severity::Error, true));
        } else if way.nodes.len() == 1 {
            errors.push(error(way.id, "One node ways", Severity::Error, true));
        }
    }
    errors
}

fn ways_used_in_relations(ds: &DataSet) -> HashSet<i64> {
    let mut result = HashSet::new();
    for relation in &ds.relations {
        let multipolygon = relation.tags.get("type") == Some("multipolygon");
        for (kind, id, role) in &relation.members {
            if kind != "way" {
                continue;
            }
            if (multipolygon || WHITELIST.contains(&role.as_str()))
                && ds.way(*id).is_some_and(|way| !is_tagged(&way.tags))
            {
                result.insert(*id);
            }
        }
    }
    result
}

fn error(way_id: i64, message: &str, severity: Severity, fixable: bool) -> TestError {
    TestError {
        message: message.to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives: vec![Prim::Way(way_id)],
        highlighted: vec![Prim::Way(way_id)],
        highlighted_segments: Vec::new(),
    }
}
