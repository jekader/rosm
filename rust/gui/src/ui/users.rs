//! The data-set user list, JOSM's `UserListDialog`.
//!
//! The list is computed from the primitives' metadata: every distinct user
//! name with how many nodes, ways and relations they last edited, sorted by
//! name. Filtering and the per-user selection are plain data operations so
//! they can be tested without a window.

use std::collections::BTreeMap;

use egui::RichText;

use crate::app::RosmApp;
use crate::osm::{DataSet, PrimitiveRef};

/// One user that appears in the current data set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserRow {
    pub name: String,
    pub uid: Option<i64>,
    pub nodes: usize,
    pub ways: usize,
    pub relations: usize,
    pub last_timestamp: Option<String>,
}

impl UserRow {
    pub fn total(&self) -> usize {
        self.nodes + self.ways + self.relations
    }

    /// The label the dialog and its filter use.
    pub fn label(&self) -> String {
        match self.uid {
            Some(uid) => format!("{} (uid {uid})", self.name),
            None => self.name.clone(),
        }
    }
}

/// Every user in the data, sorted by name then uid.
fn observe(
    users: &mut BTreeMap<(String, Option<i64>), UserRow>,
    meta: &rosm_core::model::OsmMeta,
    kind: usize,
) {
    let Some(name) = meta.user.as_deref().filter(|name| !name.is_empty()) else {
        return;
    };
    let row = users
        .entry((name.to_owned(), meta.uid))
        .or_insert_with(|| UserRow {
            name: name.to_owned(),
            uid: meta.uid,
            nodes: 0,
            ways: 0,
            relations: 0,
            last_timestamp: None,
        });
    match kind {
        0 => row.nodes += 1,
        1 => row.ways += 1,
        _ => row.relations += 1,
    }
    // The timestamp stays optional; keep the lexicographically largest ISO
    // timestamp (the most recent edit in the data).
    if let Some(timestamp) = &meta.timestamp
        && row
            .last_timestamp
            .as_ref()
            .is_none_or(|current| timestamp > current)
    {
        row.last_timestamp = Some(timestamp.clone());
    }
}

pub fn collect_users(data: &DataSet) -> Vec<UserRow> {
    let mut users: BTreeMap<(String, Option<i64>), UserRow> = BTreeMap::new();
    for id in data.node_ids() {
        if let Some(node) = data.node(id).filter(|node| !node.deleted) {
            observe(&mut users, &node.meta, 0);
        }
    }
    for id in data.way_ids() {
        if let Some(way) = data.way(id).filter(|way| !way.deleted) {
            observe(&mut users, &way.meta, 1);
        }
    }
    for id in data.relation_ids() {
        if let Some(relation) = data.relation(id).filter(|relation| !relation.deleted) {
            observe(&mut users, &relation.meta, 2);
        }
    }
    users.into_values().collect()
}

/// The rows matching a case-insensitive name or uid filter.
pub fn filter_users<'a>(rows: &'a [UserRow], query: &str) -> Vec<&'a UserRow> {
    let query = query.trim().to_lowercase();
    rows.iter()
        .filter(|row| {
            query.is_empty()
                || row.name.to_lowercase().contains(&query)
                || row
                    .uid
                    .is_some_and(|uid| uid.to_string().contains(&query))
        })
        .collect()
}

