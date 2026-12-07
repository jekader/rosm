//! Port of `org.openstreetmap.josm.data.validation.tests.ConnectivityRelations`.
//!
//! Validates `type=connectivity` relations: the `connectivity` tag syntax, the member roles
//! (`from`/`via`/`to`, one via node or via ways, not mixed), the lane counts implied by the
//! tag against the members' `lanes`/`*:lanes` tags, and whether the connectivity is already
//! implied by the members' tags and the road topology at the via element.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::osm::{DataSet, Relation, Way};
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.ConnectivityRelations";
const TEST_NAME: &str = "Connectivity Relations";

const CONNECTIVITY_TAG: &str = "connectivity";
const VIA: &str = "via";
const TO: &str = "to";
const FROM: &str = "from";

/// Lane number for the "both ways" pseudo lane (`bw` in the tag is `-1000`).
const BW: i32 = -1000;

/// `Map<Lane From, Map<Lane To, Optional>>`: a null lane marks a malformed pair, a null
/// optional value marks a pair that is neither optional nor a known number.
type ConnLanes = BTreeMap<i32, BTreeMap<Option<i32>, Option<bool>>>;

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for relation in &ds.relations {
        visit(ds, relation, &mut errors);
    }
    errors
}

fn error(message: impl Into<String>, severity: Severity, relation: i64) -> TestError {
    let primitive = Prim::Relation(relation);
    TestError {
        message: message.into(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives: vec![primitive],
        highlighted: vec![primitive],
        highlighted_segments: Vec::new(),
    }
}

fn visit(ds: &DataSet, relation: &Relation, errors: &mut Vec<TestError>) {
    if relation.tags.get("type") != Some(CONNECTIVITY_TAG) {
        return;
    }
    if !relation.tags.contains_key(CONNECTIVITY_TAG) {
        errors.push(error(
            "Connectivity relation without connectivity tag",
            Severity::Warning,
            relation.id,
        ));
    } else if !has_incomplete_members(ds, relation) {
        let conn_tag_lanes = parse_connectivity_tag(relation);
        if conn_tag_lanes.is_empty() {
            errors.push(error(
                "Connectivity tag contains unusual data",
                Severity::Error,
                relation.id,
            ));
        } else {
            let bad_role = check_for_bad_role(ds, relation, errors);
            let missing_role = check_for_missing_role(relation);
            if !bad_role && !missing_role {
                let role_lanes =
                    check_for_inconsistent_lanes(ds, relation, &conn_tag_lanes, errors);
                check_for_implied_connectivity(ds, relation, &role_lanes, &conn_tag_lanes, errors);
            }
        }
    }
}

fn has_incomplete_members(ds: &DataSet, relation: &Relation) -> bool {
    relation
        .members
        .iter()
        .any(|(kind, id, _)| match kind.as_str() {
            "node" => ds.node(*id).is_none(),
            "way" => ds.way(*id).is_none(),
            "relation" => ds.relation(*id).is_none(),
            _ => true,
        })
}

fn member_prim(ds: &DataSet, kind: &str, id: i64) -> Option<Prim> {
    match kind {
        "node" => ds.node(id).map(|_| Prim::Node(id)),
        "way" => ds.way(id).map(|_| Prim::Way(id)),
        "relation" => ds.relation(id).map(|_| Prim::Relation(id)),
        _ => None,
    }
}

/// `ConnectivityRelations.parseConnectivityTag`: `fromLane:toLane[,toLane]|...`, with
/// `(n)` marking an optional connection and `bw` the both-ways lane.
fn parse_connectivity_tag(relation: &Relation) -> ConnLanes {
    let Some(tag) = relation.tags.get(CONNECTIVITY_TAG) else {
        return ConnLanes::new();
    };
    if tag.is_empty() {
        return ConnLanes::new();
    }
    let joined = tag.replace("bw", &BW.to_string());
    let mut result = ConnLanes::new();
    for lane_pair in joined.split('|') {
        let lane: Vec<&str> = lane_pair.split(':').collect();
        if lane.len() < 2 {
            return ConnLanes::new();
        }
        let Ok(lane_number) = lane[0].trim().parse::<i32>() else {
            return ConnLanes::new();
        };
        let mut connections: BTreeMap<Option<i32>, Option<bool>> = BTreeMap::new();
        for mut to_lane in split_to_lanes(lane[1]) {
            if is_optional_lane(&to_lane) {
                to_lane = to_lane.replace(['(', ')'], "").trim().to_string();
                match to_lane.parse::<i32>() {
                    Ok(number) => {
                        connections.insert(Some(number), Some(true));
                    }
                    Err(_) => {
                        connections.insert(None, Some(true));
                    }
                }
            } else {
                match to_lane.parse::<i32>() {
                    Ok(number) => {
                        connections.insert(Some(number), Some(false));
                    }
                    Err(_) => {
                        if is_missing_comma(&to_lane) {
                            connections.insert(None, Some(true));
                        } else {
                            connections.insert(None, None);
                        }
                    }
                }
            }
        }
        result.insert(lane_number, connections);
    }
    result
}

/// `TO_LANE_PATTERN.split(value, -1)`: `\p{Zs}*[,:;]\p{Zs}*`.
fn split_to_lanes(value: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    for c in value.chars() {
        if matches!(c, ',' | ':' | ';') {
            parts.push(current.trim().to_string());
            current = String::new();
        } else {
            current.push(c);
        }
    }
    parts.push(current.trim().to_string());
    parts
}

/// `OPTIONAL_LANE_PATTERN = \([0-9-]+\)`.
fn is_optional_lane(value: &str) -> bool {
    value
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
        .is_some_and(|inner| {
            !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit() || c == '-')
        })
}

