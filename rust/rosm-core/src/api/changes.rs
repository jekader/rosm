//! osmChange building, diffResult parsing and applying the server's answer.
//!
//! The upload body follows the OSM API 0.6 osmChange format: a `<create>`, `<modify>`
//! and `<delete>` block (in that order), each with nodes, ways and relations. Deletes
//! are written relations-first so members disappear before their parents. The
//! diffResult of a successful upload maps temporary negative ids to server ids and
//! carries the new versions; [`DiffResult::apply`] writes those back into the data set,
//! including way node references and relation members.

use std::collections::BTreeMap;

use crate::model::{DataSet, Node, Relation, Tags, Way, by_id};
use crate::xml::{Scanner, escape};

use super::ApiError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimitiveKind {
    Node,
    Way,
    Relation,
}

impl PrimitiveKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PrimitiveKind::Node => "node",
            PrimitiveKind::Way => "way",
            PrimitiveKind::Relation => "relation",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "node" => Some(PrimitiveKind::Node),
            "way" => Some(PrimitiveKind::Way),
            "relation" => Some(PrimitiveKind::Relation),
            _ => None,
        }
    }
}

/// One primitive in a diffResult. `new_id` is absent for deletes and for primitives
/// the server could not apply (the conflicting ones carry the server's `new_version`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffEntry {
    pub kind: PrimitiveKind,
    pub old_id: i64,
    pub new_id: Option<i64>,
    pub new_version: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffResult {
    pub version: Option<String>,
    pub generator: Option<String>,
    pub entries: Vec<DiffEntry>,
}

impl DiffResult {
    /// Parses a diffResult body. Missing root or malformed entries are a parse error.
    pub fn parse(xml: &str) -> Result<Self, ApiError> {
        Self::parse_inner(xml, false)
    }

    /// Parses what it can from a conflict body. A plain-text 409 body yields an empty
    /// result instead of an error; the text becomes the conflict message.
    pub(crate) fn parse_lenient(xml: &str) -> Self {
        Self::parse_inner(xml, true).unwrap_or_default()
    }

    fn parse_inner(xml: &str, lenient: bool) -> Result<Self, ApiError> {
        let mut result = DiffResult::default();
        let mut saw_root = false;
        let mut scanner = Scanner::new(xml);
        while let Some(element) = scanner.next_element() {
            if element.closing {
                continue;
            }
            match element.name {
                "diffResult" => {
                    saw_root = true;
                    result.version = element.attr("version").map(str::to_string);
                    result.generator = element.attr("generator").map(str::to_string);
                }
                "node" | "way" | "relation" => {
                    let Some(kind) = PrimitiveKind::parse(element.name) else {
                        continue;
                    };
                    let Some(old_id) = element.attr("old_id").and_then(|v| v.parse().ok()) else {
                        if lenient {
                            continue;
                        }
                        return Err(ApiError::Parse(format!(
                            "diffResult {} entry without a numeric old_id",
                            kind.as_str()
                        )));
                    };
                    result.entries.push(DiffEntry {
                        kind,
                        old_id,
                        new_id: element.attr("new_id").and_then(|v| v.parse().ok()),
                        new_version: element.attr("new_version").and_then(|v| v.parse().ok()),
                    });
                }
                _ => {}
            }
        }
        if !saw_root && !lenient {
            return Err(ApiError::Parse("missing <diffResult> root".into()));
        }
        Ok(result)
    }

