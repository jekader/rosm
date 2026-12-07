//! Port of `org.openstreetmap.josm.data.validation.tests.TurnrestrictionTest`.
//!
//! Checks `type=restriction` relations: supported restriction value, exactly one `from` and
//! `to` way, one `via` node or way (not mixed), connection of the ways through the via
//! element, and superfluous restrictions on oneway ways. The via element's direction is
//! respected for oneway ways, like `Way.firstNode(boolean)`.

use crate::osm::{DataSet, Relation, Way};
use crate::validate::conditional_keys::parse_conditional;
use crate::validate::{Prim, Severity, TestError, java_string_hash, osm_boolean};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.TurnrestrictionTest";
const TEST_NAME: &str = "Turn restrictions";

const SUPPORTED_RESTRICTIONS: &[&str] = &[
    "no_right_turn",
    "no_left_turn",
    "no_u_turn",
    "no_straight_on",
    "only_right_turn",
    "only_left_turn",
    "only_straight_on",
    "no_entry",
    "no_exit",
];

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for relation in &ds.relations {
        visit(ds, relation, &mut errors);
    }
    errors
}

fn error(
    message: impl Into<String>,
    severity: Severity,
    primitives: Vec<Prim>,
    highlighted: Vec<Prim>,
) -> TestError {
    TestError {
        message: message.into(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives,
        highlighted,
        highlighted_segments: Vec::new(),
    }
}

/// The builder's default: `highlight` is the primitive list when not set explicitly.
fn simple_error(message: impl Into<String>, severity: Severity, primitive: Prim) -> TestError {
    error(message, severity, vec![primitive], vec![primitive])
}

/// `r.hasTag("restriction", SUPPORTED_RESTRICTIONS)`, or a supported first value of
/// `restriction:conditional`.
fn has_supported_restriction_tag(relation: &Relation) -> bool {
    if relation
        .tags
        .get("restriction")
        .is_some_and(|value| SUPPORTED_RESTRICTIONS.contains(&value))
    {
        return true;
    }
    if let Some(conditional) = relation.tags.get("restriction:conditional")
        && let Ok(values) = parse_conditional(conditional)
    {
        return values
            .first()
            .is_some_and(|(value, _)| SUPPORTED_RESTRICTIONS.contains(&value.as_str()));
    }
    false
}

fn is_oneway(way: &Way) -> i32 {
    match way.tags.get("oneway") {
        Some("-1") => -1,
        Some(value) => match osm_boolean(value) {
            Some(true) => 1,
            _ => 0,
        },
        None => 0,
    }
}

fn first_node(way: &Way, respect_oneway: bool) -> Option<i64> {
    if respect_oneway && is_oneway(way) == -1 {
        way.nodes.last().copied()
    } else {
        way.nodes.first().copied()
    }
}

fn last_node(way: &Way, respect_oneway: bool) -> Option<i64> {
    if respect_oneway && is_oneway(way) == -1 {
        way.nodes.first().copied()
    } else {
        way.nodes.last().copied()
    }
}

fn is_first_last_node(way: &Way, node: i64) -> bool {
    way.nodes.first() == Some(&node) || way.nodes.last() == Some(&node)
}

fn is_full_oneway(way: &Way) -> bool {
    is_oneway(way) != 0 && way.tags.get("oneway:bicycle") != Some("no")
}

fn check_if_connected(
    relation: &Relation,
    previous: &Way,
    current: &Way,
    message: &str,
    errors: &mut Vec<TestError>,
) {
    let connected = if is_full_oneway(previous) && is_full_oneway(current) {
        // both oneways: end/start node must be equal
        last_node(previous, true) == first_node(current, true)
    } else if is_full_oneway(previous) {
        // previous way is oneway: end of previous must be start/end of current
        last_node(previous, true).is_some_and(|node| is_first_last_node(current, node))
    } else if is_full_oneway(current) {
        // current way is oneway: start of current must be start/end of previous
        first_node(current, true).is_some_and(|node| is_first_last_node(previous, node))
    } else {
        // otherwise: start/end of previous must be start/end of current
        first_node(previous, false).is_some_and(|node| is_first_last_node(current, node))
            || last_node(previous, false).is_some_and(|node| is_first_last_node(current, node))
    };
    if !connected {
        let primitives = vec![
            Prim::Relation(relation.id),
            Prim::Way(previous.id),
            Prim::Way(current.id),
        ];
        let highlighted = vec![Prim::Way(previous.id), Prim::Way(current.id)];
        errors.push(error(message, Severity::Error, primitives, highlighted));
    }
}

fn visit(ds: &DataSet, relation: &Relation, errors: &mut Vec<TestError>) {
    if relation.tags.get("type") != Some("restriction") {
        return;
    }
    let relation_prim = Prim::Relation(relation.id);
    if !has_supported_restriction_tag(relation) {
        errors.push(simple_error(
            "Unknown turn restriction",
            Severity::Error,
            relation_prim,
        ));
        return;
    }

    let mut from_way: Option<i64> = None;
    let mut to_way: Option<i64> = None;
    let mut via: Vec<Prim> = Vec::new();
    let mut more_from = false;
    let mut more_to = false;
    let mut more_via = false;
    let mut mix_via = false;

    for (kind, id, role) in &relation.members {
        // `m.getMember().isIncomplete()`: a member missing from the dataset.
        let member = match kind.as_str() {
            "node" => ds.node(*id).map(|_| Prim::Node(*id)),
            "way" => ds.way(*id).map(|_| Prim::Way(*id)),
            "relation" => ds.relation(*id).map(|_| Prim::Relation(*id)),
            _ => None,
        };
        let Some(member) = member else {
            return;
        };
        let primitives = vec![relation_prim, member];
        match member {
            Prim::Way(way_id) => {
                let way = ds.way(way_id).expect("member exists");
                if way.nodes.len() < 2 {
                    continue;
                }
                match role.as_str() {
                    "from" => {
                        if from_way.is_some() {
                            more_from = true;
                        } else {
                            from_way = Some(way_id);
                        }
                    }
                    "to" => {
                        if to_way.is_some() {
                            more_to = true;
                        } else {
                            to_way = Some(way_id);
                        }
                    }
                    "via" => {
                        if via
                            .first()
                            .is_some_and(|prim| matches!(prim, Prim::Node(_)))
                        {
                            mix_via = true;
                        } else {
                            via.push(member);
                        }
                    }
                    _ => errors.push(error(
                        format!("Unexpected role '{role}' in turn restriction"),
                        Severity::Warning,
                        primitives,
                        vec![member],
                    )),
                }
            }
            Prim::Node(node_id) => {
                if role == "via" {
                    if let Some(first) = via.first() {
                        if matches!(first, Prim::Node(_)) {
                            more_via = true;
                        } else {
                            mix_via = true;
                        }
                    } else {
                        via.push(Prim::Node(node_id));
                    }
                } else {
                    errors.push(error(
                        format!("Unexpected role '{role}' in turn restriction"),
                        Severity::Warning,
                        primitives,
                        vec![member],
                    ));
                }
            }
            Prim::Relation(_) => errors.push(error(
                "Unexpected member type in turn restriction",
                Severity::Warning,
                primitives,
                vec![member],
            )),
        }
    }

    if more_from {
        errors.push(simple_error(
            "More than one \"from\" way found",
            Severity::Error,
            relation_prim,
        ));
        return;
    }
    if more_to {
        errors.push(simple_error(
            "More than one \"to\" way found",
            Severity::Error,
            relation_prim,
        ));
        return;
    }
    if more_via {
        errors.push(simple_error(
            "More than one \"via\" node found",
            Severity::Error,
            relation_prim,
        ));
        return;
    }
    if mix_via {
        errors.push(simple_error(
            "Cannot mix node and way for role \"via\"",
            Severity::Error,
            relation_prim,
        ));
        return;
    }

    let Some(from_id) = from_way else {
        errors.push(simple_error(
            "No \"from\" way found",
            Severity::Error,
            relation_prim,
        ));
        return;
    };
    let from = ds.way(from_id).expect("member exists");
    if from.is_closed() {
        errors.push(error(
            "\"from\" way is a closed way",
            Severity::Error,
            vec![relation_prim, Prim::Way(from_id)],
            vec![Prim::Way(from_id)],
        ));
        return;
    }
    let Some(to_id) = to_way else {
        errors.push(simple_error(
            "No \"to\" way found",
            Severity::Error,
            relation_prim,
        ));
        return;
    };
    let to = ds.way(to_id).expect("member exists");
    if to.is_closed() {
        errors.push(error(
            "\"to\" way is a closed way",
            Severity::Error,
            vec![relation_prim, Prim::Way(to_id)],
            vec![Prim::Way(to_id)],
        ));
        return;
    }
    if from_id == to_id {
        let severity = if relation.tags.get("restriction") == Some("no_u_turn") {
            Severity::Other
        } else {
            Severity::Warning
        };
        errors.push(simple_error(
            "\"from\" way equals \"to\" way",
            severity,
            relation_prim,
        ));
    }
    let Some(first_via) = via.first().copied() else {
        errors.push(simple_error(
            "No \"via\" node or way found",
            Severity::Error,
            relation_prim,
        ));
        return;
    };

    if let Prim::Node(via_node) = first_via {
        if is_full_oneway(to) && last_node(to, true) == Some(via_node) {
            errors.push(error(
                "Superfluous turn restriction as \"to\" way is oneway",
                Severity::Warning,
                vec![relation_prim],
                vec![Prim::Way(to_id)],
            ));
            return;
        }
        if is_full_oneway(from) && first_node(from, true) == Some(via_node) {
            errors.push(error(
                "Superfluous turn restriction as \"from\" way is oneway",
                Severity::Warning,
                vec![relation_prim],
                vec![Prim::Way(from_id)],
            ));
            return;
        }
        if !is_first_last_node(from, via_node) {
            let primitives = vec![relation_prim, Prim::Way(from_id), Prim::Node(via_node)];
            let highlighted = vec![Prim::Way(from_id), Prim::Node(via_node)];
            errors.push(error(
                "The \"from\" way does not start or end at a \"via\" node.",
                Severity::Warning,
                primitives,
                highlighted,
            ));
        }
        if !is_first_last_node(to, via_node) {
            let primitives = vec![relation_prim, Prim::Way(to_id), Prim::Node(via_node)];
            let highlighted = vec![Prim::Way(to_id), Prim::Node(via_node)];
            errors.push(error(
                "The \"to\" way does not start or end at a \"via\" node.",
                Severity::Warning,
                primitives,
                highlighted,
            ));
        }
    } else {
        let via_ways: Vec<i64> = via
            .iter()
            .filter_map(|prim| match prim {
                Prim::Way(id) => Some(*id),
                _ => None,
            })
            .collect();
        let first_via_way = ds.way(via_ways[0]).expect("member exists");
        let last_via_way = ds
            .way(*via_ways.last().expect("non-empty"))
            .expect("member exists");
        if is_full_oneway(to)
            && last_node(to, true).is_some_and(|node| is_first_last_node(last_via_way, node))
        {
            errors.push(error(
                "Superfluous turn restriction as \"to\" way is oneway",
                Severity::Warning,
                vec![relation_prim],
                vec![Prim::Way(to_id)],
            ));
            return;
        }
        if is_full_oneway(from)
            && first_node(from, true).is_some_and(|node| is_first_last_node(first_via_way, node))
        {
            errors.push(error(
                "Superfluous turn restriction as \"from\" way is oneway",
                Severity::Warning,
                vec![relation_prim],
                vec![Prim::Way(from_id)],
            ));
            return;
        }
        // check if consecutive ways are connected: from/via[0], via[i-1]/via[i], via[last]/to
        check_if_connected(
            relation,
            from,
            first_via_way,
            "The \"from\" and the first \"via\" way are not connected.",
            errors,
        );
        for pair in via_ways.windows(2) {
            let previous = ds.way(pair[0]).expect("member exists");
            let current = ds.way(pair[1]).expect("member exists");
            check_if_connected(
                relation,
                previous,
                current,
                "The \"via\" ways are not connected.",
                errors,
            );
        }
        check_if_connected(
            relation,
            last_via_way,
            to,
            "The last \"via\" and the \"to\" way are not connected.",
            errors,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::Path;

    // The Java test's error codes. `TestError` stores the tester's unique code, not the
    // per-rule code, so the sample-file test maps the stable messages back to these.
    const NO_VIA: i32 = 1801;
    const NO_FROM: i32 = 1802;
    const NO_TO: i32 = 1803;
    const MORE_VIA: i32 = 1804;
    const MORE_FROM: i32 = 1805;
    const MORE_TO: i32 = 1806;
    const UNEXPECTED_ROLE: i32 = 1807;
    const UNEXPECTED_TYPE: i32 = 1808;
    const FROM_VIA_NODE: i32 = 1809;
    const TO_VIA_NODE: i32 = 1810;
    const FROM_VIA_WAY: i32 = 1811;
    const TO_VIA_WAY: i32 = 1812;
    const MIX_VIA: i32 = 1813;
    const UNCONNECTED_VIA: i32 = 1814;
    const SUPERFLUOUS: i32 = 1815;
    const FROM_EQUALS_TO: i32 = 1816;
    const UNKNOWN_RESTRICTION: i32 = 1817;
    const TO_CLOSED_WAY: i32 = 1818;
    const FROM_CLOSED_WAY: i32 = 1819;

    /// Maps the stable messages back to the Java error codes.
    fn code_of(message: &str) -> i32 {
        match message {
            "No \"via\" node or way found" => NO_VIA,
            "No \"from\" way found" => NO_FROM,
            "No \"to\" way found" => NO_TO,
            "More than one \"via\" node found" => MORE_VIA,
            "More than one \"from\" way found" => MORE_FROM,
            "More than one \"to\" way found" => MORE_TO,
            "Unexpected member type in turn restriction" => UNEXPECTED_TYPE,
            "The \"from\" way does not start or end at a \"via\" node." => FROM_VIA_NODE,
            "The \"to\" way does not start or end at a \"via\" node." => TO_VIA_NODE,
            "The \"from\" and the first \"via\" way are not connected." => FROM_VIA_WAY,
            "The last \"via\" and the \"to\" way are not connected." => TO_VIA_WAY,
            "Cannot mix node and way for role \"via\"" => MIX_VIA,
            "The \"via\" ways are not connected." => UNCONNECTED_VIA,
            "\"from\" way equals \"to\" way" => FROM_EQUALS_TO,
            "Unknown turn restriction" => UNKNOWN_RESTRICTION,
            "\"to\" way is a closed way" => TO_CLOSED_WAY,
            "\"from\" way is a closed way" => FROM_CLOSED_WAY,
            message if message.starts_with("Unexpected role") => UNEXPECTED_ROLE,
            message if message.starts_with("Superfluous turn restriction") => SUPERFLUOUS,
            other => panic!("unmapped turn restriction message: {other}"),
        }
    }

    #[test]
    fn matches_the_recorded_restriction_sample() {
        let path = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/fixtures/restriction.osm"
        ));
        let ds = crate::osm::open_file(path).expect("restriction.osm");
        let errors = run(&ds);
        let mut actual: BTreeMap<i64, Vec<i32>> = BTreeMap::new();
        for error in &errors {
            let Prim::Relation(id) = error.primitives[0] else {
                panic!("relation expected first: {error:?}");
            };
            actual.entry(id).or_default().push(code_of(&error.message));
        }
        for relation in &ds.relations {
            let name = relation.tags.get("name").unwrap_or("");
            let Some(codes) = relation.tags.get("josm_error_codes") else {
                if name.starts_with("OK") {
                    assert!(
                        !actual.contains_key(&relation.id),
                        "{name} has unexpected errors: {:?}",
                        actual.get(&relation.id)
                    );
                }
                continue;
            };
            let mut expected: Vec<i32> = if codes == "none" {
                Vec::new()
            } else {
                codes.split(',').map(|code| code.parse().unwrap()).collect()
            };
            expected.sort_unstable();
            let mut got = actual.remove(&relation.id).unwrap_or_default();
            got.sort_unstable();
            assert_eq!(got, expected, "relation {} ({name})", relation.id);
        }
        assert!(
            actual.is_empty(),
            "errors on unexpected relations: {actual:?}"
        );
    }
}