/// Every live primitive whose last edit is attributed to `row`.
pub fn user_objects(data: &DataSet, row: &UserRow) -> Vec<PrimitiveRef> {
    let matches = |meta: &rosm_core::model::OsmMeta| {
        meta.user.as_deref() == Some(row.name.as_str()) && meta.uid == row.uid
    };
    let mut objects = Vec::new();
    for id in data.node_ids() {
        if let Some(node) = data.node(id)
            && !node.deleted
            && matches(&node.meta)
        {
            objects.push(PrimitiveRef::Node(id));
        }
    }
    for id in data.way_ids() {
        if let Some(way) = data.way(id)
            && !way.deleted
            && matches(&way.meta)
        {
            objects.push(PrimitiveRef::Way(id));
        }
    }
    for id in data.relation_ids() {
        if let Some(relation) = data.relation(id)
            && !relation.deleted
            && matches(&relation.meta)
        {
            objects.push(PrimitiveRef::Relation(id));
        }
    }
    objects
}

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.shell.user_list {
        return;
    }
    let rows = collect_users(&app.editor.data);
    let visible: Vec<UserRow> = filter_users(&rows, &app.shell.user_filter)
        .into_iter()
        .cloned()
        .collect();
    let mut select: Option<UserRow> = None;
    let mut close = false;
    let id = egui::Id::unique("user_list");
    let area = egui::Modal::default_area(id).fade_in(false);
    egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
        ui.set_min_width(620.0);
        ui.heading(tr.t("Users"));
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.shell.user_filter)
                    .desired_width(240.0)
                    .hint_text(tr.t("filter by name or uid")),
            );
            ui.label(
                RichText::new(format!("{} {} {} {}", visible.len(), tr.t("of"), rows.len(), tr.t("user(s)")))
                    .weak(),
            );
        });
        ui.separator();
        if rows.is_empty() {
            ui.label(
                RichText::new(tr.t(
                    "No primitive in this data set has a user; downloaded OSM data \
                     carries the last editor.",
                ))
                .weak(),
            );
        } else if visible.is_empty() {
            ui.label(RichText::new(tr.t("No user matches the filter.")).weak());
        } else {
            egui::ScrollArea::vertical()
                .id_salt("user_rows")
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Grid::new("user_grid")
                        .num_columns(6)
                        .spacing([14.0, 3.0])
                        .striped(true)
                        .show(ui, |ui| {
                            for header in ["User", "Nodes", "Ways", "Relations", "Last edit", ""] {
                                ui.label(RichText::new(tr.t(header)).strong());
                            }
                            ui.end_row();
                            for row in &visible {
                                ui.label(&row.name);
                                ui.label(row.nodes.to_string());
                                ui.label(row.ways.to_string());
                                ui.label(row.relations.to_string());
                                ui.label(row.last_timestamp.as_deref().unwrap_or("-"));
                                if ui
                                    .small_button(tr.t("Select"))
                                    .on_hover_text(format!(
                                        "{} {} {} {} {}",
                                        tr.t("Select"),
                                        row.total(),
                                        tr.t("object(s)"),
                                        row.label(),
                                        tr.t("last edited")
                                    ))
                                    .clicked()
                                {
                                    select = Some(row.clone());
                                }
                                ui.end_row();
                            }
                        });
                });
        }
        ui.separator();
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui.button(tr.t("Close")).clicked() {
                close = true;
            }
            ui.label(
                RichText::new(tr.t(
                    "Users and counts come from the last-editor metadata of the data set.",
                ))
                .weak()
                .size(11.0),
            );
        });
    });
    if let Some(row) = select {
        let objects = user_objects(&app.editor.data, &row);
        if objects.is_empty() {
            app.shell.set_status(format!("{} {}", row.name, tr.t("has no live objects")));
        } else {
            app.shell.selection.set_many(objects.iter().copied());
            app.ensure_tags();
            app.shell.set_status(format!(
                "{} {} {} {} {}",
                tr.t("Selected"),
                objects.len(),
                tr.t("object(s)"),
                tr.t("last edited by"),
                row.name
            ));
        }
    }
    if close {
        app.shell.user_list = false;
    }
}

impl RosmApp {
    /// Opens the data-set user list.
    pub fn open_user_list(&mut self) {
        let tr = self.shell.language;
        self.shell.user_list = true;
        self.shell.user_filter.clear();
        let count = collect_users(&self.editor.data).len();
        self.shell.set_status(format!("{}: {count} {}", tr.t("User list"), tr.t("user(s) in this data set")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> DataSet {
        rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1' user='alice' uid='7' timestamp='2024-01-01T00:00:00Z'/>\
               <node id='2' lat='2' lon='2' user='alice' uid='7' timestamp='2024-02-01T00:00:00Z'/>\
               <node id='3' lat='3' lon='3' user='bob' uid='9'/>\
               <way id='10' user='bob' uid='9'><nd ref='1'/><nd ref='3'/></way>\
               <relation id='20' user='alice' uid='7'><member type='node' ref='1' role=''/></relation>\
             </osm>",
        )
    }

    #[test]
    fn users_are_collected_and_counted_by_primitive_kind() {
        let rows = collect_users(&data());
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "alice");
        assert_eq!(rows[0].nodes, 2);
        assert_eq!(rows[0].ways, 0);
        assert_eq!(rows[0].relations, 1);
        assert_eq!(rows[0].total(), 3);
        assert_eq!(rows[0].last_timestamp.as_deref(), Some("2024-02-01T00:00:00Z"));
        assert_eq!(rows[1].name, "bob");
        assert_eq!(rows[1].nodes, 1);
        assert_eq!(rows[1].ways, 1);
        assert_eq!(rows[1].label(), "bob (uid 9)");
    }

    #[test]
    fn the_filter_matches_name_and_uid() {
        let rows = collect_users(&data());
        assert_eq!(filter_users(&rows, "ali").len(), 1);
        assert_eq!(filter_users(&rows, "9").len(), 1);
        assert_eq!(filter_users(&rows, "nobody").len(), 0);
        assert_eq!(filter_users(&rows, "").len(), 2);
    }

    #[test]
    fn selecting_a_user_returns_only_their_objects() {
        let data = data();
        let rows = collect_users(&data);
        let alice = user_objects(&data, &rows[0]);
        assert_eq!(
            alice,
            vec![
                PrimitiveRef::Node(1),
                PrimitiveRef::Node(2),
                PrimitiveRef::Relation(20)
            ]
        );
        let bob = user_objects(&data, &rows[1]);
        assert_eq!(bob, vec![PrimitiveRef::Node(3), PrimitiveRef::Way(10)]);
        assert!(crate::osm::is_live(&data, bob[0]));
    }

    #[test]
    fn opening_the_list_clears_the_filter_and_sets_a_status() {
        let mut app = RosmApp::new(data());
        app.shell.user_filter = "stale".to_owned();
        app.open_user_list();
        assert!(app.shell.user_list);
        assert!(app.shell.user_filter.is_empty());
        assert!(app.shell.status.contains("2 user(s)"));
    }
}