    /// Writes the server ids and versions back into the data set and rewires references
    /// (way nodes, relation members) from old to new ids. Applied primitives stop being
    /// marked modified; deleted primitives stay deleted.
    pub fn apply(&self, data: &mut DataSet) {
        let mut node_ids = BTreeMap::new();
        let mut way_ids = BTreeMap::new();
        let mut relation_ids = BTreeMap::new();
        for entry in &self.entries {
            let Some(new_id) = entry.new_id else {
                continue;
            };
            if new_id == entry.old_id {
                continue;
            }
            match entry.kind {
                PrimitiveKind::Node => node_ids.insert(entry.old_id, new_id),
                PrimitiveKind::Way => way_ids.insert(entry.old_id, new_id),
                PrimitiveKind::Relation => relation_ids.insert(entry.old_id, new_id),
            };
        }

        if !node_ids.is_empty() {
            for id in data.ways.keys().copied().collect::<Vec<_>>() {
                let way = data.ways.get_mut(&id).expect("way key from the same map");
                for node in &mut way.nodes {
                    if let Some(new_id) = node_ids.get(node) {
                        *node = *new_id;
                    }
                }
            }
        }
        if !way_ids.is_empty() || !relation_ids.is_empty() {
            for id in data.relations.keys().copied().collect::<Vec<_>>() {
                let relation = data
                    .relations
                    .get_mut(&id)
                    .expect("relation key from the same map");
                for member in &mut relation.members {
                    let new_id = match member.kind.as_str() {
                        "way" => way_ids.get(&member.id),
                        "relation" => relation_ids.get(&member.id),
                        "node" => node_ids.get(&member.id),
                        _ => None,
                    };
                    if let Some(new_id) = new_id {
                        member.id = *new_id;
                    }
                }
            }
        }

        for entry in &self.entries {
            match entry.kind {
                PrimitiveKind::Node => {
                    if let Some(mut node) = data.nodes.remove(&entry.old_id) {
                        if let Some(new_id) = entry.new_id {
                            node.id = new_id;
                        }
                        if let Some(version) = entry.new_version {
                            node.meta.version = version;
                        }
                        if !node.deleted {
                            node.modified = false;
                        }
                        data.nodes.insert(node.id, node);
                    }
                }
                PrimitiveKind::Way => {
                    if let Some(mut way) = data.ways.remove(&entry.old_id) {
                        if let Some(new_id) = entry.new_id {
                            way.id = new_id;
                        }
                        if let Some(version) = entry.new_version {
                            way.meta.version = version;
                        }
                        if !way.deleted {
                            way.modified = false;
                        }
                        data.ways.insert(way.id, way);
                    }
                }
                PrimitiveKind::Relation => {
                    if let Some(mut relation) = data.relations.remove(&entry.old_id) {
                        if let Some(new_id) = entry.new_id {
                            relation.id = new_id;
                        }
                        if let Some(version) = entry.new_version {
                            relation.meta.version = version;
                        }
                        if !relation.deleted {
                            relation.modified = false;
                        }
                        data.relations.insert(relation.id, relation);
                    }
                }
            }
        }
    }
}

/// The tags a changeset gets from the editor state. The editor supplies the user's
/// comment (and optionally source); `created_by` identifies this editor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangesetTags {
    pub comment: Option<String>,
    pub source: Option<String>,
    pub created_by: Option<String>,
    pub extra: Vec<(String, String)>,
}

impl ChangesetTags {
    pub fn from_editor_state(comment: impl Into<String>) -> Self {
        Self {
            comment: Some(comment.into()),
            source: None,
            created_by: Some(format!("ROSM/{}", env!("CARGO_PKG_VERSION"))),
            extra: Vec::new(),
        }
    }

    pub fn to_tags(&self) -> Tags {
        let mut tags = Tags::new();
        if let Some(created_by) = &self.created_by {
            tags.put("created_by", created_by.as_str());
        }
        if let Some(comment) = &self.comment {
            tags.put("comment", comment.as_str());
        }
        if let Some(source) = &self.source {
            tags.put("source", source.as_str());
        }
        for (key, value) in &self.extra {
            tags.put(key.as_str(), value.as_str());
        }
        tags
    }
}

/// True when [`osm_change`] would emit at least one primitive: a live negative id (create), a
/// live modified positive id (modify) or a deleted positive id (delete).
pub fn has_changes(data: &DataSet) -> bool {
    fn changed(id: i64, deleted: bool, modified: bool) -> bool {
        if deleted { id > 0 } else { id < 0 || modified }
    }
    data.nodes
        .values()
        .any(|node| changed(node.id, node.deleted, node.modified))
        || data
            .ways
            .values()
            .any(|way| changed(way.id, way.deleted, way.modified))
        || data
            .relations
            .values()
            .any(|relation| changed(relation.id, relation.deleted, relation.modified))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Create,
    Modify,
    Delete,
}

