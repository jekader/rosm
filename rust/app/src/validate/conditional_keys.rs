//! Port of `org.openstreetmap.josm.data.validation.tests.ConditionalKeys`.
//!
//! Validates `*:conditional` key syntax and `<value> @ (<condition>)` values. The original also
//! asks `OpeningHourTest` about conditions that look like times; that dependency is not ported
//! yet, so such conditions are accepted here (the rest of the check is independent of it).

use crate::osm::{DataSet, Tags};
use crate::validate::{Prim, Severity, TestError, is_tagged, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.ConditionalKeys";
const TEST_NAME: &str = "Conditional Keys";

const RESTRICTION_TYPES: &[&str] = &[
    "oneway",
    "toll",
    "noexit",
    "maxspeed",
    "minspeed",
    "maxstay",
    "maxweight",
    "maxaxleload",
    "maxheight",
    "maxwidth",
    "maxlength",
    "overtaking",
    "maxgcweight",
    "maxgcweightrating",
    "fee",
    "restriction",
    "interval",
    "duration",
    "dog",
    "maxweightrating",
];
const RESTRICTION_VALUES: &[&str] = &[
    "yes",
    "official",
    "designated",
    "destination",
    "delivery",
    "customers",
    "permissive",
    "private",
    "agricultural",
    "forestry",
    "no",
    "permit",
];
const TRANSPORT_MODES: &[&str] = &[
    "access",
    "foot",
    "ski",
    "inline_skates",
    "ice_skates",
    "horse",
    "vehicle",
    "bicycle",
    "carriage",
    "trailer",
    "caravan",
    "motor_vehicle",
    "motorcycle",
    "moped",
    "mofa",
    "motorcar",
    "motorhome",
    "psv",
    "bus",
    "taxi",
    "tourist_bus",
    "goods",
    "hgv",
    "agricultural",
    "atv",
    "snowmobile",
    "hgv_articulated",
    "ski:nordic",
    "ski:alpine",
    "ski:telemark",
    "coach",
    "golf_cart",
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
    for (key, value) in tags.iter() {
        if !matches_conditional_key(key) {
            continue;
        }
        if !is_key_valid(key) {
            errors.push(error(primitive, format!("Wrong syntax in {key} key")));
            continue;
        }
        if let Some(problem) = validate_value(key, value) {
            errors.push(error(primitive, format!("Error in {key} value: {problem}")));
        }
    }
}

/// `:conditional(:.*)?$` searched anywhere in the key.
fn matches_conditional_key(key: &str) -> bool {
    let needle = ":conditional";
    let Some(position) = key.find(needle) else {
        return false;
    };
    let rest = &key[position + needle.len()..];
    rest.is_empty() || rest.starts_with(':')
}

fn is_key_valid(key: &str) -> bool {
    let Some(stripped) = key.strip_suffix(":conditional") else {
        return false;
    };
    let parts: Vec<&str> = stripped.split(':').collect();
    valid_three(&parts) || valid_one(&parts) || valid_two(&parts)
}

fn valid_three(parts: &[&str]) -> bool {
    parts.len() == 3
        && is_restriction_type(parts[0])
        && is_transportation_mode(parts[1])
        && is_direction(parts[2])
}

fn valid_two(parts: &[&str]) -> bool {
    parts.len() == 2
        && ((is_restriction_type(parts[0])
            && (is_transportation_mode(parts[1]) || is_direction(parts[1])))
            || (is_transportation_mode(parts[0]) && is_direction(parts[1])))
}

fn valid_one(parts: &[&str]) -> bool {
    parts.len() == 1 && (is_restriction_type(parts[0]) || is_transportation_mode(parts[0]))
}

fn is_restriction_type(part: &str) -> bool {
    RESTRICTION_TYPES.contains(&part)
}

fn is_transportation_mode(part: &str) -> bool {
    TRANSPORT_MODES.contains(&part)
}

fn is_direction(part: &str) -> bool {
    part == "forward" || part == "backward"
}

/// `ConditionalValue.parse` + `validateValue`, without the OpeningHourTest branch.
fn validate_value(key: &str, value: &str) -> Option<String> {
    let parts = match parse_conditional(value) {
        Ok(parts) => parts,
        Err(message) => return Some(message),
    };
    let first = key.split(':').next().unwrap_or("");
    for (restriction_value, _conditions) in parts {
        if is_transportation_mode(first)
            && !RESTRICTION_VALUES.contains(&restriction_value.as_str())
        {
            return Some(format!(
                "{restriction_value} is not a valid restriction value"
            ));
        }
    }
    None
}

/// Splits `value @ condition[; value @ condition]` into `(value, conditions)`.
pub(crate) fn parse_conditional(value: &str) -> Result<Vec<(String, Vec<String>)>, String> {
    const PATTERN_ERROR: &str = "Does not match pattern 'restriction value @ condition'";
    let mut result = Vec::new();
    for part in split_outside_parentheses(value) {
        let Some((restriction, condition)) = part.split_once('@') else {
            return Err(PATTERN_ERROR.to_string());
        };
        let restriction = restriction.trim();
        if restriction.is_empty()
            || restriction.starts_with('@')
            || restriction.contains('@')
            || restriction.chars().next().is_some_and(char::is_whitespace)
        {
            return Err(PATTERN_ERROR.to_string());
        }
        let condition = condition.trim();
        let valid_condition = if let Some(inner) = condition
            .strip_prefix('(')
            .and_then(|rest| rest.strip_suffix(')'))
        {
            !inner.is_empty() && !inner.starts_with(char::is_whitespace) && !inner.contains(')')
        } else {
            !condition.is_empty()
                && !condition
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace() || matches!(c, ';' | '(' | ')'))
                && !condition.chars().any(|c| matches!(c, ';' | '(' | ')'))
        };
        if !valid_condition {
            return Err(PATTERN_ERROR.to_string());
        }
        let inner = condition
            .strip_prefix('(')
            .and_then(|rest| rest.strip_suffix(')'))
            .unwrap_or(condition);
        let conditions = inner
            .replace(['(', ')'], "")
            .split(" AND ")
            .map(|part| part.to_string())
            .collect();
        result.push((restriction.to_string(), conditions));
    }
    if result.is_empty() {
        return Err(PATTERN_ERROR.to_string());
    }
    Ok(result)
}

fn split_outside_parentheses(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (index, c) in value.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ';' if depth == 0 => {
                parts.push(&value[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&value[start..]);
    parts
}

fn error(primitive: Prim, message: String) -> TestError {
    TestError {
        message,
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity: Severity::Warning,
        test: TEST_NAME,
        primitives: vec![primitive],
        highlighted: vec![primitive],
        highlighted_segments: Vec::new(),
    }
}
