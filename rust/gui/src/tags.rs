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

    /// The text of one field: the key it belongs to and the edited text.
    /// `row == rows.len()` is the new-tag row; an existing row's key is a
    /// label, so only its value is editable.
    pub fn field_text(&self, row: usize, field: TagField) -> (String, String) {
        match (self.rows.get(row), field) {
            (Some(row), TagField::Key) => (String::new(), row.key.clone()),
            (Some(row), TagField::Value) => (row.key.clone(), row.value.clone()),
            (None, TagField::Key) => (String::new(), self.new_key.clone()),
            (None, TagField::Value) => (self.new_key.clone(), self.new_value.clone()),
        }
    }

    /// Replaces the text of one editable field. Existing rows only edit their
    /// value; the new row edits its key and value.
    pub fn set_field(&mut self, row: usize, field: TagField, text: String) {
        match (self.rows.get_mut(row), field) {
            (Some(row), TagField::Value) => row.value = text,
            (Some(_), TagField::Key) => {}
            (None, TagField::Key) => self.new_key = text,
            (None, TagField::Value) => self.new_value = text,
        }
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

/// The open completion list of one tag field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagPopup {
    /// Stable id of the editor field ("tags:3:value", "multi:new:key"...).
    pub target: String,
    pub field: TagField,
    /// Ranked candidates for the current text.
    pub candidates: Vec<String>,
    /// The highlighted candidate, moved by Up/Down.
    pub selected: usize,
}

impl TagPopup {
    pub fn selected_candidate(&self) -> Option<&str> {
        self.candidates.get(self.selected).map(String::as_str)
    }
}

/// Preset keys and per-key values, extracted once per catalogue.
#[derive(Clone, Debug)]
struct PresetCache {
    stamp: (usize, usize),
    keys: Vec<String>,
    values: std::collections::HashMap<String, Vec<String>>,
}

/// Recently used tags plus the key/value completion offered while editing.
///
/// Completion sources, per match class (prefix before substring), in priority
/// order: the recent tags, then the active layer's tag index, then the preset
/// catalogue. Within one source the highest count comes first; the list is
/// capped at [`Self::MAX_CANDIDATES`], like JOSM's `TagEditHelper` popup.
#[derive(Clone, Debug)]
pub struct TagSuggestions {
    /// Most recently used first, capped at [`Self::MAX_RECENT`].
    pub recent: Vec<(String, String)>,
    /// Preferences → Display: offer completions at all.
    pub enabled: bool,
    /// The open popup, if any.
    pub popup: Option<TagPopup>,
    /// A (target, text) pair whose popup was just accepted or closed; it does
    /// not reopen until the text changes.
    pub suppressed: Option<(String, String)>,
    preset_cache: Option<PresetCache>,
}

impl Default for TagSuggestions {
    fn default() -> Self {
        Self {
            recent: Vec::new(),
            enabled: true,
            popup: None,
            suppressed: None,
            preset_cache: None,
        }
    }
}

impl TagSuggestions {
    pub const MAX_RECENT: usize = 24;
    pub const MAX_CANDIDATES: usize = 10;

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

    /// Extracts the preset catalogue's keys and values, once per catalogue.
    pub fn ensure_presets(&mut self, catalog: &rosm_core::preset::PresetCatalog) {
        let stamp = (catalog.items.len(), catalog.items.as_ptr() as usize);
        if self.preset_cache.as_ref().is_some_and(|cache| cache.stamp == stamp) {
            return;
        }
        let mut keys: Vec<String> = Vec::new();
        let mut values: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for item in &catalog.items {
            for (key, value) in &item.fixed_tags {
                push_unique(&mut keys, key);
                push_unique(values.entry(key.clone()).or_default(), value);
            }
            for field in &item.fields {
                if field.key.is_empty() {
                    continue;
                }
                push_unique(&mut keys, &field.key);
                let list = values.entry(field.key.clone()).or_default();
                for value in field.values() {
                    push_unique(list, &value);
                }
            }
        }
        keys.sort();
        for list in values.values_mut() {
            list.sort();
        }
        self.preset_cache = Some(PresetCache {
            stamp,
            keys,
            values,
        });
    }

    /// The preset catalogue's keys, after [`Self::ensure_presets`].
    pub fn preset_keys(&self) -> &[String] {
        self.preset_cache
            .as_ref()
            .map(|cache| cache.keys.as_slice())
            .unwrap_or(&[])
    }