/// Builds the osmChange document for every changed primitive in `data`:
/// negative live ids are creates, positive modified ids are modifies and deleted
/// positive ids are deletes. Untouched primitives are skipped. Every element carries
/// the changeset id, as the OSM API requires (`OsmWriter.setChangeset` in JOSM).
pub fn osm_change(data: &DataSet, changeset_id: i64) -> Result<String, ApiError> {
    if changeset_id <= 0 {
        return Err(ApiError::InvalidArgument(format!(
            "changeset id must be positive, got {changeset_id}"
        )));
    }
    let mut create_nodes = Vec::new();
    let mut create_ways = Vec::new();
    let mut create_relations = Vec::new();
    let mut modify_nodes = Vec::new();
    let mut modify_ways = Vec::new();
    let mut modify_relations = Vec::new();
    let mut delete_nodes = Vec::new();
    let mut delete_ways = Vec::new();
    let mut delete_relations = Vec::new();

    for node in data.nodes.values() {
        if node.deleted {
            if node.id > 0 {
                delete_nodes.push(node);
            }
        } else if node.id < 0 {
            create_nodes.push(node);
        } else if node.modified {
            modify_nodes.push(node);
        }
    }
    for way in data.ways.values() {
        if way.deleted {
            if way.id > 0 {
                delete_ways.push(way);
            }
        } else if way.id < 0 {
            create_ways.push(way);
        } else if way.modified {
            modify_ways.push(way);
        }
    }
    for relation in data.relations.values() {
        if relation.deleted {
            if relation.id > 0 {
                delete_relations.push(relation);
            }
        } else if relation.id < 0 {
            create_relations.push(relation);
        } else if relation.modified {
            modify_relations.push(relation);
        }
    }

    for list in [&mut create_nodes, &mut modify_nodes, &mut delete_nodes] {
        list.sort_by(|a, b| by_id(*a, *b));
    }
    for list in [&mut create_ways, &mut modify_ways, &mut delete_ways] {
        list.sort_by(|a, b| by_id(*a, *b));
    }
    for list in [
        &mut create_relations,
        &mut modify_relations,
        &mut delete_relations,
    ] {
        list.sort_by(|a, b| by_id(*a, *b));
    }

    let mut out = String::new();
    out.push_str("<osmChange version='0.6' generator='ROSM'>\n");

    if !create_nodes.is_empty() || !create_ways.is_empty() || !create_relations.is_empty() {
        out.push_str("  <create>\n");
        for node in create_nodes {
            write_node(&mut out, node, Mode::Create, changeset_id)?;
        }
        for way in create_ways {
            write_way(&mut out, way, Mode::Create, changeset_id)?;
        }
        for relation in create_relations {
            write_relation(&mut out, relation, Mode::Create, changeset_id)?;
        }
        out.push_str("  </create>\n");
    }

    if !modify_nodes.is_empty() || !modify_ways.is_empty() || !modify_relations.is_empty() {
        out.push_str("  <modify>\n");
        for node in modify_nodes {
            write_node(&mut out, node, Mode::Modify, changeset_id)?;
        }
        for way in modify_ways {
            write_way(&mut out, way, Mode::Modify, changeset_id)?;
        }
        for relation in modify_relations {
            write_relation(&mut out, relation, Mode::Modify, changeset_id)?;
        }
        out.push_str("  </modify>\n");
    }

    if !delete_nodes.is_empty() || !delete_ways.is_empty() || !delete_relations.is_empty() {
        out.push_str("  <delete>\n");
        for relation in delete_relations {
            write_relation(&mut out, relation, Mode::Delete, changeset_id)?;
        }
        for way in delete_ways {
            write_way(&mut out, way, Mode::Delete, changeset_id)?;
        }
        for node in delete_nodes {
            write_node(&mut out, node, Mode::Delete, changeset_id)?;
        }
        out.push_str("  </delete>\n");
    }

    out.push_str("</osmChange>\n");
    Ok(out)
}

fn require_version(kind: &str, id: i64, version: u32) -> Result<(), ApiError> {
    if version == 0 {
        return Err(ApiError::InvalidArgument(format!(
            "{kind} {id} has no version; download it again before uploading"
        )));
    }
    Ok(())
}

