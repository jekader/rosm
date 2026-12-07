//! Port of `org.openstreetmap.josm.data.validation.tests.ConditionalKeys`.
//!
//! Validates `*:conditional` key syntax and `<value> @ (<condition>)` values. The original also
//! asks `OpeningHourTest` about conditions that look like times; that dependency is not ported
//! yet, so such conditions are accepted here (the rest of the check is independent of it).

use crate::model::{DataSet, Tags};

use super::{Primitive, Severity, ValidationError, is_tagged};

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

pub(super) fn run(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    for node in data.nodes.values() {
        check(&mut errors, Primitive::Node(node.id), &node.tags);
    }
    for way in data.ways.values() {
        check(&mut errors, Primitive::Way(way.id), &way.tags);
    }
    for relation in data.relations.values() {
        check(
            &mut errors,
            Primitive::Relation(relation.id),
            &relation.tags,
        );
    }
    errors
}

fn check(errors: &mut Vec<ValidationError>, primitive: Primitive, tags: &Tags) {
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

fn error(primitive: Primitive, message: String) -> ValidationError {
    ValidationError::new(TEST_NAME, message, None, Severity::Warning, vec![primitive])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_bad_keys_and_values() {
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="10" lon="20"><tag k="amenity:conditional" v="yes @ (wet)"/></node>
                 <node id="2" lat="10" lon="20"><tag k="access:conditional" v="maybe @ (wet)"/></node>
                 <node id="3" lat="10" lon="20"><tag k="access:conditional" v="no_west"/></node>
               </osm>"#,
        );
        let errors = run(&data);
        let messages: Vec<&str> = errors.iter().map(|error| error.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Wrong syntax in amenity:conditional key",
                "Error in access:conditional value: maybe is not a valid restriction value",
                "Error in access:conditional value: Does not match pattern 'restriction value @ condition'",
            ]
        );
    }

    #[test]
    fn accepts_valid_conditionals() {
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="10" lon="20"><tag k="access:conditional" v="no @ (wet)"/></node>
                 <node id="2" lat="10" lon="20"><tag k="maxspeed:conditional" v="30 @ (Mo-Fr 08:00-18:00)"/></node>
               </osm>"#,
        );
        assert!(run(&data).is_empty(), "{:?}", run(&data));
    }
}
