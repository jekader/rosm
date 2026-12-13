//! Parent-relation index.
//!
//! JOSM keeps a referrer list per primitive so the properties panel and the
//! relation editor can ask "which relations contain this object?" without a
//! pass over every relation. The data model stores members as ids, so the
//! editor rebuilds that list from the data set once per revision and answers
//! every lookup from hash maps afterwards.
//!
//! Entries keep every membership: a primitive may occur in one relation more
//! than once (different roles), and the role-aware remove action needs each
//! occurrence. Both lists are sorted by id and then role so the UI rows and the
//! tests have one deterministic order.

use std::collections::HashMap;

use crate::editor::Primitive;
use crate::model::{DataSet, Member};

/// One relation containing a primitive, with the role the primitive has there.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ParentRelation {
    pub relation: i64,
    pub role: String,
}

/// One member of a relation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelationMember {
    pub primitive: Primitive,
    pub role: String,
}

impl RelationMember {
    /// The member kind as OSM XML spells it (`node`, `way`, `relation`).
    pub fn kind(&self) -> &'static str {
        match self.primitive {
            Primitive::Node(_) => "node",
            Primitive::Way(_) => "way",
            Primitive::Relation(_) => "relation",
        }
    }

    pub fn id(&self) -> i64 {
        self.primitive.id()
    }
}

/// Parent relations and members of every live relation, built once per data
/// set revision.
#[derive(Clone, Debug, Default)]
pub struct RelationIndex {
    /// Every relation that contains a primitive, with the member role.
    parents: HashMap<Primitive, Vec<ParentRelation>>,
    /// Every member of a relation, with its role.
    members: HashMap<i64, Vec<RelationMember>>,
    /// Relations visited by [`Self::build`]; the bench guard reads it to show
    /// that a lookup never scans the relation set again.
    #[cfg(test)]
    scanned: usize,
}

impl RelationIndex {
    /// Indexes every live relation of `data`.
    pub fn build(data: &DataSet) -> Self {
        let mut index = Self::default();
        let mut relation_ids: Vec<i64> = data.relation_ids().collect();
        relation_ids.sort_unstable();
        for relation_id in relation_ids {
            let Some(relation) = data.relation(relation_id) else {
                continue;
            };
            if relation.deleted {
                continue;
            }
            #[cfg(test)]
            {
                index.scanned += 1;
            }
            for member in &relation.members {
                index.add(relation_id, member);
            }
        }
        index.finish();
        index
    }

    fn add(&mut self, relation: i64, member: &Member) {
        let primitive = primitive_of(member);
        self.parents
            .entry(primitive)
            .or_default()
            .push(ParentRelation {
                relation,
                role: member.role.clone(),
            });
        self.members
            .entry(relation)
            .or_default()
            .push(RelationMember {
                primitive,
                role: member.role.clone(),
            });
    }

    fn finish(&mut self) {
        for parents in self.parents.values_mut() {
            parents.sort();
        }
        for members in self.members.values_mut() {
            members.sort_by(|left, right| {
                left.id()
                    .cmp(&right.id())
                    .then_with(|| left.role.cmp(&right.role))
                    .then_with(|| kind_rank(left.kind()).cmp(&kind_rank(right.kind())))
            });
        }
    }