/// A position written into the upload must be a real WGS84 coordinate: a
/// NaN or infinite value would produce XML the server cannot read.
fn require_position(kind: &str, id: i64, lat: f64, lon: f64) -> Result<(), ApiError> {
    if !lat.is_finite()
        || !lon.is_finite()
        || !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lon)
    {
        return Err(ApiError::InvalidArgument(format!(
            "{kind} {id} has an invalid position ({lat}, {lon})"
        )));
    }
    Ok(())
}

fn write_common(
    out: &mut String,
    indent: &str,
    kind: &str,
    id: i64,
    version: u32,
    mode: Mode,
    changeset_id: i64,
) {
    out.push_str(indent);
    out.push('<');
    out.push_str(kind);
    out.push_str(" id='");
    out.push_str(&id.to_string());
    out.push('\'');
    if mode != Mode::Create {
        out.push_str(" version='");
        out.push_str(&version.to_string());
        out.push('\'');
    }
    out.push_str(" changeset='");
    out.push_str(&changeset_id.to_string());
    out.push('\'');
}

fn write_tags(out: &mut String, indent: &str, tags: &Tags) {
    for (key, value) in tags.sorted() {
        out.push_str(indent);
        out.push_str("<tag k='");
        out.push_str(&escape(key));
        out.push_str("' v='");
        out.push_str(&escape(value));
        out.push_str("' />\n");
    }
}

fn write_node(
    out: &mut String,
    node: &Node,
    mode: Mode,
    changeset_id: i64,
) -> Result<(), ApiError> {
    if mode != Mode::Create {
        require_version("node", node.id, node.meta.version)?;
    }
    if mode != Mode::Delete {
        require_position("node", node.id, node.lat, node.lon)?;
    }
    write_common(
        out,
        "    ",
        "node",
        node.id,
        node.meta.version,
        mode,
        changeset_id,
    );
    if mode == Mode::Delete {
        out.push_str(" />\n");
        return Ok(());
    }
    out.push_str(" lat='");
    out.push_str(&crate::model::format_coord(node.lat));
    out.push_str("' lon='");
    out.push_str(&crate::model::format_coord(node.lon));
    out.push('\'');
    if node.tags.is_empty() {
        out.push_str(" />\n");
        return Ok(());
    }
    out.push_str(">\n");
    write_tags(out, "      ", &node.tags);
    out.push_str("    </node>\n");
    Ok(())
}

fn write_way(out: &mut String, way: &Way, mode: Mode, changeset_id: i64) -> Result<(), ApiError> {
    if mode != Mode::Create {
        require_version("way", way.id, way.meta.version)?;
    }
    write_common(
        out,
        "    ",
        "way",
        way.id,
        way.meta.version,
        mode,
        changeset_id,
    );
    if mode == Mode::Delete {
        out.push_str(" />\n");
        return Ok(());
    }
    if way.nodes.is_empty() && way.tags.is_empty() {
        out.push_str(" />\n");
        return Ok(());
    }
    out.push_str(">\n");
    for node in &way.nodes {
        out.push_str("      <nd ref='");
        out.push_str(&node.to_string());
        out.push_str("' />\n");
    }
    write_tags(out, "      ", &way.tags);
    out.push_str("    </way>\n");
    Ok(())
}

