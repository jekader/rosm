//! Tag editor state for the inspector.
//!
//! The editor keeps one draft row per tag. A row is committed to the core only
//! when it is finished (Enter or focus lost) or removed explicitly, so typing a
//! value never creates one undo entry per keystroke.

use crate::osm::{DataSet, PrimitiveRef, Tags};

/// One primitive-level change to apply through `rosm_core::Editor`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TagOp {
    Set { key: String, value: String },
    Remove { key: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagEdit {
    pub primitive: PrimitiveRef,
    pub ops: Vec<TagOp>,
}

#[derive(Clone, Debug)]
pub struct TagRow {
    pub key: String,
    pub value: String,
    pub original_key: Option<String>,
    pub original_value: Option<String>,
}

/// One tag change applied to several primitives at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiTagEdit {
    pub primitives: Vec<PrimitiveRef>,
    pub key: String,
    /// `None` removes the key.
    pub value: Option<String>,
}

/// One row of the multi-selection tag table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiTagRow {
    pub key: String,
    /// Draft value; prefilled only when every primitive has the same value.
    pub value: String,
    /// The value shared by every primitive, if any.
    pub common: Option<String>,
    /// How many selected primitives carry the key.
    pub present: usize,
}

/// Tag table for a multi-primitive selection: the union of all keys, with the
/// intersection shown as a common value (JOSM's PropertiesDialog for several
/// primitives).
#[derive(Debug, Default)]
pub struct MultiTagEditor {
    pub targets: Vec<PrimitiveRef>,
    pub rows: Vec<MultiTagRow>,
    pub new_key: String,
    pub new_value: String,
    /// The column clicked in the table header and its direction.
    pub sort: Option<(TagField, bool)>,
}

impl MultiTagEditor {
    pub fn total(&self) -> usize {
        self.targets.len()
    }

    /// Rebuilds the rows from the selection.
    pub fn reload(&mut self, data: &DataSet, selection: &[PrimitiveRef]) {
        self.targets = selection.to_vec();
        self.rows.clear();
        self.new_key.clear();
        self.new_value.clear();
        let maps: Vec<&Tags> = selection
            .iter()
            .filter_map(|primitive| crate::osm::tags_of(data, *primitive))
            .collect();
        let mut keys: Vec<String> = Vec::new();
        for tags in &maps {
            for (key, _) in tags.iter() {
                if !keys.iter().any(|item| item == key) {
                    keys.push(key.to_owned());
                }
            }
        }
        for key in keys {
            let values: Vec<&str> = maps
                .iter()
                .filter_map(|tags| tags.get(&key))
                .collect();
            let present = values.len();
            let common = values
                .first()
                .filter(|_| present == maps.len())
                .and_then(|first| values.iter().all(|value| value == first).then(|| (*first).to_owned()));
            self.rows.push(MultiTagRow {
                key,
                value: common.clone().unwrap_or_default(),
                common,
                present,
            });
        }
        self.apply_sort();
    }

    /// Sorts by a table column, toggling the direction when it is already the
    /// sorted one (a click on the `Tag` or `Value` header).
    pub fn sort_by(&mut self, field: TagField) {
        let ascending = match self.sort {
            Some((current, ascending)) if current == field => !ascending,
            _ => true,
        };
        self.sort = Some((field, ascending));
        self.apply_sort();
    }

    fn apply_sort(&mut self) {
        let Some((field, ascending)) = self.sort else {
            return;
        };
        self.rows.sort_by(|left, right| {
            let order = match field {
                TagField::Key => left.key.cmp(&right.key),
                TagField::Value => left.value.cmp(&right.value),
            };
            let order = if ascending { order } else { order.reverse() };
            order.then_with(|| left.key.cmp(&right.key))
        });
    }

    /// Reloads only when the selection changed.
    pub fn ensure(&mut self, data: &DataSet, selection: &[PrimitiveRef]) {
        if self.targets != selection {
            self.reload(data, selection);
        }
    }

