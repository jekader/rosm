//! The two side docks: layers/data browser on the left, tag inspector on the right.

use std::path::Path;

use egui::{CollapsingHeader, Margin, RichText, ScrollArea, TextEdit};

use super::theme;
use crate::app::RosmApp;
use crate::osm::{self, Node, PrimitiveRef, Relation, Tags, Way};
use crate::tags::TagEdit;
use crate::tools::Selection;

pub fn show_left(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.shell.left_dock_open {
        return;
    }
    egui::Panel::left("layers_dock")
        .frame(
            egui::Frame::new()
                .fill(theme::dock_bg(ui.visuals().dark_mode))
                .inner_margin(Margin::same(8)),
        )
        .resizable(true)
        .default_size(230.0)
        .min_size(180.0)
        .max_size(420.0)
        .show(ui, |ui| left_contents(app, ui));
}

pub fn show_right(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.shell.right_dock_open {
        return;
    }
    egui::Panel::right("inspector_dock")
        .frame(
            egui::Frame::new()
                .fill(theme::dock_bg(ui.visuals().dark_mode))
                .inner_margin(Margin::same(8)),
        )
        .resizable(true)
        .default_size(300.0)
        .min_size(240.0)
        .max_size(480.0)
        .show(ui, |ui| right_contents(app, ui));
}

fn left_contents(app: &mut RosmApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.heading("Layers");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("×")
                .on_hover_text("Hide the layers dock")
                .clicked()
            {
                app.shell.left_dock_open = false;
            }
        });
    });
    ui.separator();
    layer_list(app, ui);
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Data browser").strong());
        if let Some(selection) = app.shell.selection.single() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(selection.label()).weak())
                    .on_hover_text("Current selection");
            });
        } else if app.shell.selection.len() > 1 {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(format!("{} selected", app.shell.selection.len())).weak());
            });
        }
    });
    data_tree(app, ui);
}

fn layer_list(app: &mut RosmApp, ui: &mut egui::Ui) {
    let (nodes, ways, relations) = osm::live_counts(app.data());
    let name = app
        .source
        .as_deref()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .unwrap_or("OSM data")
        .to_owned();
    let full_path = app
        .source
        .as_ref()
        .map(|source| source.display().to_string())
        .unwrap_or_else(|| "OSM data".to_owned());
    let title = if app.dirty {
        format!("{name} •")
    } else {
        name
    };

    let mut visible = app.map.show_nodes || app.map.show_ways;
    if ui
        .checkbox(&mut visible, RichText::new(title).strong())
        .on_hover_text(full_path)
        .changed()
    {
        app.map.show_nodes = visible;
        app.map.show_ways = visible;
    }
    ui.indent("layer_children", |ui| {
        ui.checkbox(&mut app.map.show_nodes, format!("Nodes ({nodes})"));
        ui.checkbox(&mut app.map.show_ways, format!("Ways ({ways})"));
        ui.label(
            RichText::new(format!("Relations ({relations})"))
                .weak()
                .size(12.0),
        );
    });
    if ui
        .button("Fit to data")
        .on_hover_text("Frame all loaded data (F)")
        .clicked()
    {
        app.request_fit();
    }
}