fn write_relation(
    out: &mut String,
    relation: &Relation,
    mode: Mode,
    changeset_id: i64,
) -> Result<(), ApiError> {
    if mode != Mode::Create {
        require_version("relation", relation.id, relation.meta.version)?;
    }
    write_common(
        out,
        "    ",
        "relation",
        relation.id,
        relation.meta.version,
        mode,
        changeset_id,
    );
    if mode == Mode::Delete {
        out.push_str(" />\n");
        return Ok(());
    }
    if relation.members.is_empty() && relation.tags.is_empty() {
        out.push_str(" />\n");
        return Ok(());
    }
    out.push_str(">\n");
    for member in &relation.members {
        out.push_str("      <member type='");
        out.push_str(&escape(&member.kind));
        out.push_str("' ref='");
        out.push_str(&member.id.to_string());
        out.push_str("' role='");
        out.push_str(&escape(&member.role));
        out.push_str("' />\n");
    }
    write_tags(out, "      ", &relation.tags);
    out.push_str("    </relation>\n");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Member, OsmMeta};

    fn versioned_node(id: i64, version: u32) -> Node {
        let mut node = Node::new(id, 1.0, 2.0);
        node.meta = OsmMeta {
            version,
            ..OsmMeta::default()
        };
        node
    }

    #[test]
    fn builds_create_modify_delete_in_api_order() {
        let mut data = DataSet::default();
        let mut new_node = Node::new(-1, 1.0, 2.0);
        new_node.tags.put("name", "new");
        data.insert_node(new_node);
        let mut new_way = Way::new(-1);
        new_way.nodes.push(-1);
        data.insert_way(new_way);
        let mut modified = versioned_node(5, 2);
        modified.modified = true;
        data.insert_node(modified);
        let mut deleted = versioned_node(6, 3);
        deleted.deleted = true;
        data.insert_node(deleted);

        let xml = osm_change(&data, 12345).unwrap();
        let create = xml.find("<create>").unwrap();
        let modify = xml.find("<modify>").unwrap();
        let delete = xml.find("<delete>").unwrap();
        assert!(create < modify && modify < delete);
        assert!(xml.contains("<node id='-1' changeset='12345' lat='1.0' lon='2.0'>"));
        assert!(xml.contains("<nd ref='-1' />"));
        assert!(xml.contains("<node id='5' version='2' changeset='12345' lat='1.0' lon='2.0' />"));
        assert!(xml.contains("<node id='6' version='3' changeset='12345' />"));
    }

    #[test]
    fn refuses_to_upload_a_modified_primitive_without_a_version() {
        let mut data = DataSet::default();
        let mut node = Node::new(5, 1.0, 2.0);
        node.modified = true;
        data.insert_node(node);
        let error = osm_change(&data, 12345).unwrap_err();
        assert!(matches!(error, ApiError::InvalidArgument(_)));
    }

    #[test]
    fn refuses_non_finite_and_out_of_range_positions() {
        for (lat, lon) in [
            (f64::NAN, 2.0),
            (1.0, f64::INFINITY),
            (f64::NEG_INFINITY, 0.0),
            (91.0, 2.0),
            (1.0, 181.0),
        ] {
            let mut data = DataSet::default();
            data.insert_node(Node::new(-1, lat, lon));
            let error = osm_change(&data, 1).unwrap_err();
            assert!(
                matches!(error, ApiError::InvalidArgument(_)),
                "{lat},{lon}: {error:?}"
            );
        }
        // A deleted primitive writes no position, so its placeholder values
        // are not inspected.
        let mut data = DataSet::default();
        let mut node = versioned_node(9, 2);
        node.deleted = true;
        node.lat = f64::NAN;
        data.insert_node(node);
        assert!(osm_change(&data, 1).is_ok());
    }

    #[test]
    fn refuses_a_missing_changeset_id() {
        for changeset in [0, -1] {
            let error = osm_change(&DataSet::default(), changeset).unwrap_err();
            assert!(matches!(error, ApiError::InvalidArgument(_)));
        }
        let xml = osm_change(&DataSet::default(), 5).unwrap();
        assert!(xml.starts_with("<osmChange"));
        assert!(xml.ends_with("</osmChange>\n"));
        assert!(!xml.contains("<create>"));
    }

    #[test]
    fn malformed_control_characters_in_tags_do_not_panic_the_writer() {
        let mut data = DataSet::default();
        let mut node = Node::new(-1, 1.0, 2.0);
        node.tags.put("name", "a\u{0}b\u{1}c");
        node.tags.put("quote", "'\"<>&");
        data.insert_node(node);
        let xml = osm_change(&data, 1).unwrap();
        // The XML metacharacters are escaped; the document still round-trips
        // through our own reader.
        assert!(xml.contains("&apos;&quot;&lt;&gt;&amp;"));
        let reparsed = crate::xml::parse_str(&xml.replace("<osmChange", "<osm"));
        assert_eq!(reparsed.node(-1).unwrap().tags.get("quote"), Some("'\"<>&"));
    }

    #[test]
    fn malformed_diff_results_are_rejected_without_panicking() {
        for xml in [
            "",
            "<diffResult",
            "<diffResult>",
            "<osm/>",
            "<diffResult><node/></diffResult>",
            "<diffResult><node old_id='x'/></diffResult>",
            "<diffResult><node old_id='1' new_id='x' new_version='y'/></diffResult>",
            "<diffResult><node old_id='999999999999999999999'/></diffResult>",
            "<diffResult><node old_id='-1' new_id='-2'/></diffResult>",
            "<diffResult><frobnicator old_id='1'/></diffResult>",
            "<diffResult><node old_id='1'><error>boom</error></node></diffResult>",
            "<diffResult><node old_id='1' old_id='2'/></diffResult>",
        ] {
            let _ = DiffResult::parse(xml);
            let _ = DiffResult::parse_lenient(xml);
        }
        // A lenient parse of junk is empty, never a panic.
        assert_eq!(DiffResult::parse_lenient("plain text 409").entries, []);
        let deep = format!(
            "<diffResult>{}{}</diffResult>",
            "<a>".repeat(100_000),
            "</a>".repeat(100_000)
        );
        assert!(DiffResult::parse(&deep).is_ok());
    }

    #[test]
    fn applying_odd_diff_entries_never_panics() {
        let diff = DiffResult {
            version: None,
            generator: None,
            entries: vec![
                DiffEntry {
                    kind: PrimitiveKind::Node,
                    old_id: 404,
                    new_id: Some(1),
                    new_version: Some(1),
                },
                DiffEntry {
                    kind: PrimitiveKind::Way,
                    old_id: 1,
                    new_id: Some(-5),
                    new_version: Some(u32::MAX),
                },
                DiffEntry {
                    kind: PrimitiveKind::Relation,
                    old_id: 2,
                    new_id: None,
                    new_version: None,
                },
            ],
        };
        let mut data = DataSet::default();
        data.insert_way(Way::new(1));
        data.insert_relation(Relation::new(2));
        diff.apply(&mut data);
        assert!(data.way(-5).is_some());
        assert!(data.relation(2).is_some());
    }

    #[test]
    fn parses_and_applies_a_diff_result() {
        let xml = r#"<diffResult version="0.6" generator="openstreetmap-website">
            <node old_id="-1" new_id="101" new_version="1"/>
            <way old_id="-2" new_id="202" new_version="1"/>
            <relation old_id="-3" new_id="303" new_version="1"/>
            <node old_id="7" new_version="4"/>
        </diffResult>"#;
        let diff = DiffResult::parse(xml).unwrap();
        assert_eq!(diff.entries.len(), 4);
        assert_eq!(diff.version.as_deref(), Some("0.6"));

        let mut data = DataSet::default();
        data.insert_node(Node::new(-1, 1.0, 2.0));
        let mut way = Way::new(-2);
        way.nodes.push(-1);
        data.insert_way(way);
        let mut relation = Relation::new(-3);
        relation.members.push(Member {
            kind: "way".into(),
            id: -2,
            role: "outer".into(),
        });
        relation.members.push(Member {
            kind: "node".into(),
            id: -1,
            role: "".into(),
        });
        data.insert_relation(relation);
        data.insert_node(versioned_node(7, 3));

        diff.apply(&mut data);

        assert!(data.node(-1).is_none());
        assert_eq!(data.node(101).unwrap().meta.version, 1);
        assert_eq!(data.way(202).unwrap().nodes, vec![101]);
        let relation = data.relation(303).unwrap();
        assert_eq!(relation.members[0].id, 202);
        assert_eq!(relation.members[1].id, 101);
        assert_eq!(data.node(7).unwrap().meta.version, 4);
    }

    #[test]
    fn changeset_tags_keep_editor_fields() {
        let mut tags = ChangesetTags::from_editor_state("survey").to_tags();
        tags.put("source", "GPS");
        assert_eq!(tags.get("comment"), Some("survey"));
        assert_eq!(tags.get("source"), Some("GPS"));
        assert!(tags.get("created_by").unwrap().starts_with("ROSM/"));
    }
}