/// `MISSING_COMMA_PATTERN = [0-9]+\([0-9]+\)|\([0-9]+\)[0-9]+`.
fn is_missing_comma(value: &str) -> bool {
    let chars: Vec<char> = value.chars().collect();
    let digits_then_paren = chars.iter().position(|c| *c == '(').is_some_and(|open| {
        open > 0
            && chars[..open].iter().all(char::is_ascii_digit)
            && chars.last() == Some(&')')
            && chars[open + 1..chars.len() - 1]
                .iter()
                .all(char::is_ascii_digit)
    });
    let paren_then_digits = chars.first() == Some(&'(')
        && chars.iter().position(|c| *c == ')').is_some_and(|close| {
            close > 1
                && chars[1..close].iter().all(char::is_ascii_digit)
                && close + 1 < chars.len()
                && chars[close + 1..].iter().all(char::is_ascii_digit)
        });
    digits_then_paren || paren_then_digits
}

fn check_for_bad_role(ds: &DataSet, relation: &Relation, errors: &mut Vec<TestError>) -> bool {
    let mut via_ways = 0;
    let mut via_nodes = 0;
    for (kind, id, role) in &relation.members {
        match member_prim(ds, kind, *id) {
            Some(Prim::Way(_)) => {
                if role == VIA {
                    via_ways += 1;
                } else if role != FROM && role != TO {
                    return true;
                }
            }
            Some(Prim::Node(_)) => {
                if role != VIA {
                    return true;
                }
                via_nodes += 1;
            }
            _ => {}
        }
    }
    mixed_via_node_and_way(relation, via_ways, via_nodes, errors)
}

fn mixed_via_node_and_way(
    relation: &Relation,
    via_ways: i32,
    via_nodes: i32,
    errors: &mut Vec<TestError>,
) -> bool {
    let message = if via_nodes > 1 {
        if via_ways > 0 {
            "Relation should not contain mixed 'via' ways and nodes"
        } else {
            "Multiple 'via' roles only allowed with ways"
        }
    } else {
        return false;
    };
    errors.push(error(message, Severity::Warning, relation.id));
    true
}

fn check_for_missing_role(relation: &Relation) -> bool {
    let roles: HashSet<&str> = relation
        .members
        .iter()
        .map(|(_, _, role)| role.as_str())
        .collect();
    ![FROM, VIA, TO].iter().all(|role| roles.contains(role))
}