fn data_tree(app: &mut RosmApp, ui: &mut egui::Ui) {
    let RosmApp { editor, shell, .. } = app;
    let data = &editor.data;
    let selection = &mut shell.selection;
    let status = &mut shell.status;

    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let total = data.nodes.values().filter(|node| !node.deleted).count()
                + data.ways.values().filter(|way| !way.deleted).count()
                + data
                    .relations
                    .values()
                    .filter(|relation| !relation.deleted)
                    .count();
            CollapsingHeader::new(RichText::new(format!("OSM data ({total} primitives)")).strong())
                .id_salt("osm_data_tree")
                .default_open(true)
                .show(ui, |ui| {
                    primitive_section(
                        ui,
                        "Nodes",
                        data.nodes.values().filter(|node| !node.deleted).count(),
                        selection,
                        status,
                        data.nodes
                            .values()
                            .filter(|node| !node.deleted)
                            .map(|node| (PrimitiveRef::Node(node.id), node_label(node))),
                    );
                    primitive_section(
                        ui,
                        "Ways",
                        data.ways.values().filter(|way| !way.deleted).count(),
                        selection,
                        status,
                        data.ways
                            .values()
                            .filter(|way| !way.deleted)
                            .map(|way| (PrimitiveRef::Way(way.id), way_label(way))),
                    );
                    primitive_section(
                        ui,
                        "Relations",
                        data.relations
                            .values()
                            .filter(|relation| !relation.deleted)
                            .count(),
                        selection,
                        status,
                        data.relations
                            .values()
                            .filter(|relation| !relation.deleted)
                            .map(|relation| {
                                (
                                    PrimitiveRef::Relation(relation.id),
                                    relation_label(relation),
                                )
                            }),
                    );
                });
        });
}

fn primitive_section(
    ui: &mut egui::Ui,
    title: &str,
    count: usize,
    selection: &mut Selection,
    status: &mut String,
    items: impl Iterator<Item = (PrimitiveRef, String)>,
) {
    CollapsingHeader::new(format!("{title} ({count})"))
        .id_salt(title)
        .default_open(false)
        .show(ui, |ui| {
            if count == 0 {
                ui.label(RichText::new("none").weak());
                return;
            }
            ScrollArea::vertical()
                .id_salt(format!("{title}_list"))
                .max_height(180.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (primitive, label) in items {
                        if ui
                            .selectable_label(selection.contains(primitive), label)
                            .clicked()
                        {
                            selection.click(Some(primitive), false);
                            *status = format!("Selected {}", primitive.label());
                        }
                    }
                });
        });
}

fn node_label(node: &Node) -> String {
    with_tags(format!("Node {}", node.id), &node.tags)
}

fn way_label(way: &Way) -> String {
    let suffix = if way.is_closed() {
        format!("{} nodes, closed", way.nodes.len())
    } else {
        format!("{} nodes", way.nodes.len())
    };
    with_tags(format!("Way {} ({suffix})", way.id), &way.tags)
}

fn relation_label(relation: &Relation) -> String {
    with_tags(
        format!(
            "Relation {} ({} members)",
            relation.id,
            relation.members.len()
        ),
        &relation.tags,
    )
}

fn with_tags(label: String, tags: &Tags) -> String {
    let tags = tags
        .iter()
        .take(2)
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(", ");
    if tags.is_empty() {
        label
    } else {
        format!("{label}  {tags}")
    }
}

fn right_contents(app: &mut RosmApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.heading("Properties");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button("×")
                .on_hover_text("Hide the inspector dock")
                .clicked()
            {
                app.shell.right_dock_open = false;
            }
        });
    });
    ui.separator();
    app.ensure_tags();
    match app.shell.selection.single() {
        Some(primitive) => show_primitive(app, ui, primitive),
        None if app.shell.selection.len() > 1 => multi_inspector(app, ui),
        None => empty_inspector(ui),
    }
}

fn show_primitive(app: &mut RosmApp, ui: &mut egui::Ui, primitive: PrimitiveRef) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(primitive.label()).strong());
        if ui
            .small_button("Clear")
            .on_hover_text("Clear the selection (Esc)")
            .clicked()
        {
            app.clear_selection();
        }
    });

    match primitive {
        PrimitiveRef::Node(id) => match app.data().node(id) {
            Some(node) => {
                ui.label(format!("{:.7}, {:.7}", node.lat, node.lon));
            }
            None => missing(ui, primitive),
        },
        PrimitiveRef::Way(id) => match app.data().way(id) {
            Some(way) => {
                let shape = if way.is_closed() { "closed" } else { "open" };
                ui.label(format!("{} nodes, {shape}", way.nodes.len()));
            }
            None => missing(ui, primitive),
        },
        PrimitiveRef::Relation(id) => match app.data().relation(id) {
            Some(relation) => {
                let count = relation.members.len();
                ui.label(format!("{count} members"));
                if ui
                    .button("Edit relation…")
                    .on_hover_text("Open the member table")
                    .clicked()
                {
                    app.open_relation_editor(id);
                }
            }
            None => missing(ui, primitive),
        },
    }
    ui.add_space(4.0);
    tag_editor(app, ui);
}

