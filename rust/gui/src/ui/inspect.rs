//! The advanced-info window, JOSM's `InspectPrimitiveDialog` / `InfoAction`.
//!
//! JOSM shows every tag plus the primitive metadata (version, user, changeset,
//! timestamp, node list or relation members). The text is produced by pure
//! functions so the format is unit-tested without a window.

use egui::RichText;

use crate::app::RosmApp;
use crate::osm::{DataSet, PrimitiveRef};
use rosm_core::model::OsmMeta;

/// Formats one primitive; `None` when it no longer exists.
pub fn describe(data: &DataSet, primitive: PrimitiveRef) -> Option<String> {
    let mut out = String::new();
    match primitive {
        PrimitiveRef::Node(id) => {
            let node = data.node(id)?;
            out.push_str(&format!("Node {id}\n"));
            push_meta(&mut out, &node.meta);
            if node.modified {
                out.push_str("state: modified\n");
            }
            if node.deleted {
                out.push_str("state: deleted\n");
            }
            out.push_str(&format!(
                "coordinates: {:.7}, {:.7}\n",
                node.lat, node.lon
            ));
            push_tags(&mut out, &node.tags);
        }
        PrimitiveRef::Way(id) => {
            let way = data.way(id)?;
            out.push_str(&format!("Way {id}\n"));
            push_meta(&mut out, &way.meta);
            if way.modified {
                out.push_str("state: modified\n");
            }
            if way.deleted {
                out.push_str("state: deleted\n");
            }
            out.push_str(&format!(
                "nodes ({}): {}{}\n",
                way.nodes.len(),
                way.nodes
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(" "),
                if way.is_closed() { "  (closed)" } else { "" }
            ));
            push_tags(&mut out, &way.tags);
        }
        PrimitiveRef::Relation(id) => {
            let relation = data.relation(id)?;
            out.push_str(&format!("Relation {id}\n"));
            push_meta(&mut out, &relation.meta);
            if relation.modified {
                out.push_str("state: modified\n");
            }
            if relation.deleted {
                out.push_str("state: deleted\n");
            }
            out.push_str(&format!("members ({}):\n", relation.members.len()));
            for member in &relation.members {
                out.push_str(&format!(
                    "  {} {}  role={}\n",
                    member.kind,
                    member.id,
                    if member.role.is_empty() {
                        "(empty)"
                    } else {
                        &member.role
                    }
                ));
            }
            push_tags(&mut out, &relation.tags);
        }
    }
    Some(out)
}

fn push_meta(out: &mut String, meta: &OsmMeta) {
    out.push_str(&format!("version: {}\n", meta.version));
    if !meta.visible {
        out.push_str("visible: no\n");
    }
    if let Some(user) = &meta.user {
        out.push_str(&format!(
            "user: {user}{}\n",
            meta.uid
                .map(|uid| format!(" (uid {uid})"))
                .unwrap_or_default()
        ));
    }
    if let Some(changeset) = meta.changeset {
        out.push_str(&format!("changeset: {changeset}\n"));
    }
    if let Some(timestamp) = &meta.timestamp {
        out.push_str(&format!("timestamp: {timestamp}\n"));
    }
}

fn push_tags(out: &mut String, tags: &rosm_core::model::Tags) {
    let sorted = tags.sorted();
    if sorted.is_empty() {
        out.push_str("tags: none\n");
    } else {
        out.push_str(&format!("tags ({}):\n", sorted.len()));
        for (key, value) in sorted {
            out.push_str(&format!("  {key}={value}\n"));
        }
    }
}

