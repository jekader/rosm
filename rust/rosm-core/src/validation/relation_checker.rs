//! Part of `org.openstreetmap.josm.data.validation.tests.RelationChecker`.
//!
//! The original checks member roles against the tagging presets; ROSM's preset
//! catalog has no relation roles yet, so this port covers the checks that do
//! not need them: empty relations and circular relation dependencies (with the
//! fix for a relation that contains itself).

use std::collections::BTreeSet;

use crate::model::DataSet;

use super::{Fix, Primitive, Severity, ValidationError};

const TEST_NAME: &str = "Relation checker";

pub(super) fn run(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    for relation in data.relations.values().filter(|relation| !relation.deleted) {
        if relation.members.is_empty() {
            errors.push(ValidationError::new(
                TEST_NAME,
                "Relation is empty",
                None,
                Severity::Error,
                vec![Primitive::Relation(relation.id)],
            ));
        }
    }
    errors.extend(loops(data));
    errors
}

fn loops(data: &DataSet) -> Vec<ValidationError> {
    let mut found: Vec<Vec<i64>> = Vec::new();
    for relation in data.relations.values().filter(|relation| !relation.deleted) {
        find_loops(data, relation.id, &mut Vec::new(), &mut found);
    }
    // JOSM keeps the smallest loop for each dependency.
    found.sort_by_key(|loop_ids| loop_ids.len());
    let mut kept: Vec<Vec<i64>> = Vec::new();
    for loop_ids in found {
        let set: BTreeSet<i64> = loop_ids.iter().copied().collect();
        if kept
            .iter()
            .any(|other| other.iter().all(|id| set.contains(id)))
        {
            continue;
        }
        kept.push(loop_ids);
    }
    kept.into_iter()
        .map(|loop_ids| {
            let message = if loop_ids.len() == 1 {
                "Relation contains itself as a member"
            } else {
                "Relations generate circular dependency of parent/child elements"
            };
            let mut error = ValidationError::new(
                TEST_NAME,
                message,
                None,
                Severity::Error,
                loop_ids
                    .iter()
                    .copied()
                    .map(Primitive::Relation)
                    .collect(),
            );
            if loop_ids.len() == 1 {
                error.fixes.push(Fix::RemoveRelationMembers {
                    relation: loop_ids[0],
                    members: vec![Primitive::Relation(loop_ids[0])],
                });
            }
            error
        })
        .collect()
}

fn find_loops(data: &DataSet, parent: i64, path: &mut Vec<i64>, found: &mut Vec<Vec<i64>>) {
    if path.contains(&parent) {
        if path.first() == Some(&parent) {
            let mut ids = path.clone();
            ids.sort_unstable();
            ids.dedup();
            found.push(ids);
        }
        return;
    }
    path.push(parent);
    if let Some(relation) = data.relation(parent) {
        for member in &relation.members {
            if member.kind == "relation"
                && data
                    .relation(member.id)
                    .is_some_and(|relation| !relation.deleted)
            {
                find_loops(data, member.id, path, found);
            }
        }
    }
    path.pop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_an_empty_relation() {
        let data = crate::xml::parse_str(
            "<osm version='0.6'><relation id='1'><tag k='type' v='route'/></relation></osm>",
        );
        let errors = run(&data);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].message, "Relation is empty");
        assert_eq!(errors[0].severity, Severity::Error);
    }

    #[test]
    fn flags_a_two_relation_loop_once() {
        let data = crate::xml::parse_str(
            "<osm version='0.6'>
               <relation id='1'><member type='relation' ref='2' role=''/></relation>
               <relation id='2'><member type='relation' ref='1' role=''/></relation>
             </osm>",
        );
        let errors = run(&data);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(
            errors[0].primitives,
            vec![Primitive::Relation(1), Primitive::Relation(2)]
        );
        assert!(errors[0].fixes.is_empty());
    }

    #[test]
    fn a_self_member_is_fixable() {
        let data = crate::xml::parse_str(
            "<osm version='0.6'>
               <relation id='1'><member type='relation' ref='1' role=''/></relation>
             </osm>",
        );
        let errors = run(&data);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].message, "Relation contains itself as a member");
        assert_eq!(
            errors[0].fixes,
            vec![Fix::RemoveRelationMembers {
                relation: 1,
                members: vec![Primitive::Relation(1)],
            }]
        );
    }
}