    /// The change of one row, when its draft differs from the common value.
    pub fn commit_row(&mut self, index: usize) -> Option<MultiTagEdit> {
        let row = self.rows.get(index)?;
        let key = row.key.clone();
        let draft = row.value.clone();
        if row.common.as_deref() == Some(draft.as_str()) {
            return None;
        }
        let value = if draft.is_empty() { None } else { Some(draft) };
        Some(MultiTagEdit {
            primitives: self.targets.clone(),
            key,
            value,
        })
    }

    /// Adds the new key/value to every selected primitive.
    pub fn add_new(&mut self) -> Option<MultiTagEdit> {
        let key = self.new_key.trim().to_owned();
        if key.is_empty() {
            return None;
        }
        let value = if self.new_value.is_empty() {
            None
        } else {
            Some(self.new_value.clone())
        };
        Some(MultiTagEdit {
            primitives: self.targets.clone(),
            key,
            value,
        })
    }

    /// Adds the new row and clears the draft so the next tag starts empty.
    pub fn take_new(&mut self) -> Option<MultiTagEdit> {
        let edit = self.add_new()?;
        self.new_key.clear();
        self.new_value.clear();
        Some(edit)
    }
}

/// Draft rows for the currently selected primitive.
#[derive(Debug, Default)]
pub struct TagEditor {
    pub target: Option<PrimitiveRef>,
    pub rows: Vec<TagRow>,
    pub new_key: String,
    pub new_value: String,
    /// The column clicked in the table header and its direction.
    pub sort: Option<(TagField, bool)>,
}

/// Which field of a tag row is focused, for the suggestion list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagField {
    Key,
    Value,
}

/// Recently used tags plus the key/value completion offered while editing.
///
/// Completion sources, in priority order: the recent tags, then every tag of
/// the current data set (keys, or the values of the edited key). The list is
/// prefix-filtered and capped, like JOSM's `TagEditHelper` popup.
#[derive(Clone, Debug, Default)]
pub struct TagSuggestions {
    /// Most recently used first, capped at [`Self::MAX_RECENT`].
    pub recent: Vec<(String, String)>,
}

impl TagSuggestions {
    pub const MAX_RECENT: usize = 24;
    pub const MAX_CANDIDATES: usize = 8;

    /// Remembers one key/value pair (moving it to the front).
    pub fn record(&mut self, key: &str, value: &str) {
        if key.trim().is_empty() || value.is_empty() {
            return;
        }
        let entry = (key.to_owned(), value.to_owned());
        self.recent.retain(|item| *item != entry);
        self.recent.insert(0, entry);
        self.recent.truncate(Self::MAX_RECENT);
    }

    /// Remembers every set tag of a committed edit.
    pub fn record_edit(&mut self, edit: &TagEdit) {
        for op in &edit.ops {
            if let TagOp::Set { key, value } = op {
                self.record(key, value);
            }
        }
    }

    /// Every distinct key of the data set, sorted.
    pub fn data_keys(data: &DataSet) -> Vec<String> {
        let mut keys: Vec<String> = Vec::new();
        for (key, _) in data_tag_pairs(data) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys.sort();
        keys
    }

    /// Completion for a key field: recent keys first, then the data keys,
    /// matching `prefix` case-insensitively.
    pub fn key_candidates(&self, prefix: &str, data_keys: &[String]) -> Vec<String> {
        let mut source: Vec<String> = self.recent.iter().map(|(key, _)| key.clone()).collect();
        source.extend(data_keys.iter().cloned());
        filtered(source, prefix, Self::MAX_CANDIDATES)
    }

    /// Completion for a value field: recent values of that key first, then
    /// the data values of the key.
    pub fn value_candidates(
        &self,
        key: &str,
        prefix: &str,
        data_values: &[String],
    ) -> Vec<String> {
        let mut source: Vec<String> = self
            .recent
            .iter()
            .filter(|(recent_key, _)| recent_key == key)
            .map(|(_, value)| value.clone())
            .collect();
        source.extend(data_values.iter().cloned());
        filtered(source, prefix, Self::MAX_CANDIDATES)
    }
}

