//! The two side docks: layers/data browser on the left, tag inspector on the right.

use std::path::Path;

use egui::{CollapsingHeader, Margin, RichText, ScrollArea};

use super::theme;
use crate::app::RosmApp;
use crate::osm::{Node, PrimitiveRef, Relation, Tags, Way};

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
        .default_size(280.0)
        .min_size(220.0)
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
        if let Some(selection) = app.shell.selection {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(selection.label()).weak())
                    .on_hover_text("Current selection");
            });
        }
    });
    data_tree(app, ui);
}

fn layer_list(app: &mut RosmApp, ui: &mut egui::Ui) {
    let name = app
        .source
        .as_deref()
        .and_then(|source| Path::new(source).file_name())
        .and_then(|name| name.to_str())
        .unwrap_or("OSM data")
        .to_owned();
    let full_path = app.source.clone().unwrap_or_else(|| "OSM data".to_owned());

    let mut visible = app.map.show_nodes || app.map.show_ways;
    if ui
        .checkbox(&mut visible, RichText::new(name).strong())
        .on_hover_text(full_path)
        .changed()
    {
        app.map.show_nodes = visible;
        app.map.show_ways = visible;
    }
    ui.indent("layer_children", |ui| {
        ui.checkbox(
            &mut app.map.show_nodes,
            format!("Nodes ({})", app.data.nodes.len()),
        );
        ui.checkbox(
            &mut app.map.show_ways,
            format!("Ways ({})", app.data.ways.len()),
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
    let RosmApp { data, shell, .. } = app;
    let selection = &mut shell.selection;
    let status = &mut shell.status;

    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let total = data.nodes.len() + data.ways.len() + data.relations.len();
            CollapsingHeader::new(RichText::new(format!("OSM data ({total} primitives)")).strong())
                .id_salt("osm_data_tree")
                .default_open(true)
                .show(ui, |ui| {
                    primitive_section(
                        ui,
                        "Nodes",
                        data.nodes.len(),
                        selection,
                        status,
                        data.nodes
                            .iter()
                            .map(|node| (PrimitiveRef::Node(node.id), node_label(node))),
                    );
                    primitive_section(
                        ui,
                        "Ways",
                        data.ways.len(),
                        selection,
                        status,
                        data.ways
                            .iter()
                            .map(|way| (PrimitiveRef::Way(way.id), way_label(way))),
                    );
                    primitive_section(
                        ui,
                        "Relations",
                        data.relations.len(),
                        selection,
                        status,
                        data.relations.iter().map(|relation| {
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
    selection: &mut Option<PrimitiveRef>,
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
                            .selectable_label(*selection == Some(primitive), label)
                            .clicked()
                        {
                            *selection = Some(primitive);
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
    match app.shell.selection {
        Some(primitive) => show_primitive(app, ui, primitive),
        None => empty_inspector(ui),
    }
}

fn show_primitive(app: &mut RosmApp, ui: &mut egui::Ui, primitive: PrimitiveRef) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(primitive.label()).strong());
        if ui
            .small_button("Clear")
            .on_hover_text("Clear the selection")
            .clicked()
        {
            app.shell.selection = None;
            app.shell.set_status("Selection cleared");
        }
    });

    match primitive {
        PrimitiveRef::Node(id) => match app.data.node(id) {
            Some(node) => {
                ui.label(format!("{:.7}, {:.7}", node.lat, node.lon));
                ui.add_space(4.0);
                tags_table(ui, &node.tags);
            }
            None => missing(ui, primitive),
        },
        PrimitiveRef::Way(id) => match app.data.way(id) {
            Some(way) => {
                let shape = if way.is_closed() { "closed" } else { "open" };
                ui.label(format!("{} nodes, {shape}", way.nodes.len()));
                ui.add_space(4.0);
                tags_table(ui, &way.tags);
            }
            None => missing(ui, primitive),
        },
        PrimitiveRef::Relation(id) => match app.data.relation(id) {
            Some(relation) => {
                ui.label(format!("{} members", relation.members.len()));
                ui.add_space(4.0);
                tags_table(ui, &relation.tags);
            }
            None => missing(ui, primitive),
        },
    }
}

fn tags_table(ui: &mut egui::Ui, tags: &Tags) {
    ui.label(RichText::new("Tags").strong());
    if tags.is_empty() {
        ui.label(RichText::new("No tags on this primitive.").weak());
        return;
    }
    egui::Grid::new("tag_table")
        .num_columns(2)
        .striped(true)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            for (key, value) in tags.iter() {
                ui.label(RichText::new(key).monospace());
                ui.label(value);
                ui.end_row();
            }
        });
}

fn empty_inspector(ui: &mut egui::Ui) {
    ui.add_space(12.0);
    ui.label(RichText::new("Nothing selected").strong());
    ui.add_space(4.0);
    ui.label(
        "Click a node or way on the map, or pick a primitive in the Layers dock, \
         to inspect its tags.",
    );
    ui.add_space(12.0);
    ui.separator();
    ui.label(RichText::new("Map").strong());
    ui.label(RichText::new("Drag to pan · wheel to zoom · F to fit").weak());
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
