//! Port (first slice) of `org.openstreetmap.josm.data.validation.tests.MultipolygonTest`.
//!
//! This slice covers the checks that run before ring assembly: member roles and repeated way
//! members. When the original would proceed to geometry/style checks this port currently emits
//! nothing extra (that part is a later slice), so it is safe on the recorded fixtures.

use crate::osm::{DataSet, Relation};
use crate::validate::{java_string_hash, Prim, Severity, TestError};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.MultipolygonTest";
const TEST_NAME: &str = "Multipolygon";
const OUTER: &str = "outer";
const INNER: &str = "inner";

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for relation in &ds.relations {
        if !is_multipolygon(relation) || relation.members.is_empty() {
            continue;
        }
        let mut found = Vec::new();
        let unexpected_way_role = check_members_and_roles(ds, relation, &mut found);
        let repeated = check_repeated_way_members(ds, relation, &mut found);
        // Geometry/style checks are a later slice. Until then, only the pre-geometry errors are
        // emitted for relations that would stop here in the original.
        if unexpected_way_role || repeated || !found.is_empty() {
            errors.extend(found);
        }
    }
    errors
}

fn is_multipolygon(relation: &Relation) -> bool {
    matches!(relation.tags.get("type"), Some("multipolygon") | Some("boundary"))
}

fn check_members_and_roles(
    ds: &DataSet,
    relation: &Relation,
    errors: &mut Vec<TestError>,
) -> bool {
    let mut unexpected_way_role = false;
    for (kind, id, role) in &relation.members {
        if kind == "way" {
            let has_role = !role.is_empty();
            if has_role && role != INNER && role != OUTER {
                unexpected_way_role = true;
            }
            if (role != INNER && role != OUTER) || !has_role {
                let mut primitives = vec![Prim::Relation(relation.id)];
                if ds.way(*id).is_some() {
                    primitives.push(Prim::Way(*id));
                }
                errors.push(TestError {
                    message: "Role for multipolygon way member should be inner or outer".to_string(),
                    description: None,
                    code: java_string_hash(TEST_CLASS),
                    fixable: false,
                    severity: Severity::Error,
                    test: TEST_NAME,
                    primitives,
                    highlighted: Vec::new(),
                    highlighted_segments: Vec::new(),
                });
            }
        } else {
            let boundary = relation.tags.get("type") == Some("boundary");
            let allowed = ["admin_centre", "label", "subarea", "land_area"];
            if !boundary || !allowed.contains(&role.as_str()) {
                let member = match kind.as_str() {
                    "node" if ds.node(*id).is_some() => Some(Prim::Node(*id)),
                    "relation" if ds.relation(*id).is_some() => Some(Prim::Relation(*id)),
                    _ => None,
                };
                let mut primitives = vec![Prim::Relation(relation.id)];
                if let Some(member) = member {
                    primitives.push(member);
                }
                errors.push(TestError {
                    message: if boundary {
                        "Non-Way in boundary".to_string()
                    } else {
                        "Non-Way in multipolygon".to_string()
                    },
                    description: None,
                    code: java_string_hash(TEST_CLASS),
                    fixable: false,
                    severity: Severity::Warning,
                    test: TEST_NAME,
                    primitives,
                    highlighted: Vec::new(),
                    highlighted_segments: Vec::new(),
                });
            }
        }
    }
    unexpected_way_role
}

fn check_repeated_way_members(
    ds: &DataSet,
    relation: &Relation,
    errors: &mut Vec<TestError>,
) -> bool {
    let mut seen: Vec<(i64, Vec<String>)> = Vec::new();
    let mut has_duplicates = false;
    for (kind, id, role) in &relation.members {
        if kind != "way" {
            continue;
        }
        if let Some((_, roles)) = seen.iter_mut().find(|(way, _)| way == id) {
            roles.push(role.clone());
            has_duplicates = true;
        } else {
            seen.push((*id, vec![role.clone()]));
        }
    }
    if !has_duplicates {
        return false;
    }

    let mut repeated_same: Vec<i64> = Vec::new();
    let mut repeated_diff: Vec<i64> = Vec::new();
    // `seenMemberPrimitives` is a HashMap in the original; for one repeated way the order is
    // irrelevant.
    for (way, roles) in &seen {
        if roles.len() < 2 {
            continue;
        }
        let roles_differ = roles[1..].iter().any(|role| role != &roles[0]);
        let target = if roles_differ {
            &mut repeated_diff
        } else {
            &mut repeated_same
        };
        for _ in 1..roles.len() {
            target.push(*way);
        }
    }

    if !repeated_diff.is_empty() {
        errors.push(repeated_error(
            ds,
            relation,
            &repeated_diff,
            "Multipolygon member repeated with different role",
            false,
        ));
    }
    if !repeated_same.is_empty() {
        errors.push(repeated_error(
            ds,
            relation,
            &repeated_same,
            "Multipolygon member repeated with same role",
            true,
        ));
    }
    true
}

fn repeated_error(
    ds: &DataSet,
    relation: &Relation,
    repeated: &[i64],
    message: &str,
    fixable: bool,
) -> TestError {
    let mut primitives = vec![Prim::Relation(relation.id)];
    primitives.extend(
        repeated
            .iter()
            .filter(|id| ds.way(**id).is_some())
            .map(|id| Prim::Way(*id)),
    );
    let highlighted = repeated.iter().map(|id| Prim::Way(*id)).collect();
    TestError {
        message: message.to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable,
        severity: Severity::Error,
        test: TEST_NAME,
        primitives,
        highlighted,
        highlighted_segments: Vec::new(),
    }
}