/// Every key/value pair of the live primitives, in data order.
pub fn data_tag_pairs(data: &DataSet) -> Vec<(String, String)> {
    all_tags(data)
        .flat_map(|tags| tags.iter())
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

/// Keeps the source order, drops duplicates, keeps prefix matches, caps.
fn filtered(source: Vec<String>, prefix: &str, cap: usize) -> Vec<String> {
    let prefix = prefix.trim().to_ascii_lowercase();
    let mut result: Vec<String> = Vec::new();
    for item in source {
        if item.eq_ignore_ascii_case(prefix.as_str()) {
            continue;
        }
        if !prefix.is_empty() && !item.to_ascii_lowercase().starts_with(&prefix) {
            continue;
        }
        if result.iter().any(|kept| kept == &item) {
            continue;
        }
        result.push(item);
        if result.len() == cap {
            break;
        }
    }
    result
}

/// Every tag map in the data set (live primitives only).
fn all_tags(data: &DataSet) -> impl Iterator<Item = &Tags> {
    data.nodes
        .values()
        .filter(|node| !node.deleted)
        .map(|node| &node.tags)
        .chain(
            data.ways
                .values()
                .filter(|way| !way.deleted)
                .map(|way| &way.tags),
        )
        .chain(
            data.relations
                .values()
                .filter(|relation| !relation.deleted)
                .map(|relation| &relation.tags),
        )
}

impl TagEditor {
    /// Reloads the rows from the tags of `target`.
    pub fn reload(&mut self, target: Option<PrimitiveRef>, tags: Option<&Tags>) {
        self.target = target;
        self.rows.clear();
        self.new_key.clear();
        self.new_value.clear();
        let Some(tags) = tags else {
            return;
        };
        for (key, value) in tags.iter() {
            self.rows.push(TagRow {
                key: key.to_owned(),
                value: value.to_owned(),
                original_key: Some(key.to_owned()),
                original_value: Some(value.to_owned()),
            });
        }
        self.apply_sort();
    }

    /// Sorts by a table column, toggling the direction when it is already the
    /// sorted one (a click on the `Tag` or `Value` header).
    pub fn sort_by(&mut self, field: TagField) {
        let ascending = match self.sort {
            Some((current, ascending)) if current == field => !ascending,
            _ => true,
        };
        self.sort = Some((field, ascending));
        self.apply_sort();
    }

    fn apply_sort(&mut self) {
        let Some((field, ascending)) = self.sort else {
            return;
        };
        self.rows.sort_by(|left, right| {
            let order = match field {
                TagField::Key => left.key.cmp(&right.key),
                TagField::Value => left.value.cmp(&right.value),
            };
            let order = if ascending { order } else { order.reverse() };
            order.then_with(|| left.key.cmp(&right.key))
        });
    }

    /// Reloads only when the inspector moved to another primitive.
    pub fn ensure(&mut self, target: Option<PrimitiveRef>, tags: Option<&Tags>) {
        if self.target != target {
            self.reload(target, tags);
        }
    }

    /// Turns an edited row into a core edit, or `None` when it did not change.
    pub fn commit_row(&mut self, index: usize) -> Option<TagEdit> {
        let target = self.target?;
        let row = self.rows.get(index)?;
        let key = row.key.trim().to_owned();
        if key.is_empty() {
            return None;
        }
        let value = row.value.clone();
        let unchanged = row.original_key.as_deref() == Some(key.as_str())
            && row.original_value.as_deref() == Some(value.as_str());
        if unchanged {
            return None;
        }

        let mut ops = Vec::new();
        if let Some(original) = &row.original_key {
            if *original != key {
                ops.push(TagOp::Remove {
                    key: original.clone(),
                });
            }
        }
        if value.is_empty() {
            // An empty value removes the tag, like JOSM's tag table.
            if row.original_key.is_some() {
                ops.push(TagOp::Remove { key });
            }
        } else {
            ops.push(TagOp::Set { key, value });
        }
        if ops.is_empty() {
            return None;
        }
        Some(TagEdit {
            primitive: target,
            ops,
        })
    }

    /// Adds the new key/value row, if the key is not blank.
    pub fn add_new(&mut self) -> Option<TagEdit> {
        let target = self.target?;
        let key = self.new_key.trim().to_owned();
        if key.is_empty() {
            return None;
        }
        let value = self.new_value.clone();
        let ops = if value.is_empty() {
            vec![TagOp::Remove { key }]
        } else {
            vec![TagOp::Set { key, value }]
        };
        Some(TagEdit {
            primitive: target,
            ops,
        })
    }

    /// Adds the new row and clears the draft so Enter leaves an empty row for
    /// the next tag.
    pub fn take_new(&mut self) -> Option<TagEdit> {
        let edit = self.add_new()?;
        self.new_key.clear();
        self.new_value.clear();
        Some(edit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(entries: &[(&str, &str)]) -> Tags {
        let mut tags = Tags::new();
        for (key, value) in entries {
            tags.put(*key, *value);
        }
        tags
    }

    #[test]
    fn reload_shows_tags_in_order() {
        let mut editor = TagEditor::default();
        editor.reload(
            Some(PrimitiveRef::Way(1)),
            Some(&tags(&[("name", "A"), ("highway", "path")])),
        );
        assert_eq!(editor.target, Some(PrimitiveRef::Way(1)));
        assert_eq!(editor.rows.len(), 2);
        assert_eq!(editor.rows[0].key, "name");
        assert_eq!(editor.rows[1].value, "path");
    }

    #[test]
    fn the_header_sorts_by_key_and_value_in_both_directions() {
        let mut editor = TagEditor::default();
        editor.reload(
            Some(PrimitiveRef::Way(1)),
            Some(&tags(&[("name", "Zoo"), ("highway", "path"), ("amenity", "bench")])),
        );
        editor.sort_by(TagField::Key);
        assert_eq!(
            editor.rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>(),
            vec!["amenity", "highway", "name"]
        );
        editor.sort_by(TagField::Key);
        assert_eq!(
            editor.rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>(),
            vec!["name", "highway", "amenity"]
        );
        editor.sort_by(TagField::Value);
        assert_eq!(
            editor.rows.iter().map(|row| row.value.as_str()).collect::<Vec<_>>(),
            vec!["Zoo", "bench", "path"]
        );
        editor.sort_by(TagField::Value);
        assert_eq!(
            editor.rows.iter().map(|row| row.value.as_str()).collect::<Vec<_>>(),
            vec!["path", "bench", "Zoo"]
        );

        // A reload keeps the chosen order (undo and edits reload the rows).
        editor.sort_by(TagField::Key);
        editor.reload(
            Some(PrimitiveRef::Way(1)),
            Some(&tags(&[("name", "Zoo"), ("highway", "path")])),
        );
        assert_eq!(
            editor.rows.iter().map(|row| row.key.as_str()).collect::<Vec<_>>(),
            vec!["highway", "name"]
        );
    }

    #[test]
    fn unchanged_rows_produce_no_edit() {
        let mut editor = TagEditor::default();
        editor.reload(Some(PrimitiveRef::Node(1)), Some(&tags(&[("name", "A")])));
        assert_eq!(editor.commit_row(0), None);
    }

    #[test]
    fn changing_a_value_produces_one_set() {
        let mut editor = TagEditor::default();
        editor.reload(Some(PrimitiveRef::Node(1)), Some(&tags(&[("name", "A")])));
        editor.rows[0].value = "B".to_owned();
        assert_eq!(
            editor.commit_row(0),
            Some(TagEdit {
                primitive: PrimitiveRef::Node(1),
                ops: vec![TagOp::Set {
                    key: "name".to_owned(),
                    value: "B".to_owned()
                }]
            })
        );
    }

    #[test]
    fn renaming_a_key_removes_the_old_one_first() {
        let mut editor = TagEditor::default();
        editor.reload(Some(PrimitiveRef::Node(1)), Some(&tags(&[("name", "A")])));
        editor.rows[0].key = "ref".to_owned();
        assert_eq!(
            editor.commit_row(0).unwrap().ops,
            vec![
                TagOp::Remove {
                    key: "name".to_owned()
                },
                TagOp::Set {
                    key: "ref".to_owned(),
                    value: "A".to_owned()
                }
            ]
        );
    }

    #[test]
    fn clearing_a_value_removes_the_tag() {
        let mut editor = TagEditor::default();
        editor.reload(Some(PrimitiveRef::Node(1)), Some(&tags(&[("name", "A")])));
        editor.rows[0].value.clear();
        assert_eq!(
            editor.commit_row(0).unwrap().ops,
            vec![TagOp::Remove {
                key: "name".to_owned()
            }]
        );
    }

    #[test]
    fn adding_a_new_tag_needs_a_key() {
        let mut editor = TagEditor::default();
        editor.reload(Some(PrimitiveRef::Way(3)), Some(&Tags::new()));
        assert_eq!(editor.add_new(), None);
        editor.new_key = " highway ".to_owned();
        editor.new_value = "residential".to_owned();
        assert_eq!(
            editor.add_new().unwrap().ops,
            vec![TagOp::Set {
                key: "highway".to_owned(),
                value: "residential".to_owned()
            }]
        );
    }

    #[test]
    fn taking_a_new_tag_clears_the_draft_row_for_the_next_one() {
        let mut editor = TagEditor::default();
        editor.reload(Some(PrimitiveRef::Way(3)), Some(&Tags::new()));
        editor.new_key = "highway".to_owned();
        editor.new_value = "residential".to_owned();
        assert!(editor.take_new().is_some());
        assert!(editor.new_key.is_empty());
        assert!(editor.new_value.is_empty());
        assert_eq!(editor.take_new(), None, "an empty row adds nothing");
    }

    #[test]
    fn ensure_only_reloads_when_the_target_changes() {
        let mut editor = TagEditor::default();
        editor.reload(Some(PrimitiveRef::Node(1)), Some(&tags(&[("name", "A")])));
        editor.rows[0].value = "typing".to_owned();
        editor.ensure(Some(PrimitiveRef::Node(1)), Some(&tags(&[("name", "Z")])));
        assert_eq!(editor.rows[0].value, "typing");
        editor.ensure(Some(PrimitiveRef::Node(2)), Some(&tags(&[("name", "Z")])));
        assert_eq!(editor.rows[0].value, "Z");
    }

    fn data() -> DataSet {
        rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='2'><tag k='highway' v='crossing'/><tag k='name' v='A'/></node>
              <node id='2' lat='3' lon='4'><tag k='amenity' v='bench'/></node>
              <way id='10'><nd ref='1'/><nd ref='2'/><tag k='highway' v='residential'/><tag k='name' v='A'/></way>
            </osm>"#,
        )
    }

    #[test]
    fn recent_tags_are_deduplicated_and_capped() {
        let mut suggestions = TagSuggestions::default();
        suggestions.record("highway", "residential");
        suggestions.record("name", "A");
        suggestions.record("highway", "residential");
        assert_eq!(
            suggestions.recent,
            vec![
                ("highway".to_owned(), "residential".to_owned()),
                ("name".to_owned(), "A".to_owned())
            ]
        );
        for index in 0..40 {
            suggestions.record(&format!("k{index}"), "v");
        }
        assert_eq!(suggestions.recent.len(), TagSuggestions::MAX_RECENT);
        suggestions.record("empty", "");
        assert_eq!(suggestions.recent.len(), TagSuggestions::MAX_RECENT);
    }

    #[test]
    fn key_and_value_completion_merge_recent_and_data() {
        let data = data();
        let mut suggestions = TagSuggestions::default();
        suggestions.record("surface", "gravel");

        let data_keys = TagSuggestions::data_keys(&data);
        let keys = suggestions.key_candidates("", &data_keys);
        assert_eq!(keys.first().map(String::as_str), Some("surface"));
        assert!(keys.contains(&"highway".to_owned()));
        assert!(keys.contains(&"amenity".to_owned()));

        let h_keys = suggestions.key_candidates("H", &data_keys);
        assert_eq!(h_keys, vec!["highway".to_owned()]);

        let highway_values: Vec<String> = data_tag_pairs(&data)
            .into_iter()
            .filter(|(key, _)| key == "highway")
            .map(|(_, value)| value)
            .collect();
        let highway_values = suggestions.value_candidates("highway", "", &highway_values);
        assert_eq!(
            highway_values,
            vec!["crossing".to_owned(), "residential".to_owned()]
        );
        assert_eq!(
            suggestions.value_candidates("highway", "res", &highway_values_source(&data)),
            vec!["residential".to_owned()]
        );

        // An exact match is not offered again.
        assert!(!suggestions
            .value_candidates("highway", "crossing", &highway_values_source(&data))
            .contains(&"crossing".to_owned()));
    }

    fn highway_values_source(data: &DataSet) -> Vec<String> {
        data_tag_pairs(data)
            .into_iter()
            .filter(|(key, _)| key == "highway")
            .map(|(_, value)| value)
            .collect()
    }

    #[test]
    fn multi_editor_shows_the_union_and_the_intersection() {
        let data = data();
        let selection = [PrimitiveRef::Node(1), PrimitiveRef::Way(10)];
        let mut editor = MultiTagEditor::default();
        editor.reload(&data, &selection);
        assert_eq!(editor.total(), 2);
        let keys: Vec<&str> = editor.rows.iter().map(|row| row.key.as_str()).collect();
        assert_eq!(keys, vec!["highway", "name"]);
        let highway = &editor.rows[0];
        assert_eq!(highway.present, 2);
        assert_eq!(highway.common, None, "crossing vs residential");
        assert_eq!(highway.value, "");
        let name = &editor.rows[1];
        assert_eq!(name.present, 2);
        assert_eq!(name.common.as_deref(), Some("A"));
        assert_eq!(name.value, "A");
    }

    #[test]
    fn multi_editor_commits_only_changes() {
        let data = data();
        let selection = [PrimitiveRef::Node(1), PrimitiveRef::Way(10)];
        let mut editor = MultiTagEditor::default();
        editor.reload(&data, &selection);
        assert_eq!(editor.commit_row(1), None, "unchanged common value");

        editor.rows[0].value = "service".to_owned();
        let edit = editor.commit_row(0).unwrap();
        assert_eq!(edit.key, "highway");
        assert_eq!(edit.value.as_deref(), Some("service"));
        assert_eq!(edit.primitives, selection);

        editor.new_key = " surface ".to_owned();
        editor.new_value = "gravel".to_owned();
        let added = editor.add_new().unwrap();
        assert_eq!(added.key, "surface");
        assert_eq!(added.value.as_deref(), Some("gravel"));
        editor.new_key.clear();
        assert_eq!(editor.add_new(), None);
    }

    #[test]
    fn multi_editor_ensure_tracks_the_selection() {
        let data = data();
        let mut editor = MultiTagEditor::default();
        editor.ensure(&data, &[PrimitiveRef::Node(1)]);
        assert_eq!(editor.rows.len(), 2);
        editor.rows[0].value = "typing".to_owned();
        editor.ensure(&data, &[PrimitiveRef::Node(1)]);
        assert_eq!(editor.rows[0].value, "typing");
        editor.ensure(&data, &[PrimitiveRef::Node(2)]);
        assert_eq!(editor.rows.len(), 1);
        assert_eq!(editor.rows[0].key, "amenity");
    }

    #[test]
    fn recording_an_edit_keeps_only_set_tags() {        let mut suggestions = TagSuggestions::default();
        suggestions.record_edit(&TagEdit {
            primitive: PrimitiveRef::Node(1),
            ops: vec![
                TagOp::Set {
                    key: "highway".to_owned(),
                    value: "path".to_owned(),
                },
                TagOp::Remove {
                    key: "name".to_owned(),
                },
            ],
        });
        assert_eq!(
            suggestions.recent,
            vec![("highway".to_owned(), "path".to_owned())]
        );
    }
}
