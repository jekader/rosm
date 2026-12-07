//! Port of `org.openstreetmap.josm.data.validation.tests.ConnectivityRelations`.
//!
//! Validates `type=connectivity` relations: the `connectivity` tag syntax, the
//! `from`/`via`/`to` roles, lane counts of the members against the tag and
//! connectivity that is already implied by the member tags.

use std::collections::BTreeMap;

use crate::model::{DataSet, Relation};

use super::{Primitive, Severity, ValidationError};

const TEST_NAME: &str = "Connectivity Relations";

const CONNECTIVITY: &str = "connectivity";
const VIA: &str = "via";
const TO: &str = "to";
const FROM: &str = "from";

/// `bw` ("both ways") stands for this lane number, as in JOSM.
const BOTH_WAYS: i64 = -1000;

/// One lane pair: the destination lane (`None` for a malformed value) and
/// whether the connection is optional (`None` for malformed).
type Connections = BTreeMap<Option<i64>, Option<bool>>;
type Connectivity = BTreeMap<i64, Connections>;

pub(super) fn run(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    for relation in data.relations.values() {
        if relation.deleted || relation.tags.get("type") != Some(CONNECTIVITY) {
            continue;
        }
        let Some(value) = relation.tags.get(CONNECTIVITY) else {
            errors.push(error(
                "Connectivity relation without connectivity tag",
                Severity::Warning,
                relation.id,
            ));
            continue;
        };
        let connectivity = parse_connectivity(value);
        if connectivity.is_empty() {
            errors.push(error(
                "Connectivity tag contains unusual data",
                Severity::Error,
                relation.id,
            ));
            continue;
        }
        let bad_role = check_bad_role(relation, &mut errors);
        let missing_role = !has_roles(relation, &[FROM, VIA, TO]);
        if bad_role || missing_role {
            continue;
        }
        let role_lanes = check_inconsistent_lanes(data, relation, &connectivity, &mut errors);
        check_implied_connectivity(data, relation, &role_lanes, &connectivity, &mut errors);
    }
    errors
}

fn error(message: &str, severity: Severity, relation: i64) -> ValidationError {
    ValidationError::new(
        TEST_NAME,
        message,
        None,
        severity,
        vec![Primitive::Relation(relation)],
    )
}

/// JOSM's `parseConnectivityTag`: `from:to[,to]|from:to` with optional
/// `(to)` lanes.
fn parse_connectivity(value: &str) -> Connectivity {
    let joined = value.replace("bw", &BOTH_WAYS.to_string());
    let mut result = Connectivity::new();
    for lane_pair in joined.split('|') {
        let mut lane = lane_pair.split(':');
        let (Some(from), Some(to)) = (lane.next(), lane.next()) else {
            return Connectivity::new();
        };
        let Ok(from) = from.trim().parse::<i64>() else {
            return Connectivity::new();
        };
        let mut connections = Connections::new();
        for to_lane in to.split([',', ';', ':']) {
            let to_lane = to_lane.trim();
            if let Some(inner) = to_lane
                .strip_prefix('(')
                .and_then(|rest| rest.strip_suffix(')'))
                && let Ok(lane) = inner.trim().parse::<i64>()
            {
                connections.insert(Some(lane), Some(true));
                continue;
            }
            if let Ok(lane) = to_lane.parse::<i64>() {
                connections.insert(Some(lane), Some(false));
            } else if is_missing_comma(to_lane) {
                connections.insert(None, Some(true));
            } else {
                connections.insert(None, None);
            }
        }
        result.insert(from, connections);
    }
    result
}

/// `[0-9]+\([0-9]+\)|\([0-9]+\)[0-9]+`.
fn is_missing_comma(value: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    match value.split_once('(') {
        Some((before, rest)) => match rest.strip_suffix(')') {
            Some(after) => digits(before) && digits(after),
            None => false,
        },
        None => false,
    }
}

fn has_roles(relation: &Relation, roles: &[&str]) -> bool {
    let present: Vec<&str> = relation
        .members
        .iter()
        .map(|member| member.role.as_str())
        .collect();
    roles.iter().all(|role| present.contains(role))
}

/// JOSM's `checkForBadRole`: roles must fit the member type, and `via` nodes
/// and ways cannot mix.
fn check_bad_role(relation: &Relation, errors: &mut Vec<ValidationError>) -> bool {
    let mut via_ways = 0;
    let mut via_nodes = 0;
    for member in &relation.members {
        if member.kind == "way" {
            if member.role == VIA {
                via_ways += 1;
            } else if member.role != FROM && member.role != TO {
                return true;
            }
        } else if member.kind == "node" {
            if member.role != VIA {
                return true;
            }
            via_nodes += 1;
        }
    }
    if via_nodes > 1 {
        let message = if via_ways > 0 {
            "Relation should not contain mixed ''via'' ways and nodes"
        } else {
            "Multiple ''via'' roles only allowed with ways"
        };
        errors.push(error(message, Severity::Warning, relation.id));
        return true;
    }
    false
}