    /// The relations containing `primitive`, ordered by relation id and role.
    pub fn parents_of(&self, primitive: Primitive) -> &[ParentRelation] {
        self.parents
            .get(&primitive)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// The members of `relation`, ordered by id, role and kind.
    pub fn members_of(&self, relation: i64) -> &[RelationMember] {
        self.members
            .get(&relation)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Relations visited while building the index (bench guard).
    #[cfg(test)]
    pub fn scanned_relations(&self) -> usize {
        self.scanned
    }
}

/// Maps a relation member to the primitive reference the index keys on.
pub fn primitive_of(member: &Member) -> Primitive {
    match member.kind.as_str() {
        "way" => Primitive::Way(member.id),
        "relation" => Primitive::Relation(member.id),
        _ => Primitive::Node(member.id),
    }
}

fn kind_rank(kind: &str) -> u8 {
    match kind {
        "node" => 0,
        "way" => 1,
        _ => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(xml: &str) -> DataSet {
        crate::xml::parse_str(xml)
    }

    #[test]
    fn parents_and_members_keep_roles_and_a_deterministic_order() {
        let data = data(
            r#"<osm version='0.6'>
              <node id='1' lat='0' lon='0'/>
              <way id='10'><nd ref='1'/></way>
              <relation id='30'>
                <member type='way' ref='10' role='outer'/>
                <member type='node' ref='1' role='label'/>
              </relation>
              <relation id='20'>
                <member type='way' ref='10' role='inner'/>
                <member type='node' ref='1' role='stop'/>
              </relation>
              <relation id='21'>
                <member type='way' ref='10' role='outer'/>
              </relation>
            </osm>"#,
        );
        let index = RelationIndex::build(&data);
        assert_eq!(
            index.parents_of(Primitive::Way(10)),
            [
                ParentRelation { relation: 20, role: "inner".into() },
                ParentRelation { relation: 21, role: "outer".into() },
                ParentRelation { relation: 30, role: "outer".into() },
            ]
        );
        // The same node in two relations, roles kept.
        assert_eq!(
            index.parents_of(Primitive::Node(1)),
            [
                ParentRelation { relation: 20, role: "stop".into() },
                ParentRelation { relation: 30, role: "label".into() },
            ]
        );
        assert!(index.parents_of(Primitive::Node(99)).is_empty());
        let members = index.members_of(30);
        assert_eq!(members.len(), 2);
        assert_eq!(members[0].primitive, Primitive::Node(1));
        assert_eq!(members[0].role, "label");
        assert_eq!(members[1].primitive, Primitive::Way(10));
        assert_eq!(members[1].kind(), "way");
        assert!(index.members_of(99).is_empty());
    }

    #[test]
    fn nested_relation_parents_are_indexed() {
        let data = data(
            r#"<osm version='0.6'>
              <relation id='1'><member type='relation' ref='2' role='sub'/></relation>
              <relation id='2'><member type='relation' ref='3' role='subarea'/></relation>
              <relation id='3'/>
            </osm>"#,
        );
        let index = RelationIndex::build(&data);
        assert_eq!(
            index.parents_of(Primitive::Relation(3)),
            [ParentRelation { relation: 2, role: "subarea".into() }]
        );
        assert_eq!(
            index.parents_of(Primitive::Relation(2)),
            [ParentRelation { relation: 1, role: "sub".into() }]
        );
        assert_eq!(index.members_of(2)[0].primitive, Primitive::Relation(3));
    }

    #[test]
    fn deleted_relations_are_not_indexed() {
        let mut data = data(
            r#"<osm version='0.6'>
              <node id='1' lat='0' lon='0'/>
              <relation id='5'><member type='node' ref='1' role=''/></relation>
            </osm>"#,
        );
        data.relation_mut(5).unwrap().deleted = true;
        let index = RelationIndex::build(&data);
        assert!(index.parents_of(Primitive::Node(1)).is_empty());
        assert!(index.members_of(5).is_empty());
    }

    /// The parent lookup of a country-sized relation set must not walk the
    /// relations again: one build scans 20k relations, then a thousand
    /// lookups keep the scan count unchanged.
    #[test]
    fn lookups_do_not_rescan_the_relation_set() {
        let mut data = DataSet::default();
        data.insert_node(crate::model::Node::new(1, 0.0, 0.0));
        data.insert_way(crate::model::Way::new(10));
        for id in 1..=20_000 {
            let mut relation = crate::model::Relation::new(id);
            if id % 400 == 0 {
                // Fifty relations contain way 10.
                relation.members.push(Member {
                    kind: "way".into(),
                    id: 10,
                    role: format!("role_{id}"),
                });
            }
            data.insert_relation(relation);
        }
        let index = RelationIndex::build(&data);
        assert_eq!(index.scanned_relations(), 20_000);
        assert_eq!(index.parents_of(Primitive::Way(10)).len(), 50);
        for _ in 0..1_000 {
            assert_eq!(index.parents_of(Primitive::Way(10)).len(), 50);
            assert!(index.members_of(400).len() == 1);
        }
        assert_eq!(
            index.scanned_relations(),
            20_000,
            "lookups must reuse the index instead of scanning the relations"
        );
    }
}