/// All selected primitives, separated by a blank line.
pub fn describe_selection(data: &DataSet, selection: &[PrimitiveRef]) -> String {
    let mut blocks = Vec::new();
    for primitive in selection {
        if let Some(text) = describe(data, *primitive) {
            blocks.push(text.trim_end().to_owned());
        }
    }
    blocks.join("\n\n")
}

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.shell.inspect_dialog {
        return;
    }
    let text = describe_selection(app.data(), app.shell.selection.items());
    let mut close = false;
    let id = egui::Id::new("inspect_primitive");
    let area = egui::Modal::default_area(id).fade_in(false);
    egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
        ui.set_min_width(520.0);
        ui.heading(tr.t("Advanced info"));
        if text.is_empty() {
            ui.label(
                RichText::new(tr.t("Select a node, way or relation to inspect it."))
                    .weak(),
            );
        } else {
            egui::ScrollArea::both()
                .id_salt("inspect_text")
                .max_height(420.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(&text).monospace().size(12.5))
                            .selectable(true),
                    );
                });
        }
        ui.separator();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!text.is_empty(), egui::Button::new(tr.t("Copy")))
                .on_hover_text(tr.t("Copy the whole report to the clipboard"))
                .clicked()
            {
                ui.ctx().copy_text(text.clone());
            }
            if ui.button(tr.t("Close")).clicked() {
                close = true;
            }
            ui.label(
                RichText::new(tr.t("Ctrl+I reopens this window for the current selection."))
                    .weak()
                    .size(11.5),
            );
        });
    });
    if close {
        app.shell.inspect_dialog = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::PrimitiveRef;

    fn data() -> DataSet {
        rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='52.9' lon='8.4' version='3' user='mapper' uid='7'
                     changeset='99' timestamp='2026-12-01T10:00:00Z'>
                 <tag k='name' v='Alpha'/>
                 <tag k='amenity' v='cafe'/>
               </node>
               <node id='2' lat='52.91' lon='8.41'/>
               <node id='3' lat='52.92' lon='8.42'/>
               <way id='10' version='2'>
                 <nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='1'/>
                 <tag k='highway' v='residential'/>
               </way>
               <relation id='20'>
                 <member type='way' ref='10' role='outer'/>
                 <member type='node' ref='1' role=''/>
                 <tag k='type' v='multipolygon'/>
               </relation>
             </osm>",
        )
    }

    #[test]
    fn a_node_report_has_metadata_coordinates_and_sorted_tags() {
        let text = describe(&data(), PrimitiveRef::Node(1)).unwrap();
        assert!(text.starts_with("Node 1\n"));
        assert!(text.contains("version: 3\n"));
        assert!(text.contains("user: mapper (uid 7)\n"));
        assert!(text.contains("changeset: 99\n"));
        assert!(text.contains("timestamp: 2026-12-01T10:00:00Z\n"));
        assert!(text.contains("coordinates: 52.9000000, 8.4000000\n"));
        let amenity = text.find("amenity=cafe").unwrap();
        let name = text.find("name=Alpha").unwrap();
        assert!(amenity < name, "tags are sorted by key");
    }

    #[test]
    fn a_way_report_lists_nodes_and_marks_closed_ways() {
        let text = describe(&data(), PrimitiveRef::Way(10)).unwrap();
        assert!(text.contains("nodes (4): 1 2 3 1  (closed)"));
        assert!(text.contains("highway=residential"));
    }

    #[test]
    fn a_relation_report_lists_members_and_empty_roles() {
        let text = describe(&data(), PrimitiveRef::Relation(20)).unwrap();
        assert!(text.contains("members (2):"));
        assert!(text.contains("way 10  role=outer"));
        assert!(text.contains("node 1  role=(empty)"));
        assert!(text.contains("type=multipolygon"));
    }

    #[test]
    fn missing_primitives_are_omitted_and_selection_blocks_are_separated() {
        let data = data();
        assert_eq!(describe(&data, PrimitiveRef::Node(999)), None);
        let text = describe_selection(
            &data,
            &[PrimitiveRef::Node(2), PrimitiveRef::Node(999), PrimitiveRef::Way(10)],
        );
        assert_eq!(text.matches("Node 2").count(), 1);
        assert!(!text.contains("999"));
        assert!(text.contains("\n\nWay 10\n"));
        assert!(describe_selection(&data, &[]).is_empty());
    }
}
