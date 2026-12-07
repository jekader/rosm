//! Port of `org.openstreetmap.josm.data.validation.tests.Lanes`.

use std::collections::HashSet;

use crate::osm::{DataSet, Way};
use crate::validate::{Prim, Severity, TestError, is_tagged, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.Lanes";
const TEST_NAME: &str = "Lane tags";
const BLACKLIST: &[&str] = &[
    "source:lanes",
    "note:lanes",
    "proposed:lanes",
    "source:proposed:lanes",
    "piste:lanes",
];

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for way in &ds.ways {
        if !is_tagged(&way.tags) || !way.tags.contains_key("highway") {
            continue;
        }
        check_number_of_lanes_by_key(
            &mut errors,
            way,
            "lanes",
            "Number of lane dependent values inconsistent",
        );
        check_number_of_lanes_by_key(
            &mut errors,
            way,
            "lanes:forward",
            "Number of lane dependent values inconsistent in forward direction",
        );
        check_number_of_lanes_by_key(
            &mut errors,
            way,
            "lanes:backward",
            "Number of lane dependent values inconsistent in backward direction",
        );
        check_number_of_lanes(&mut errors, way);
    }
    errors
}

/// `Lanes.getLanesCount`: `|` separates the values, so the count is separators + 1.
fn lanes_count(value: &str) -> i64 {
    if value.is_empty() {
        0
    } else {
        value.matches('|').count() as i64 + 1
    }
}

fn check_number_of_lanes_by_key(
    errors: &mut Vec<TestError>,
    way: &Way,
    lanes_key: &str,
    message: &str,
) {
    let suffix = format!(":{lanes_key}");
    let mut counts: HashSet<i64> = HashSet::new();
    for (key, value) in way.tags.iter() {
        if key.ends_with(&suffix) && !BLACKLIST.contains(&key) {
            counts.insert(lanes_count(value));
        }
    }
    if counts.len() > 1 {
        errors.push(error(way.id, message));
    } else if counts.len() == 1 && way.tags.contains_key(lanes_key) {
        let lanes = way.tags.get(lanes_key).unwrap_or("");
        if let Ok(value) = lanes.parse::<i64>()
            && value > *counts.iter().next().expect("one count")
        {
            let message = format!("Number of {lanes_key} greater than *:{lanes_key}");
            errors.push(error(way.id, &message));
        }
    }
}

fn check_number_of_lanes(errors: &mut Vec<TestError>, way: &Way) {
    let Some(lanes) = way.tags.get("lanes") else {
        return;
    };
    let forward = way.tags.get("lanes:forward").unwrap_or("0");
    let backward = way.tags.get("lanes:backward").unwrap_or("0");
    if let (Ok(lanes), Ok(forward), Ok(backward)) = (
        lanes.parse::<i64>(),
        forward.parse::<i64>(),
        backward.parse::<i64>(),
    ) && lanes < forward + backward
    {
        errors.push(error(
            way.id,
            "Number of lanes:forward+lanes:backward greater than lanes",
        ));
    }
}

fn error(way_id: i64, message: &str) -> TestError {
    TestError {
        message: message.to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity: Severity::Warning,
        test: TEST_NAME,
        primitives: vec![Prim::Way(way_id)],
        highlighted: vec![Prim::Way(way_id)],
        highlighted_segments: Vec::new(),
    }
}
