//! The object history browser and the reverter workflow.
//!
//! JOSM's history dialog (`gui/history`) shows every version of one primitive
//! from `GET /{type}/{id}/history`, compares two versions and can restore an
//! old one. The server side lives in `rosm_core::api::gui::primitive_history`;
//! this module keeps the window state, the version comparison and the revert
//! command (one undoable edit through the core editor).

use rosm_core::api::gui::{HistoryGeometry, HistoryVersion};
use rosm_core::editor::Editor;

use crate::osm::PrimitiveRef;

/// One row of the tag comparison: a key with its value in the reference and
/// the selected version (`None` when the key is absent there).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagDiff {
    pub key: String,
    pub reference: Option<String>,
    pub selected: Option<String>,
}

impl TagDiff {
    /// Whether the value changed between the two versions.
    pub fn changed(&self) -> bool {
        self.reference != self.selected
    }
}

/// The object history window state.
#[derive(Default)]
pub struct HistoryBrowser {
    pub open: bool,
    /// The primitive whose history is shown.
    pub primitive: Option<PrimitiveRef>,
    /// Every version, oldest first as the server returns them.
    pub versions: Vec<HistoryVersion>,
    /// The version being viewed (and reverted to).
    pub selected: Option<usize>,
    /// The version compared against; `None` compares with the previous one.
    pub reference: Option<usize>,
    /// Tag keys ticked for "Restore selected tags" in the tag comparison.
    pub restore_selected: std::collections::BTreeSet<String>,
    pub error: Option<String>,
    pub status: Option<String>,
}

impl HistoryBrowser {
    /// Starts a fresh history window for one primitive.
    pub fn open_for(&mut self, primitive: PrimitiveRef) {
        self.open = true;
        self.primitive = Some(primitive);
        self.versions.clear();
        self.selected = None;
        self.reference = None;
        self.restore_selected.clear();
        self.error = None;
        self.status = None;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.error = None;
        self.status = None;
    }

    /// Stores a loaded history and selects the newest version.
    pub fn set_versions(&mut self, versions: Vec<HistoryVersion>) {
        self.versions = versions;
        self.selected = self.versions.len().checked_sub(1);
        self.reference = self.selected.and_then(|index| index.checked_sub(1));
        self.restore_selected.clear();
        self.error = None;
    }

    pub fn selected_version(&self) -> Option<&HistoryVersion> {
        self.versions.get(self.selected?)
    }

    /// The ticked keys that actually exist in the selected version.
    pub fn restorable_keys(&self) -> Vec<String> {
        let Some(version) = self.selected_version() else {
            return Vec::new();
        };
        self.restore_selected
            .iter()
            .filter(|key| version.tags.get(key).is_some())
            .cloned()
            .collect()
    }

    /// The index actually compared against `selected`: the chosen reference,
    /// else the version before the selected one.
    pub fn effective_reference(&self) -> Option<usize> {
        let selected = self.selected?;
        self.reference
            .or_else(|| selected.checked_sub(1))
            .filter(|index| *index != selected && *index < self.versions.len())
    }

