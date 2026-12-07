//! The GUI's view of the OSM model.
//!
//! The model and the OSM XML reader/writer live in `rosm-core`; this module only
//! re-exports what the GUI draws and adds the GUI-side primitive reference used
//! for selection, plus a few read-only helpers over the core data set.

use rosm_core::editor::Primitive;
pub use rosm_core::model::{DataSet, Member, Node, Relation, Tags, Way};

/// A reference to one OSM primitive, used for selection and the inspector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PrimitiveRef {
    Node(i64),
    Way(i64),
    Relation(i64),
}

impl PrimitiveRef {
    /// Lower-case primitive kind, as used in OSM XML and the CLI.
    pub fn kind(self) -> &'static str {
        match self {
            Self::Node(_) => "node",
            Self::Way(_) => "way",
            Self::Relation(_) => "relation",
        }
    }

    pub fn id(self) -> i64 {
        match self {
            Self::Node(id) | Self::Way(id) | Self::Relation(id) => id,
        }
    }

    /// Human-readable name, e.g. `Way -103749`.
    pub fn label(self) -> String {
        let kind = match self {
            Self::Node(_) => "Node",
            Self::Way(_) => "Way",
            Self::Relation(_) => "Relation",
        };
        format!("{kind} {}", self.id())
    }

    /// Parses `node:-1`, `way/-1` or `relation:2` (kind is case-insensitive).
    pub fn parse(text: &str) -> Option<Self> {
        let (kind, id) = text.trim().split_once([':', '/'])?;
        let id: i64 = id.trim().parse().ok()?;
        match kind.trim().to_ascii_lowercase().as_str() {
            "node" => Some(Self::Node(id)),
            "way" => Some(Self::Way(id)),
            "relation" => Some(Self::Relation(id)),
            _ => None,
        }
    }
}

impl From<Primitive> for PrimitiveRef {
    fn from(primitive: Primitive) -> Self {
        match primitive {
            Primitive::Node(id) => Self::Node(id),
            Primitive::Way(id) => Self::Way(id),
            Primitive::Relation(id) => Self::Relation(id),
        }
    }
}

impl From<PrimitiveRef> for Primitive {
    fn from(primitive: PrimitiveRef) -> Self {
        match primitive {
            PrimitiveRef::Node(id) => Self::Node(id),
            PrimitiveRef::Way(id) => Self::Way(id),
            PrimitiveRef::Relation(id) => Self::Relation(id),
        }
    }
}

/// Whether a primitive still exists and has not been deleted.
pub fn is_live(data: &DataSet, primitive: PrimitiveRef) -> bool {
    match primitive {
        PrimitiveRef::Node(id) => data.node(id).is_some_and(|node| !node.deleted),
        PrimitiveRef::Way(id) => data.way(id).is_some_and(|way| !way.deleted),
        PrimitiveRef::Relation(id) => data.relation(id).is_some_and(|relation| !relation.deleted),
    }
}

/// Tags of a live primitive, if it still exists.
pub fn tags_of(data: &DataSet, primitive: PrimitiveRef) -> Option<&Tags> {
    match primitive {
        PrimitiveRef::Node(id) => data
            .node(id)
            .filter(|node| !node.deleted)
            .map(|node| &node.tags),
        PrimitiveRef::Way(id) => data.way(id).filter(|way| !way.deleted).map(|way| &way.tags),
        PrimitiveRef::Relation(id) => data
            .relation(id)
            .filter(|relation| !relation.deleted)
            .map(|relation| &relation.tags),
    }
}

/// Counts of live (not deleted) nodes, ways and relations.
pub fn live_counts(data: &DataSet) -> (usize, usize, usize) {
    (
        data.nodes.values().filter(|node| !node.deleted).count(),
        data.ways.values().filter(|way| !way.deleted).count(),
        data.relations
            .values()
            .filter(|relation| !relation.deleted)
            .count(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitive_refs_parse_and_label() {
        assert_eq!(
            PrimitiveRef::parse("way:-103749"),
            Some(PrimitiveRef::Way(-103749))
        );
        assert_eq!(PrimitiveRef::parse("NODE/7"), Some(PrimitiveRef::Node(7)));
        assert_eq!(
            PrimitiveRef::parse("relation:2"),
            Some(PrimitiveRef::Relation(2))
        );
        assert_eq!(PrimitiveRef::parse("area:2"), None);
        assert_eq!(PrimitiveRef::parse("node"), None);
        assert_eq!(PrimitiveRef::Way(-3).label(), "Way -3");
        assert_eq!(PrimitiveRef::Node(4).kind(), "node");
    }

    #[test]
    fn primitive_refs_round_trip_through_the_core() {
        for primitive in [
            PrimitiveRef::Node(1),
            PrimitiveRef::Way(-2),
            PrimitiveRef::Relation(3),
        ] {
            let core: Primitive = primitive.into();
            assert_eq!(PrimitiveRef::from(core), primitive);
        }
    }

    #[test]
    fn live_helpers_ignore_deleted_primitives() {
        let mut data = rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='2'/>
              <node id='2' lat='3' lon='4'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
            </osm>"#,
        );
        assert_eq!(live_counts(&data), (2, 1, 0));
        assert!(is_live(&data, PrimitiveRef::Way(10)));
        assert_eq!(
            tags_of(&data, PrimitiveRef::Way(10)).map(Tags::len),
            Some(0)
        );

        data.nodes.get_mut(&2).unwrap().deleted = true;
        assert_eq!(live_counts(&data), (1, 1, 0));
        assert!(!is_live(&data, PrimitiveRef::Node(2)));
        assert!(tags_of(&data, PrimitiveRef::Node(2)).is_none());
    }
}