    /// The preset catalogue's values for `key`, after [`Self::ensure_presets`].
    pub fn preset_values(&self, key: &str) -> &[String] {
        self.preset_cache
            .as_ref()
            .and_then(|cache| cache.values.get(key))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Completion for a key field from the recents, the data index and the
    /// preset keys, matching `prefix` case-insensitively.
    pub fn key_candidates(&self, prefix: &str, data: &[(String, u64)]) -> Vec<String> {
        if !self.enabled {
            return Vec::new();
        }
        let sources = self
            .recent
            .iter()
            .map(|(key, _)| (key.clone(), 1, 0))
            .chain(data.iter().map(|(key, count)| (key.clone(), *count, 1)))
            .chain(self.preset_keys().iter().map(|key| (key.clone(), 1, 2)));
        merge_sources(sources, prefix, Self::MAX_CANDIDATES)
    }

    /// Completion for a value field: recent values of that key, the data
    /// values of the key and the preset's combo values.
    pub fn value_candidates(
        &self,
        key: &str,
        prefix: &str,
        data: &[(String, u64)],
    ) -> Vec<String> {
        if !self.enabled {
            return Vec::new();
        }
        let sources = self
            .recent
            .iter()
            .filter(|(recent_key, _)| recent_key == key)
            .map(|(_, value)| (value.clone(), 1, 0))
            .chain(data.iter().map(|(value, count)| (value.clone(), *count, 1)))
            .chain(
                self.preset_values(key)
                    .iter()
                    .map(|value| (value.clone(), 1, 2)),
            );
        merge_sources(sources, prefix, Self::MAX_CANDIDATES)
    }
}

fn push_unique(list: &mut Vec<String>, item: &str) {
    if !item.is_empty() && !list.iter().any(|known| known == item) {
        list.push(item.to_owned());
    }
}

/// One merged completion candidate.
struct Candidate {
    text: String,
    count: u64,
    /// 0 recent, 1 data, 2 preset.
    group: u8,
}

/// Deduplicates the sources, keeps prefix matches before substring matches and
/// orders by source priority, then count, then text. Caps the result.
fn merge_sources(
    sources: impl Iterator<Item = (String, u64, u8)>,
    prefix: &str,
    cap: usize,
) -> Vec<String> {
    if cap == 0 {
        return Vec::new();
    }
    let needle = prefix.trim().to_ascii_lowercase();
    let mut merged: Vec<Candidate> = Vec::new();
    for (text, count, group) in sources {
        if text.trim().is_empty() {
            continue;
        }
        if let Some(existing) = merged
            .iter_mut()
            .find(|candidate| candidate.text.eq_ignore_ascii_case(&text))
        {
            existing.group = existing.group.min(group);
            existing.count = existing.count.max(count);
            continue;
        }
        merged.push(Candidate {
            text,
            count,
            group,
        });
    }
    let mut scored: Vec<(u8, u8, std::cmp::Reverse<u64>, String)> = Vec::new();
    for candidate in merged {
        if candidate.text.eq_ignore_ascii_case(&needle) {
            continue;
        }
        let lower = candidate.text.to_ascii_lowercase();
        let class = if needle.is_empty() || lower.starts_with(&needle) {
            0
        } else if lower.contains(&needle) {
            1
        } else {
            continue;
        };
        scored.push((
            class,
            candidate.group,
            std::cmp::Reverse(candidate.count),
            candidate.text,
        ));
    }
    scored.sort_by(|left, right| {
        left.0
            .cmp(&right.0)
            .then(left.1.cmp(&right.1))
            .then(left.2.cmp(&right.2))
            .then_with(|| left.3.cmp(&right.3))
    });
    scored
        .into_iter()
        .take(cap)
        .map(|(_, _, _, text)| text)
        .collect()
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

    /// The text of one field: the key it belongs to and the edited text.
    /// `row == rows.len()` is the new-tag row.
    pub fn field_text(&self, row: usize, field: TagField) -> (String, String) {
        match (self.rows.get(row), field) {
            (Some(row), TagField::Key) => (String::new(), row.key.clone()),
            (Some(row), TagField::Value) => (row.key.clone(), row.value.clone()),
            (None, TagField::Key) => (String::new(), self.new_key.clone()),
            (None, TagField::Value) => (self.new_key.clone(), self.new_value.clone()),
        }
    }

    /// Replaces the text of one field (the new-tag row when `row` is out of
    /// range). The key column of the new row and both new-row fields are
    /// editable; an existing row's field is the one that was typed into.
    pub fn set_field(&mut self, row: usize, field: TagField, text: String) {
        match (self.rows.get_mut(row), field) {
            (Some(row), TagField::Key) => row.key = text,
            (Some(row), TagField::Value) => row.value = text,
            (None, TagField::Key) => self.new_key = text,
            (None, TagField::Value) => self.new_value = text,
        }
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

    fn index(data: &DataSet) -> crate::tag_index::TagIndex {
        let mut index = crate::tag_index::TagIndex::default();
        index.ensure(data, 1, 0);
        index
    }

    fn presets() -> rosm_core::preset::PresetCatalog {
        rosm_core::preset::PresetCatalog::parse(
            r#"<presets>
              <item name="Road" type="way">
                <key key="highway" value="residential"/>
                <combo key="surface" values="asphalt,gravel"/>
                <combo key="roof:shape" values="flat,gabled"/>
              </item>
            </presets>"#,
        )
    }

    #[test]
    fn key_and_value_completion_merge_recent_data_and_presets() {
        let data = data();
        let index = index(&data);
        let mut suggestions = TagSuggestions::default();
        suggestions.ensure_presets(&presets());
        suggestions.record("surface", "gravel");

        let keys = suggestions.key_candidates("", &index.rank_keys("", 100));
        assert_eq!(keys.first().map(String::as_str), Some("surface"), "recent first");
        assert!(keys.contains(&"highway".to_owned()));
        assert!(keys.contains(&"amenity".to_owned()));

        assert_eq!(
            suggestions.key_candidates("H", &index.rank_keys("H", 100))[0],
            "highway",
            "the prefix match ranks before the substring match"
        );
        assert!(suggestions
            .key_candidates("H", &index.rank_keys("H", 100))
            .contains(&"roof:shape".to_owned()));

        let highway = suggestions.value_candidates(
            "highway",
            "",
            &index.rank_values("highway", "", 100),
        );
        assert_eq!(
            highway,
            vec!["crossing".to_owned(), "residential".to_owned()]
        );
        assert_eq!(
            suggestions.value_candidates(
                "highway",
                "res",
                &index.rank_values("highway", "res", 100)
            ),
            vec!["residential".to_owned()]
        );
        // An exact match is not offered again.
        assert!(!suggestions
            .value_candidates(
                "highway",
                "crossing",
                &index.rank_values("highway", "crossing", 100)
            )
            .contains(&"crossing".to_owned()));
    }

    #[test]
    fn preset_keys_and_values_appear_without_data() {
        let mut suggestions = TagSuggestions::default();
        suggestions.ensure_presets(&presets());
        let empty: Vec<(String, u64)> = Vec::new();
        assert_eq!(
            suggestions.key_candidates("roof", &empty),
            vec!["roof:shape".to_owned()]
        );
        assert_eq!(
            suggestions.value_candidates("surface", "", &empty),
            vec!["asphalt".to_owned(), "gravel".to_owned()]
        );
    }

    #[test]
    fn value_suggestions_are_scoped_to_the_key() {
        let data = data();
        let index = index(&data);
        let suggestions = TagSuggestions::default();
        let highway =
            suggestions.value_candidates("highway", "", &index.rank_values("highway", "", 100));
        assert!(highway.contains(&"crossing".to_owned()));
        assert!(highway.contains(&"residential".to_owned()));
        assert!(suggestions
            .value_candidates("amenity", "", &index.rank_values("amenity", "", 100))
            .contains(&"bench".to_owned()));
        assert!(index.rank_values("surface", "", 100).is_empty());
    }

    #[test]
    fn autocompletion_can_be_switched_off() {
        let data = data();
        let index = index(&data);
        let mut suggestions = TagSuggestions::default();
        suggestions.record("highway", "residential");
        suggestions.enabled = false;
        assert!(suggestions.key_candidates("", &index.rank_keys("", 100)).is_empty());
        assert!(
            suggestions
                .value_candidates("highway", "", &index.rank_values("highway", "", 100))
                .is_empty()
        );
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