    /// The tag comparison between the reference and the selected version.
    pub fn tag_diff(&self) -> Vec<TagDiff> {
        let selected = self.selected_version();
        let reference = self.effective_reference().and_then(|i| self.versions.get(i));
        let mut keys: Vec<&str> = Vec::new();
        for version in [reference, selected].into_iter().flatten() {
            for (key, _) in version.tags.iter() {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        keys.sort_unstable();
        keys.into_iter()
            .map(|key| TagDiff {
                key: key.to_owned(),
                reference: reference
                    .and_then(|version| version.tags.get(key))
                    .map(str::to_owned),
                selected: selected
                    .and_then(|version| version.tags.get(key))
                    .map(str::to_owned),
            })
            .collect()
    }

    /// A one-line geometry description of one version, for the window.
    pub fn geometry_summary(&self, index: usize) -> String {
        let Some(version) = self.versions.get(index) else {
            return String::new();
        };
        if !version.visible {
            return "deleted in this version".to_owned();
        }
        match &version.geometry {
            HistoryGeometry::None => "no geometry".to_owned(),
            HistoryGeometry::Node { lat, lon } => format!("node at {lat:.7}, {lon:.7}"),
            HistoryGeometry::Way(nodes) => {
                format!("{} node(s): {}", nodes.len(), join_ids(nodes))
            }
            HistoryGeometry::Relation(members) => {
                let text = members
                    .iter()
                    .map(|member| format!("{} {} ({})", member.kind, member.id, member.role))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{} member(s): {text}", members.len())
            }
        }
    }
}

fn join_ids(ids: &[i64]) -> String {
    ids.iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Restores one history version of a primitive as a single undoable command.
///
/// A deleted version deletes the local primitive (detaching it from its
/// parents); a visible version restores the tags and the geometry. References
/// the old version used but the local data does not contain are refused with a
/// message instead of leaving a dangling way or relation.
pub fn revert_to_version(
    editor: &mut Editor,
    primitive: PrimitiveRef,
    version: &HistoryVersion,
) -> Result<String, String> {
    if !version.visible {
        if !crate::osm::is_live(&editor.data, primitive) {
            return Err(format!(
                "{} is not in the data; nothing to delete",
                primitive.label()
            ));
        }
        editor
            .delete_detaching(&[primitive.into()], false)
            .map_err(|error| error.to_string())?;
        return Ok(format!(
            "Deleted {} (it was deleted in version {})",
            primitive.label(),
            version.version
        ));
    }
    let tags = version.tags.clone();
    let label = format!(
        "Revert {} to version {}",
        primitive.label(),
        version.version
    );
    match (primitive, &version.geometry) {
        (PrimitiveRef::Node(id), HistoryGeometry::Node { lat, lon }) => {
            if editor.data.node(id).is_none() {
                return Err(format!("node {id} is not in the data"));
            }
            let (lat, lon) = (*lat, *lon);
            editor.apply_undoable(label, move |data| {
                if let Some(node) = data.node_mut(id) {
                    node.lat = lat;
                    node.lon = lon;
                    node.tags = tags;
                    node.deleted = false;
                    node.modified = true;
                }
            });
        }
        (PrimitiveRef::Way(id), HistoryGeometry::Way(nodes)) => {
            if editor.data.way(id).is_none() {
                return Err(format!("way {id} is not in the data"));
            }
            let missing: Vec<i64> = nodes
                .iter()
                .copied()
                .filter(|node| editor.data.node(*node).is_none_or(|node| node.deleted))
                .collect();
            if !missing.is_empty() {
                return Err(format!(
                    "version {} uses node(s) not in the data: {}",
                    version.version,
                    join_ids(&missing)
                ));
            }
            let nodes = nodes.clone();
            editor.apply_undoable(label, move |data| {
                if let Some(way) = data.way_mut(id) {
                    way.nodes = nodes;
                    way.tags = tags;
                    way.deleted = false;
                    way.modified = true;
                }
            });
        }
        (PrimitiveRef::Relation(id), HistoryGeometry::Relation(members)) => {
            if editor.data.relation(id).is_none() {
                return Err(format!("relation {id} is not in the data"));
            }
            let missing: Vec<String> = members
                .iter()
                .filter(|member| match member.kind.as_str() {
                    "way" => editor.data.way(member.id).is_none(),
                    "relation" => editor.data.relation(member.id).is_none(),
                    _ => editor.data.node(member.id).is_none(),
                })
                .map(|member| format!("{} {}", member.kind, member.id))
                .collect();
            if !missing.is_empty() {
                return Err(format!(
                    "version {} uses member(s) not in the data: {}",
                    version.version,
                    missing.join(", ")
                ));
            }
            let members = members.clone();
            editor.apply_undoable(label, move |data| {
                if let Some(relation) = data.relation_mut(id) {
                    relation.members = members;
                    relation.tags = tags;
                    relation.deleted = false;
                    relation.modified = true;
                }
            });
        }
        _ => {
            return Err(
                "the history version has no geometry for this primitive".to_owned(),
            );
        }
    }
    Ok(format!(
        "Reverted {} to version {}",
        primitive.label(),
        version.version
    ))
}

/// Restores the tags `keys` of one history version onto the primitive as one
/// undoable command. Keys the version does not contain are skipped, and every
/// other tag on the primitive is left alone.
pub fn restore_tags(
    editor: &mut Editor,
    primitive: PrimitiveRef,
    version: &HistoryVersion,
    keys: &[String],
) -> Result<String, String> {
    if !version.visible {
        return Err(format!(
            "Version {} is deleted; there are no tags to restore",
            version.version
        ));
    }
    if !crate::osm::is_live(&editor.data, primitive) {
        return Err(format!("{} is not in the data", primitive.label()));
    }
    let restored: Vec<(String, String)> = keys
        .iter()
        .filter_map(|key| {
            version
                .tags
                .get(key)
                .map(|value| (key.clone(), value.to_owned()))
        })
        .collect();
    if restored.is_empty() {
        return Err(
            "Select at least one tag row that exists in the chosen version".to_owned(),
        );
    }
    let count = restored.len();
    let label = format!("Restore {count} tag(s) of {}", primitive.label());
    editor.apply_undoable(label, move |data| {
        let target = match primitive {
            PrimitiveRef::Node(id) => data
                .node_mut(id)
                .filter(|node| !node.deleted)
                .map(|node| (&mut node.tags, &mut node.modified)),
            PrimitiveRef::Way(id) => data
                .way_mut(id)
                .filter(|way| !way.deleted)
                .map(|way| (&mut way.tags, &mut way.modified)),
            PrimitiveRef::Relation(id) => data
                .relation_mut(id)
                .filter(|relation| !relation.deleted)
                .map(|relation| (&mut relation.tags, &mut relation.modified)),
        };
        if let Some((tags, modified)) = target {
            for (key, value) in restored {
                tags.put(key, value);
            }
            *modified = true;
        }
    });
    Ok(format!("Restored {count} tag(s) on {}", primitive.label()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rosm_core::api::gui::PrimitiveKind;
    use rosm_core::model::Tags;

    fn version(
        kind: PrimitiveKind,
        id: i64,
        number: u32,
        tags: &[(&str, &str)],
        geometry: HistoryGeometry,
    ) -> HistoryVersion {
        let mut tag_map = Tags::new();
        for (key, value) in tags {
            tag_map.put(*key, *value);
        }
        HistoryVersion {
            kind,
            id,
            version: number,
            visible: true,
            timestamp: None,
            user: None,
            uid: None,
            changeset: None,
            tags: tag_map,
            geometry,
        }
    }

    fn editor() -> Editor {
        Editor::from_data(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1.0' lon='2.0'><tag k='name' v='new'/></node>
              <node id='2' lat='3.0' lon='4.0'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way>
              <relation id='20'><member type='way' ref='10' role='outer'/><tag k='type' v='multipolygon'/></relation>
            </osm>"#,
        ))
    }

    #[test]
    fn tag_diff_lists_both_sides() {
        let mut browser = HistoryBrowser::default();
        browser.open_for(PrimitiveRef::Node(1));
        browser.set_versions(vec![
            version(
                PrimitiveKind::Node,
                1,
                1,
                &[("name", "old"), ("amenity", "cafe")],
                HistoryGeometry::Node { lat: 1.0, lon: 2.0 },
            ),
            version(
                PrimitiveKind::Node,
                1,
                2,
                &[("name", "new")],
                HistoryGeometry::Node { lat: 1.5, lon: 2.5 },
            ),
        ]);
        assert_eq!(browser.selected, Some(1));
        assert_eq!(browser.effective_reference(), Some(0));
        let diff = browser.tag_diff();
        assert_eq!(diff.len(), 2);
        assert_eq!(diff[0].key, "amenity");
        assert!(diff[0].changed());
        assert_eq!(diff[0].reference.as_deref(), Some("cafe"));
        assert_eq!(diff[0].selected, None);
        assert_eq!(diff[1].key, "name");
        assert_eq!(diff[1].reference.as_deref(), Some("old"));
        assert_eq!(diff[1].selected.as_deref(), Some("new"));
        assert!(browser.geometry_summary(1).contains("1.5000000"));
    }

    #[test]
    fn reverting_a_node_restores_tags_and_position_undoably() {
        let mut editor = editor();
        let old = version(
            PrimitiveKind::Node,
            1,
            1,
            &[("name", "old")],
            HistoryGeometry::Node { lat: 5.0, lon: 6.0 },
        );
        let status = revert_to_version(&mut editor, PrimitiveRef::Node(1), &old).unwrap();
        assert!(status.contains("version 1"));
        let node = editor.data.node(1).unwrap();
        assert_eq!(node.tags.get("name"), Some("old"));
        assert_eq!((node.lat, node.lon), (5.0, 6.0));
        assert!(node.modified);
        editor.undo();
        let node = editor.data.node(1).unwrap();
        assert_eq!(node.tags.get("name"), Some("new"));
        assert_eq!((node.lat, node.lon), (1.0, 2.0));
    }

    #[test]
    fn reverting_a_way_refuses_missing_nodes() {
        let mut editor = editor();
        let old = version(
            PrimitiveKind::Way,
            10,
            2,
            &[],
            HistoryGeometry::Way(vec![1, 99]),
        );
        let error = revert_to_version(&mut editor, PrimitiveRef::Way(10), &old).unwrap_err();
        assert!(error.contains("99"), "{error}");
        assert!(!editor.can_undo());

        let old = version(
            PrimitiveKind::Way,
            10,
            2,
            &[("highway", "track")],
            HistoryGeometry::Way(vec![2, 1]),
        );
        revert_to_version(&mut editor, PrimitiveRef::Way(10), &old).unwrap();
        let way = editor.data.way(10).unwrap();
        assert_eq!(way.nodes, vec![2, 1]);
        assert_eq!(way.tags.get("highway"), Some("track"));
    }

    #[test]
    fn reverting_a_relation_restores_members_and_roles() {
        let mut editor = editor();
        let old = version(
            PrimitiveKind::Relation,
            20,
            1,
            &[("type", "route")],
            HistoryGeometry::Relation(vec![rosm_core::model::Member {
                kind: "node".to_owned(),
                id: 2,
                role: "stop".to_owned(),
            }]),
        );
        revert_to_version(&mut editor, PrimitiveRef::Relation(20), &old).unwrap();
        let relation = editor.data.relation(20).unwrap();
        assert_eq!(relation.members.len(), 1);
        assert_eq!(relation.members[0].role, "stop");
        assert_eq!(relation.tags.get("type"), Some("route"));
    }

    #[test]
    fn reverting_a_deleted_version_deletes_the_primitive() {
        let mut editor = editor();
        let mut deleted = version(
            PrimitiveKind::Node,
            2,
            3,
            &[],
            HistoryGeometry::None,
        );
        deleted.visible = false;
        revert_to_version(&mut editor, PrimitiveRef::Node(2), &deleted).unwrap();
        assert!(editor.data.node(2).unwrap().deleted);
        editor.undo();
        assert!(!editor.data.node(2).unwrap().deleted);
    }

    #[test]
    fn restoring_one_tag_leaves_the_others_alone_and_undoes_in_one_step() {
        let mut editor = editor();
        let old = version(
            PrimitiveKind::Node,
            1,
            1,
            &[("name", "old"), ("amenity", "cafe")],
            HistoryGeometry::Node { lat: 1.0, lon: 2.0 },
        );
        let status =
            restore_tags(&mut editor, PrimitiveRef::Node(1), &old, &["name".to_owned()])
                .unwrap();
        assert!(status.contains("1 tag"), "{status}");
        let node = editor.data.node(1).unwrap();
        assert_eq!(node.tags.get("name"), Some("old"));
        assert_eq!(node.tags.get("amenity"), None, "an unticked tag is not copied");
        assert!(node.modified);
        // One undo step puts the previous name back.
        editor.undo();
        let node = editor.data.node(1).unwrap();
        assert_eq!(node.tags.get("name"), Some("new"));
        assert_eq!(node.tags.get("amenity"), None);
    }

    #[test]
    fn restoring_several_rows_applies_exactly_those_tags_in_one_step() {
        let mut editor = editor();
        let old = version(
            PrimitiveKind::Way,
            10,
            1,
            &[
                ("highway", "track"),
                ("surface", "asphalt"),
                ("name", "Old path"),
            ],
            HistoryGeometry::Way(vec![1, 2]),
        );
        let keys = ["highway".to_owned(), "surface".to_owned()];
        let status = restore_tags(&mut editor, PrimitiveRef::Way(10), &old, &keys).unwrap();
        assert!(status.contains("2 tag"), "{status}");
        let way = editor.data.way(10).unwrap();
        assert_eq!(way.tags.get("highway"), Some("track"));
        assert_eq!(way.tags.get("surface"), Some("asphalt"));
        assert_eq!(way.tags.get("name"), None, "an unticked tag is not copied");
        assert_eq!(way.nodes, vec![1, 2], "geometry is left alone");
        // Both rows revert together.
        editor.undo();
        let way = editor.data.way(10).unwrap();
        assert_eq!(way.tags.get("highway"), Some("path"));
        assert_eq!(way.tags.get("surface"), None);
    }
}
