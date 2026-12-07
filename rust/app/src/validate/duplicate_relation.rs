//! Port (subset) of `org.openstreetmap.josm.data.validation.tests.DuplicateRelation`.
//!
//! Groups relations by their sorted member lists and cleaned tags. Identical members+tags
//! are an error ("Duplicated relations"); identical members with different tags is an Other
//! "Identical members"; same members in another order with different tags yields
//! "Relations with same members". The speculative geometry-based grouping of the original is
//! not ported.

use crate::osm::{DataSet, Relation, Tags};
use crate::validate::duplicate_way::DISCARDABLE;
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.DuplicateRelation";
const TEST_NAME: &str = "Duplicated relations";

type Member = (String, i64, String);

fn cleaned_tags(tags: &Tags) -> Vec<(String, String)> {
    let mut result: Vec<(String, String)> = tags
        .iter()
        .filter(|(key, _)| !DISCARDABLE.contains(key))
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    result.sort();
    result
}

fn sorted_members(relation: &Relation) -> Vec<Member> {
    let mut members = relation.members.clone();
    members.sort_by(|a, b| {
        type_rank(&a.0)
            .cmp(&type_rank(&b.0))
            .then(a.1.cmp(&b.1))
            .then(a.2.cmp(&b.2))
    });
    members
}

fn type_rank(kind: &str) -> u8 {
    match kind {
        "node" => 0,
        "way" => 1,
        _ => 2,
    }
}

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let visited: Vec<&Relation> = ds
        .relations
        .iter()
        .filter(|relation| !relation.members.is_empty())
        .collect();

    // sameMembers: sorted member list -> relations, in insertion order.
    let mut groups: Vec<(Vec<Member>, Vec<&Relation>)> = Vec::new();
    for relation in &visited {
        let key = sorted_members(relation);
        if let Some((_, list)) = groups.iter_mut().find(|(k, _)| *k == key) {
            list.push(relation);
        } else {
            groups.push((key, vec![*relation]));
        }
    }

    let mut errors = Vec::new();
    for (_, group) in groups {
        if group.len() > 1 {
            check_order_and_tags(&group, &mut errors);
        }
    }
    errors
}

fn check_order_and_tags(group: &[&Relation], errors: &mut Vec<TestError>) {
    // sameKeys: cleaned tags -> relations.
    type TaggedRelations<'a> = (Vec<(String, String)>, Vec<&'a Relation>);
    let mut by_keys: Vec<TaggedRelations> = Vec::new();
    for relation in group {
        let key = cleaned_tags(&relation.tags);
        if let Some((_, list)) = by_keys.iter_mut().find(|(k, _)| *k == key) {
            list.push(*relation);
        } else {
            by_keys.push((key, vec![*relation]));
        }
    }
    for (_, duplicated) in by_keys {
        if duplicated.len() > 1 {
            report_duplicate_keys(&duplicated, errors);
        }
    }

    // sameOrder: original member list -> relations.
    let mut by_order: Vec<(Vec<Member>, Vec<&Relation>)> = Vec::new();
    for relation in group {
        let key = relation.members.clone();
        if let Some((_, list)) = by_order.iter_mut().find(|(k, _)| *k == key) {
            list.push(*relation);
        } else {
            by_order.push((key, vec![*relation]));
        }
    }
    for (_, duplicated) in by_order {
        if duplicated.len() > 1 {
            report_duplicate_members(&duplicated, errors);
        }
    }

    let primitives: Vec<&Relation> = group
        .iter()
        .copied()
        .filter(|relation| !ignored_type(relation))
        .collect();
    if primitives.len() > 1 && !errors.iter().any(|error| contains_all(error, &primitives)) {
        errors.push(relation_error(
            "Relations with same members",
            Severity::Other,
            &primitives,
            false,
        ));
    }
}

fn report_duplicate_keys(duplicated: &[&Relation], errors: &mut Vec<TestError>) {
    let order_matters = duplicated.first().is_some_and(|relation| {
        matches!(relation.tags.get("type"), Some("route") | Some("waterway"))
    });
    if order_matters {
        let mut remaining: Vec<&Relation> = duplicated.to_vec();
        while remaining.len() > 1 {
            let reference = remaining[0];
            let same: Vec<&Relation> = remaining
                .iter()
                .copied()
                .filter(|relation| relation.members == reference.members)
                .collect();
            if same.len() > 1 {
                errors.push(relation_error(
                    "Duplicated relations",
                    Severity::Error,
                    &same,
                    true,
                ));
            }
            remaining.retain(|relation| !same.iter().any(|other| std::ptr::eq(*relation, *other)));
        }
    } else {
        errors.push(relation_error(
            "Duplicated relations",
            Severity::Error,
            duplicated,
            true,
        ));
    }
}

fn report_duplicate_members(duplicated: &[&Relation], errors: &mut Vec<TestError>) {
    let primitives: Vec<&Relation> = duplicated
        .iter()
        .copied()
        .filter(|relation| !ignored_type(relation))
        .collect();
    if primitives.len() > 1 && !errors.iter().any(|error| contains_all(error, &primitives)) {
        errors.push(relation_error(
            "Identical members",
            Severity::Other,
            &primitives,
            false,
        ));
    }
}

fn ignored_type(relation: &Relation) -> bool {
    matches!(
        relation.tags.get("type"),
        Some("tmc") | Some("TMC") | Some("destination_sign")
    )
}

fn contains_all(error: &TestError, relations: &[&Relation]) -> bool {
    relations
        .iter()
        .all(|relation| error.primitives.contains(&Prim::Relation(relation.id)))
}

fn relation_error(
    message: &str,
    severity: Severity,
    relations: &[&Relation],
    fixable: bool,
) -> TestError {
    let primitives: Vec<Prim> = relations
        .iter()
        .map(|relation| Prim::Relation(relation.id))
        .collect();
    TestError {
        message: message.to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable,
        fix: None,
        severity,
        test: TEST_NAME,
        primitives: primitives.clone(),
        highlighted: primitives,
        highlighted_segments: Vec::new(),
    }
}