fn tag_editor(app: &mut RosmApp, ui: &mut egui::Ui) {
    ui.label(RichText::new("Tags").strong());
    let mut edit: Option<TagEdit> = None;
    {
        let editor = &mut app.tags;
        egui::Grid::new("tag_edit_grid")
            .num_columns(3)
            .striped(true)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                for index in 0..editor.rows.len() {
                    let row = &mut editor.rows[index];
                    ui.add(
                        TextEdit::singleline(&mut row.key)
                            .desired_width(88.0)
                            .font(egui::TextStyle::Monospace),
                    );
                    let value = ui.add(TextEdit::singleline(&mut row.value).desired_width(116.0));
                    let remove = ui
                        .small_button("×")
                        .on_hover_text("Remove this tag")
                        .clicked();
                    ui.end_row();

                    let enter =
                        value.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if remove {
                        edit = editor.remove_row(index);
                    } else if enter || value.lost_focus() {
                        if let Some(committed) = editor.commit_row(index) {
                            edit = Some(committed);
                        }
                    }
                }

                ui.add(
                    TextEdit::singleline(&mut editor.new_key)
                        .hint_text("key")
                        .desired_width(88.0)
                        .font(egui::TextStyle::Monospace),
                );
                let new_value = ui.add(
                    TextEdit::singleline(&mut editor.new_value)
                        .hint_text("value")
                        .desired_width(116.0),
                );
                let enter =
                    new_value.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.button("Add").clicked() || enter {
                    if let Some(added) = editor.add_new() {
                        edit = Some(added);
                    }
                }
                ui.end_row();
            });
        if editor.rows.is_empty() {
            ui.label(RichText::new("No tags on this primitive.").weak());
        }
    }
    if let Some(edit) = edit {
        app.apply_tag_edit(edit);
    }
}

fn multi_inspector(app: &mut RosmApp, ui: &mut egui::Ui) {
    ui.add_space(4.0);
    ui.label(RichText::new(format!("{} primitives selected", app.shell.selection.len())).strong());
    ui.add_space(4.0);
    for primitive in app.shell.selection.items() {
        ui.label(RichText::new(primitive.label()).monospace());
    }
    ui.add_space(8.0);
    if ui
        .button("Create relation from selection")
        .on_hover_text("Put every selected primitive in a new relation")
        .clicked()
    {
        app.create_relation_from_selection();
    }
    ui.add_space(4.0);
    ui.label(
        RichText::new(
            "Delete removes all of them. Click a single primitive (or shift-click to \
             narrow the selection) to edit its tags.",
        )
        .weak(),
    );
}

fn empty_inspector(ui: &mut egui::Ui) {
    ui.add_space(12.0);
    ui.label(RichText::new("Nothing selected").strong());
    ui.add_space(4.0);
    ui.label(
        "Click a node or way on the map, or pick a primitive in the Layers dock, \
         to inspect and edit its tags.",
    );
    ui.add_space(12.0);
    ui.separator();
    ui.label(RichText::new("Map").strong());
    ui.label(RichText::new("Drag to pan · wheel to zoom · F to fit").weak());
    ui.label(RichText::new("Way tool: click nodes · Enter finishes · Esc cancels").weak());
}

fn missing(ui: &mut egui::Ui, primitive: PrimitiveRef) {
    ui.label(
        RichText::new(format!(
            "{} is no longer in the data set.",
            primitive.label()
        ))
        .weak(),
    );
}