fn check_for_inconsistent_lanes(
    ds: &DataSet,
    relation: &Relation,
    conn_tag_lanes: &ConnLanes,
    errors: &mut Vec<TestError>,
) -> HashMap<String, i32> {
    let mut laneless_roles = String::new();
    let mut laneless_roles_count = 0;
    let mut role_lanes: HashMap<String, i32> = HashMap::new();
    if conn_tag_lanes.is_empty() {
        return role_lanes;
    }

    // If the ways involved in the connectivity tag assume a standard 2-way road.
    let mut default_lanes = true;
    for connections in conn_tag_lanes.values() {
        for lane in connections.keys().flatten() {
            if *lane > 1 {
                default_lanes = false;
                break;
            }
        }
        if !default_lanes {
            break;
        }
    }

    // Lane count from member tags.
    for (kind, id, role) in &relation.members {
        let Some(Prim::Way(way_id)) = member_prim(ds, kind, *id) else {
            continue;
        };
        if role == VIA {
            continue;
        }
        let way = ds.way(way_id).expect("member exists");
        let mut lane_counts: Vec<i64> = Vec::new();
        if let Some(lanes) = way.tags.get("lanes") {
            let Ok(lanes) = lanes.parse::<i64>() else {
                return HashMap::new();
            };
            lane_counts.push(lanes);
        }
        for (key, value) in way.tags.iter() {
            if key.ends_with(":lanes") {
                lane_counts.push(value.chars().filter(|c| *c == '|').count() as i64 + 1);
            }
        }
        if let Some(max) = lane_counts.iter().max() {
            role_lanes.insert(role.clone(), *max as i32);
        } else {
            if !laneless_roles.is_empty() {
                laneless_roles.push_str(" and ");
            }
            laneless_roles.push('\'');
            laneless_roles.push_str(role);
            laneless_roles.push('\'');
            laneless_roles_count += 1;
        }
    }

    if laneless_roles.is_empty() {
        let from_check = role_lanes.get(FROM).copied().unwrap_or(0)
            < conn_tag_lanes.keys().next_back().copied().unwrap_or(0);
        let mut to_check = false;
        for connections in conn_tag_lanes.values() {
            if !connections.contains_key(&None) {
                to_check = role_lanes.get(TO).copied().unwrap_or(0)
                    < connections
                        .keys()
                        .flatten()
                        .next_back()
                        .copied()
                        .unwrap_or(0);
            } else if connections.values().any(|optional| *optional == Some(true)) {
                errors.push(error(
                    "Connectivity tag missing comma between optional and non-optional values",
                    Severity::Error,
                    relation.id,
                ));
            } else {
                errors.push(error(
                    "Connectivity tag contains unusual data",
                    Severity::Error,
                    relation.id,
                ));
            }
        }
        if from_check || to_check {
            errors.push(error(
                "Inconsistent lane numbering between relation and member tags",
                Severity::Warning,
                relation.id,
            ));
        }
    } else if !default_lanes {
        let message = if laneless_roles_count == 1 {
            format!("Relation {laneless_roles} member is missing a lanes or *:lanes tag")
        } else {
            format!("Relation {laneless_roles} members are missing a lanes or *:lanes tag")
        };
        errors.push(error(message, Severity::Warning, relation.id));
    }
    role_lanes
}

fn check_for_implied_connectivity(
    ds: &DataSet,
    relation: &Relation,
    role_lanes: &HashMap<String, i32>,
    conn_tag_lanes: &ConnLanes,
    errors: &mut Vec<TestError>,
) {
    let implied = check_member_tags_for_implied_connectivity(ds, relation, role_lanes)
        && !check_for_intersection_at_members(ds, relation)
        && !conn_tag_lanes.iter().any(|(from_lane, connections)| {
            connections
                .keys()
                .flatten()
                .any(|to_lane| from_lane != to_lane)
        });
    if implied {
        errors.push(error(
            "This connectivity may already be implied",
            Severity::Warning,
            relation.id,
        ));
    }
}

fn check_for_intersection_at_members(ds: &DataSet, relation: &Relation) -> bool {
    let Some((kind, id, _)) = relation.members.iter().find(|(_, _, role)| role == VIA) else {
        return false;
    };
    let members: Vec<Prim> = relation
        .members
        .iter()
        .filter_map(|(kind, id, _)| member_prim(ds, kind, *id))
        .collect();
    match kind.as_str() {
        "node" => {
            let parents: Vec<&Way> = ds
                .ways
                .iter()
                .filter(|way| way.nodes.contains(id))
                .collect();
            parents.len() > 2
                && parents.iter().any(|way| {
                    !members.contains(&Prim::Way(way.id)) && way.tags.contains_key("highway")
                })
        }
        "way" => {
            let Some(via_way) = ds.way(*id) else {
                return false;
            };
            via_way.nodes.iter().any(|node| {
                let parents: Vec<&Way> = ds
                    .ways
                    .iter()
                    .filter(|way| way.nodes.contains(node))
                    .collect();
                parents.len() > 2
                    && parents.iter().any(|way| {
                        !members.contains(&Prim::Way(way.id)) && way.tags.contains_key("highway")
                    })
            })
        }
        _ => false,
    }
}

