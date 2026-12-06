//! Tag editor state for the inspector.
//!
//! The editor keeps one draft row per tag. A row is committed to the core only
//! when it is finished (Enter or focus lost) or removed explicitly, so typing a
//! value never creates one undo entry per keystroke.

use crate::osm::{PrimitiveRef, Tags};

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

/// Draft rows for the currently selected primitive.
#[derive(Debug, Default)]
pub struct TagEditor {
    pub target: Option<PrimitiveRef>,
    pub rows: Vec<TagRow>,
    pub new_key: String,
    pub new_value: String,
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

    /// Removes a row's tag from the primitive.
    pub fn remove_row(&mut self, index: usize) -> Option<TagEdit> {
        let target = self.target?;
        let row = self.rows.get(index)?;
        let key = row.original_key.clone().unwrap_or_else(|| row.key.clone());
        if key.is_empty() {
            return None;
        }
        Some(TagEdit {
            primitive: target,
            ops: vec![TagOp::Remove { key }],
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
    fn removing_a_row_targets_its_original_key() {
        let mut editor = TagEditor::default();
        editor.reload(
            Some(PrimitiveRef::Way(3)),
            Some(&tags(&[("a", "1"), ("b", "2")])),
        );
        editor.rows[1].key = "other".to_owned();
        assert_eq!(
            editor.remove_row(1).unwrap().ops,
            vec![TagOp::Remove {
                key: "b".to_owned()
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
    fn ensure_only_reloads_when_the_target_changes() {
        let mut editor = TagEditor::default();
        editor.reload(Some(PrimitiveRef::Node(1)), Some(&tags(&[("name", "A")])));
        editor.rows[0].value = "typing".to_owned();
        editor.ensure(Some(PrimitiveRef::Node(1)), Some(&tags(&[("name", "Z")])));
        assert_eq!(editor.rows[0].value, "typing");
        editor.ensure(Some(PrimitiveRef::Node(2)), Some(&tags(&[("name", "Z")])));
        assert_eq!(editor.rows[0].value, "Z");
    }
}