/// JOSM's `checkForInconsistentLanes`: the member lane tags must cover the
/// highest lane number of the connectivity tag.
fn check_inconsistent_lanes(
    data: &DataSet,
    relation: &Relation,
    connectivity: &Connectivity,
    errors: &mut Vec<ValidationError>,
) -> BTreeMap<String, i64> {
    let mut laneless_roles: Vec<String> = Vec::new();
    let mut role_lanes: BTreeMap<String, i64> = BTreeMap::new();
    let default_lanes = connectivity
        .values()
        .flat_map(|connections| connections.keys())
        .all(|lane| lane.is_none_or(|lane| lane <= 1));

    for member in &relation.members {
        if member.kind != "way" || member.role == VIA {
            continue;
        }
        let Some(way) = data.way(member.id) else {
            continue;
        };
        let mut lane_counts: Vec<i64> = Vec::new();
        if let Some(lanes) = way.tags.get("lanes") {
            match lanes.parse::<i64>() {
                Ok(count) => lane_counts.push(count),
                Err(_) => return BTreeMap::new(),
            }
        }
        for (key, value) in way.tags.iter() {
            if key.ends_with(":lanes") {
                lane_counts.push(value.chars().filter(|c| *c == '|').count() as i64 + 1);
            }
        }
        if let Some(max) = lane_counts.iter().max() {
            role_lanes.insert(member.role.clone(), *max);
        } else {
            laneless_roles.push(member.role.clone());
        }
    }

    if laneless_roles.is_empty() {
        let from_lane = connectivity.keys().next_back().copied().unwrap_or(0);
        let from_check = role_lanes.get(FROM).copied().unwrap_or(0) < from_lane;
        let mut to_check = false;
        for connections in connectivity.values() {
            if !connections.keys().any(Option::is_none) {
                let to_lane = connections
                    .keys()
                    .filter_map(|lane| *lane)
                    .max()
                    .unwrap_or(0);
                to_check |= role_lanes.get(TO).copied().unwrap_or(0) < to_lane;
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
        errors.push(error(
            &format!(
                "Relation member(s) {} missing a lanes or *:lanes tag",
                laneless_roles
                    .iter()
                    .map(|role| format!("''{role}''"))
                    .collect::<Vec<_>>()
                    .join(" and ")
            ),
            Severity::Warning,
            relation.id,
        ));
    }
    role_lanes
}

/// JOSM's `checkForImpliedConnectivity`.
fn check_implied_connectivity(
    data: &DataSet,
    relation: &Relation,
    role_lanes: &BTreeMap<String, i64>,
    connectivity: &Connectivity,
    errors: &mut Vec<ValidationError>,
) {
    let implied = member_tags_imply(data, relation, role_lanes)
        && !intersection_at_members(data, relation)
        && !connectivity.iter().any(|(from, connections)| {
            connections
                .keys()
                .any(|to| to.is_some_and(|to| *from != to))
        });
    if implied {
        errors.push(error(
            "This connectivity may already be implied",
            Severity::Warning,
            relation.id,
        ));
    }
}

fn member_tags_imply(
    data: &DataSet,
    relation: &Relation,
    role_lanes: &BTreeMap<String, i64>,
) -> bool {
    if let (Some(to), Some(from)) = (role_lanes.get(TO), role_lanes.get(FROM))
        && to != from
    {
        return false;
    }
    let has_placement = |role: &str| {
        relation
            .members
            .iter()
            .find(|member| member.role == role)
            .is_some_and(|member| {
                let tags = match member.kind.as_str() {
                    "way" => data.way(member.id).map(|primitive| &primitive.tags),
                    "node" => data.node(member.id).map(|primitive| &primitive.tags),
                    _ => data.relation(member.id).map(|primitive| &primitive.tags),
                };
                tags.is_some_and(|tags| tags.get("placement").is_some())
            })
    };
    has_placement(TO) || has_placement(FROM)
}

/// JOSM's `checkForIntersectionAtMembers`.
fn intersection_at_members(data: &DataSet, relation: &Relation) -> bool {
    let Some(via) = relation.members.iter().find(|member| member.role == VIA) else {
        return false;
    };
    let members: Vec<Primitive> = relation
        .members
        .iter()
        .map(|member| match member.kind.as_str() {
            "way" => Primitive::Way(member.id),
            "relation" => Primitive::Relation(member.id),
            _ => Primitive::Node(member.id),
        })
        .collect();
    let parent_ways = |node: i64| -> Vec<i64> {
        data.ways
            .values()
            .filter(|way| way.nodes.contains(&node))
            .map(|way| way.id)
            .collect()
    };
    let has_extra_highway = |ways: Vec<i64>| -> bool {
        ways.into_iter().any(|id| {
            !members.contains(&Primitive::Way(id))
                && data
                    .way(id)
                    .is_some_and(|way| way.tags.get("highway").is_some())
        })
    };
    if via.kind == "node" {
        let ways = parent_ways(via.id);
        ways.len() > 2 && has_extra_highway(ways)
    } else if via.kind == "way" {
        let nodes = data
            .way(via.id)
            .map(|way| way.nodes.clone())
            .unwrap_or_default();
        let mut collected = Vec::new();
        for node in nodes {
            let ways = parent_ways(node);
            if ways.len() > 2 {
                collected.extend(ways);
            }
        }
        has_extra_highway(collected)
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_connectivity_tag() {
        let connectivity = parse_connectivity("1:2,3|2:1|3:(2)");
        assert_eq!(connectivity.len(), 3);
        assert_eq!(connectivity[&1].get(&Some(2)), Some(&Some(false)));
        assert_eq!(connectivity[&1].get(&Some(3)), Some(&Some(false)));
        assert_eq!(connectivity[&3].get(&Some(2)), Some(&Some(true)));
        assert!(parse_connectivity("1").is_empty());
        assert!(parse_connectivity("x:2").is_empty());
        assert_eq!(
            parse_connectivity("1:2(3)")[&1].get(&None),
            Some(&Some(true))
        );
        assert_eq!(parse_connectivity("1:2x")[&1].get(&None), Some(&None));
    }

    #[test]
    fn a_relation_without_the_tag_is_a_warning() {
        let data = crate::xml::parse_str(
            "<osm version='0.6'><relation id='1'><tag k='type' v='connectivity'/></relation></osm>",
        );
        let errors = run(&data);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].message,
            "Connectivity relation without connectivity tag"
        );
    }

    #[test]
    fn mixed_or_multiple_via_roles_are_reported() {
        let data = crate::xml::parse_str(
            "<osm version='0.6'>
               <way id='1'><nd ref='1'/><nd ref='2'/><tag k='highway' v='residential'/></way>
               <way id='2'><nd ref='2'/><nd ref='3'/><tag k='highway' v='residential'/></way>
               <node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='1'/><node id='3' lat='1' lon='1'/>
               <node id='4' lat='1' lon='2'/>
               <relation id='10'>
                 <tag k='type' v='connectivity'/><tag k='connectivity' v='1:1'/>
                 <member type='way' ref='1' role='from'/>
                 <member type='node' ref='2' role='via'/><member type='node' ref='4' role='via'/>
                 <member type='way' ref='2' role='to'/>
               </relation>
               <relation id='11'>
                 <tag k='type' v='connectivity'/><tag k='connectivity' v='1:1'/>
                 <member type='way' ref='1' role='from'/>
                 <member type='way' ref='2' role='via'/>
                 <member type='node' ref='2' role='via'/><member type='node' ref='4' role='via'/>
                 <member type='way' ref='2' role='to'/>
               </relation>
             </osm>",
        );
        let errors = run(&data);
        let messages: Vec<&str> = errors.iter().map(|error| error.message.as_str()).collect();
        assert_eq!(
            messages,
            [
                "Multiple ''via'' roles only allowed with ways",
                "Relation should not contain mixed ''via'' ways and nodes",
            ]
        );
    }

    #[test]
    fn inconsistent_lane_counts_are_reported() {
        let data = crate::xml::parse_str(
            "<osm version='0.6'>
               <way id='1'><nd ref='1'/><nd ref='2'/><tag k='highway' v='residential'/>
                 <tag k='lanes' v='2'/></way>
               <way id='2'><nd ref='2'/><nd ref='3'/><tag k='highway' v='residential'/>
                 <tag k='lanes' v='2'/></way>
               <node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='1'/><node id='3' lat='1' lon='1'/>
               <relation id='10'>
                 <tag k='type' v='connectivity'/><tag k='connectivity' v='3:3'/>
                 <member type='way' ref='1' role='from'/><member type='node' ref='2' role='via'/>
                 <member type='way' ref='2' role='to'/>
               </relation>
             </osm>",
        );
        let errors = run(&data);
        assert!(
            errors.iter().any(|error| error.message
                == "Inconsistent lane numbering between relation and member tags"),
            "{errors:?}"
        );
    }
}