fn check_member_tags_for_implied_connectivity(
    ds: &DataSet,
    relation: &Relation,
    role_lanes: &HashMap<String, i32>,
) -> bool {
    if let (Some(to), Some(from)) = (role_lanes.get(TO), role_lanes.get(FROM))
        && to != from
    {
        return false;
    }
    let mut to_from_members: HashMap<&str, Prim> = HashMap::new();
    for (kind, id, role) in &relation.members {
        if (role == FROM || role == TO)
            && let Some(prim) = member_prim(ds, kind, *id)
        {
            to_from_members.insert(role, prim);
        }
    }
    let has_placement = |role: &str| -> bool {
        match to_from_members.get(role) {
            Some(Prim::Way(id)) => ds
                .way(*id)
                .is_some_and(|prim| prim.tags.contains_key("placement")),
            Some(Prim::Node(id)) => ds
                .node(*id)
                .is_some_and(|prim| prim.tags.contains_key("placement")),
            _ => false,
        }
    };
    has_placement(TO) || has_placement(FROM)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::{Node, Tags};

    fn add_node(ds: &mut DataSet, id: i64, lon: f64, lat: f64) {
        ds.nodes.push(Node {
            id,
            lon,
            lat,
            tags: Tags::new(),
        });
    }

    fn add_way(ds: &mut DataSet, id: i64, nodes: &[i64], tags: &[(&str, &str)]) {
        let mut way_tags = Tags::new();
        for (key, value) in tags {
            way_tags.put(*key, *value);
        }
        ds.ways.push(Way {
            id,
            nodes: nodes.to_vec(),
            tags: way_tags,
        });
    }

    fn default_relation(ds: &mut DataSet) -> usize {
        add_node(ds, 1, 0.0, 0.0);
        add_node(ds, 2, -0.1, -0.1);
        add_node(ds, 3, 0.1, 0.1);
        add_way(ds, 10, &[2, 1], &[("lanes", "4")]);
        add_way(ds, 11, &[1, 3], &[("lanes", "4")]);
        let mut tags = Tags::new();
        tags.put("type", "connectivity");
        tags.put("connectivity", "1:1");
        ds.relations.push(Relation {
            id: 100,
            members: vec![
                ("way".to_string(), 10, "from".to_string()),
                ("node".to_string(), 1, "via".to_string()),
                ("way".to_string(), 11, "to".to_string()),
            ],
            tags,
        });
        ds.relations.len() - 1
    }

    fn set_connectivity(ds: &mut DataSet, index: usize, value: Option<&str>) {
        if let Some(value) = value {
            ds.relations[index].tags.put("connectivity", value);
        } else {
            let tags = &mut ds.relations[index].tags;
            let kept: Vec<(String, String)> = tags
                .iter()
                .filter(|(key, _)| *key != "connectivity")
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect();
            *tags = Tags::new();
            for (key, value) in kept {
                tags.put(key, value);
            }
        }
    }

    #[test]
    fn no_connectivity_tag() {
        let mut ds = DataSet::default();
        let index = default_relation(&mut ds);
        assert!(run(&ds).is_empty());
        set_connectivity(&mut ds, index, None);
        let errors = run(&ds);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].message,
            "Connectivity relation without connectivity tag"
        );
    }

    #[test]
    fn mismatched_lanes() {
        let mut ds = DataSet::default();
        let index = default_relation(&mut ds);
        assert!(run(&ds).is_empty());
        // The Java test accumulates errors on one test instance; each Rust run is fresh, so
        // assert the errors of each connectivity value on its own.
        for (value, expected) in [
            ("45000:1", 1),
            ("1:45000", 1),
            ("1:1,2", 0),
            ("1:1,(2)", 0),
            ("1:1,(20000)", 1),
        ] {
            set_connectivity(&mut ds, index, Some(value));
            assert_eq!(run(&ds).len(), expected, "connectivity={value}");
        }
    }

    #[test]
    fn malformed_connectivity_tag() {
        let mut ds = DataSet::default();
        let index = default_relation(&mut ds);
        assert!(run(&ds).is_empty());
        for value in ["left_turn", "1"] {
            set_connectivity(&mut ds, index, Some(value));
            let errors = run(&ds);
            assert_eq!(errors.len(), 1, "connectivity={value}");
            assert_eq!(errors[0].message, "Connectivity tag contains unusual data");
        }
    }

    #[test]
    fn invalid_lane_value_is_ignored() {
        let mut ds = DataSet::default();
        default_relation(&mut ds);
        assert!(run(&ds).is_empty());
        ds.ways[0].tags.put("lanes", "25 mph");
        assert!(run(&ds).is_empty());
    }
}
