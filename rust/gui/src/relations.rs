//! Relation editor state.
//!
//! The editor is a window over one relation: a member table with roles, plus
//! the row selection and the draft role used when adding members. The drafts
//! are kept here so typing a role never commits one undo entry per keystroke.

use crate::osm::Relation;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RelationEditor {
    /// Relation being edited.
    pub target: Option<i64>,
    /// Draft role for every member row, parallel to the relation's members.
    pub roles: Vec<String>,
    /// Rows ticked in the member table.
    pub selected: Vec<usize>,
    /// Role given to newly added members.
    pub new_role: String,
}

impl RelationEditor {
    pub fn open(&mut self, id: i64, relation: &Relation) {
        self.target = Some(id);
        self.selected.clear();
        self.new_role.clear();
        self.roles = relation
            .members
            .iter()
            .map(|member| member.role.clone())
            .collect();
    }

    pub fn close(&mut self) {
        self.target = None;
        self.selected.clear();
        self.roles.clear();
    }

    pub fn is_open(&self) -> bool {
        self.target.is_some()
    }

    /// Keeps the drafts aligned with the relation after an edit.
    pub fn sync(&mut self, relation: &Relation) {
        if self.roles.len() != relation.members.len() {
            self.roles = relation
                .members
                .iter()
                .map(|member| member.role.clone())
                .collect();
        }
        self.selected.retain(|index| *index < relation.members.len());
    }

    /// Reloads every draft from the relation (undo, redo, opening).
    pub fn reset(&mut self, relation: &Relation) {
        self.roles = relation
            .members
            .iter()
            .map(|member| member.role.clone())
            .collect();
        self.selected.retain(|index| *index < relation.members.len());
    }

    pub fn toggle(&mut self, index: usize) {
        if let Some(position) = self.selected.iter().position(|item| *item == index) {
            self.selected.remove(position);
        } else {
            self.selected.push(index);
        }
    }

    pub fn is_selected(&self, index: usize) -> bool {
        self.selected.contains(&index)
    }

    /// The role change of one row, if its draft differs from the relation.
    pub fn role_edit(&self, index: usize, relation: &Relation) -> Option<(usize, String)> {
        let draft = self.roles.get(index)?;
        let member = relation.members.get(index)?;
        (draft != &member.role).then(|| (index, draft.clone()))
    }

    /// Drops the drafts of removed rows.
    pub fn after_remove(&mut self, indices: &[usize]) {
        let mut sorted = indices.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        for index in sorted.into_iter().rev() {
            if index < self.roles.len() {
                self.roles.remove(index);
            }
        }
        self.selected.clear();
    }

    /// Moves the role draft with its member.
    pub fn after_move(&mut self, from: usize, to: usize) {
        if from < self.roles.len() && to < self.roles.len() && from != to {
            let role = self.roles.remove(from);
            self.roles.insert(to, role);
        }
        self.selected.clear();
    }

    /// Inserts drafts for members added at `index`.
    pub fn after_add(&mut self, index: usize, count: usize, role: &str) {
        for offset in 0..count {
            let at = (index + offset).min(self.roles.len());
            self.roles.insert(at, role.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::Member;

    fn relation() -> Relation {
        let mut relation = Relation::new(1);
        for (kind, id, role) in [("way", 10, "outer"), ("node", 2, "label")] {
            relation.members.push(Member {
                kind: kind.to_owned(),
                id,
                role: role.to_owned(),
            });
        }
        relation
    }

    #[test]
    fn open_loads_the_drafts_and_close_clears() {
        let mut editor = RelationEditor::default();
        editor.open(1, &relation());
        assert_eq!(editor.target, Some(1));
        assert_eq!(editor.roles, vec!["outer", "label"]);
        editor.close();
        assert!(!editor.is_open());
        assert!(editor.roles.is_empty());
    }

    #[test]
    fn role_edits_only_report_changes() {
        let mut editor = RelationEditor::default();
        let relation = relation();
        editor.open(1, &relation);
        assert_eq!(editor.role_edit(0, &relation), None);
        editor.roles[0] = "inner".to_owned();
        assert_eq!(
            editor.role_edit(0, &relation),
            Some((0, "inner".to_owned()))
        );
    }

    #[test]
    fn drafts_follow_add_move_and_remove() {
        let mut editor = RelationEditor::default();
        editor.open(1, &relation());
        editor.after_add(1, 1, "part");
        assert_eq!(editor.roles, vec!["outer", "part", "label"]);
        editor.after_move(0, 2);
        assert_eq!(editor.roles, vec!["part", "label", "outer"]);
        editor.after_remove(&[0, 2]);
        assert_eq!(editor.roles, vec!["label"]);
    }

    #[test]
    fn toggling_rows_and_syncing_bounds() {
        let mut editor = RelationEditor::default();
        editor.open(1, &relation());
        editor.toggle(1);
        assert!(editor.is_selected(1));
        editor.toggle(1);
        assert!(!editor.is_selected(1));
        editor.selected = vec![0, 5];
        editor.sync(&relation());
        assert_eq!(editor.selected, vec![0]);
    }
}
