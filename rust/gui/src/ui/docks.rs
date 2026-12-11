//! The right dock: layers, tags and the optional tool sections, in JOSM order.

use egui::{CollapsingHeader, Margin, Pos2, Rect, RichText, ScrollArea, Sense, TextEdit};

use super::DockSection;
use super::theme;
use crate::app::RosmApp;
use crate::layers::Layer;
use crate::osm::{Node, PrimitiveRef, Relation, Tags, Way};
use crate::tags::{TagEdit, TagField, TagSuggestions};
use crate::tools::Selection;

pub fn show_right(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.shell.right_dock_open {
        dock_tab(app, ui);
        return;
    }
    let sections: Vec<DockSection> = DockSection::ALL
        .into_iter()
        .filter(|section| section.is_open(&app.shell))
        .collect();
    egui::Panel::right("right_dock")
        .frame(
            egui::Frame::new()
                .fill(theme::dock_bg(ui.visuals().dark_mode))
                .inner_margin(Margin::same(8)),
        )
        .resizable(true)
        .default_size(300.0)
        .min_size(240.0)
        .max_size(520.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr.t("Dock")).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button(tr.t(">>"))
                        .on_hover_text(tr.t("Minimize the dock (View → Panels → Right dock)"))
                        .clicked()
                    {
                        app.shell.right_dock_open = false;
                    }
                });
            });
            ui.separator();
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for section in sections {
                        CollapsingHeader::new(RichText::new(tr.t(section.label())).strong())
                            .id_salt(("dock-section", section.label()))
                            .default_open(true)
                            .show(ui, |ui| section_contents(app, ui, section));
                        ui.add_space(2.0);
                    }
                });
        });
}

/// The collapsed right dock: a small folder tab on the right edge, only as
/// tall as its title text. Clicking it reopens the dock; there is no separate
/// toolbar toggle any more.
fn dock_tab_size(text: egui::Vec2) -> egui::Vec2 {
    egui::vec2(text.x + 12.0, text.y + 8.0)
}

/// The minimized tab's text: the dock name plus the explicit extend affordance.
fn dock_tab_text(tr: crate::i18n::Language) -> String {
    format!("{} <<", tr.t("Dock"))
}

fn dock_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let dark = ui.visuals().dark_mode;
    let font = egui::FontId::proportional(10.5);
    let color = ui.visuals().strong_text_color();
    let text = dock_tab_text(tr);
    let galley = ui.painter().layout_no_wrap(text.clone(), font.clone(), color);
    let size = dock_tab_size(galley.size());
    egui::Area::new(egui::Id::new("right_dock_tab"))
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-4.0, 6.0))
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            let painter = ui.painter();
            painter.rect_filled(rect, 4.0, theme::dock_bg(dark));
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                text,
                font,
                color,
            );
            if response
                .on_hover_text(tr.t("Show the right dock"))
                .clicked()
            {
                app.shell.right_dock_open = true;
                app.remember_ui_settings();
            }
        });
}

fn section_contents(app: &mut RosmApp, ui: &mut egui::Ui, section: DockSection) {
    match section {
        DockSection::Layers => layer_list(app, ui),
        DockSection::Tags => tags_contents(app, ui),
        DockSection::DataBrowser => data_tree(app, ui),
        DockSection::Changesets => changesets_section(app, ui),
        DockSection::Notes => notes_section(app, ui),
        DockSection::Validator => validator_section(app, ui),
    }
}

fn changesets_section(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if ui
        .button(tr.t("Changeset manager…"))
        .on_hover_text(tr.t("Load, search or comment on changesets"))
        .clicked()
    {
        app.open_changeset_manager();
    }
    match &app.services.changesets.info {
        Some(changeset) => {
            let state = if changeset.open { "open" } else { "closed" };
            let count = changeset
                .changes_count
                .map(|count| format!(", {count} change(s)"))
                .unwrap_or_default();
            ui.label(
                RichText::new(format!("{} {} ({state}{count})", tr.t("Changeset"), changeset.id))
                    .weak()
                    .size(12.0),
            );
        }
        None => {
            ui.label(RichText::new(tr.t("No changeset loaded")).weak().size(12.0));
        }
    }
}

fn notes_section(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let mut visible = app.services.notes.visible;
    if ui
        .checkbox(&mut visible, tr.t("Show notes on the map"))
        .changed()
    {
        app.services.notes.visible = visible;
    }
    if ui
        .button(tr.t("Notes…"))
        .on_hover_text(tr.t("Download, list and comment on OSM notes"))
        .clicked()
    {
        app.open_notes_dialog();
    }
    let count = app.services.notes.visible_notes().len();
    ui.label(
        RichText::new(format!("{count} {}", tr.t("note(s) in the current view")))
            .weak()
            .size(12.0),
    );
}

fn validator_section(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if ui
        .button(tr.t("Validator…"))
        .on_hover_text(tr.t("Run the data checks and list their findings"))
        .clicked()
    {
        app.open_validator();
    }
    let errors = app.validator.error_count();
    let warnings = app.validator.warning_count();
    ui.label(
        RichText::new(format!("{errors} {}, {warnings} {}", tr.t("error(s)"), tr.t("warning(s)")))
            .weak()
            .size(12.0),
    );
}

/// Node, way and relation counts shown in a layer row's Info menu.
fn info_counts(app: &RosmApp, index: usize) -> (usize, usize, usize) {
    if index == app.data_layers.active {
        return app.live_counts();
    }
    app.data_layers
        .items
        .get(index)
        .and_then(|layer| layer.editor())
        .map(|editor| crate::osm::live_counts(&editor.data))
        .unwrap_or((0, 0, 0))
}

fn layer_list(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let active = app.data_layers.active;
    let count = app.data_layers.len();
    let mut switch = None;
    let mut remove = None;
    let mut visibility = None;
    let mut merge = None;
    let mut visibility_changed = false;
    for index in 0..count {
        let (name, dirty, detail, mut visible) = {
            let layer = &app.data_layers.items[index];
            (
                layer.name.clone(),
                if index == active { app.dirty } else { layer.dirty },
                layer
                    .source
                    .as_ref()
                    .map(|source| source.display().to_string())
                    .unwrap_or_else(|| tr.t("Unsaved OSM data").to_owned()),
                layer.visible,
            )
        };
        let is_active = index == active;
        let title = if dirty {
            format!("{name} •")
        } else {
            name
        };
        let counts = info_counts(app, index);
        ui.horizontal(|ui| {
            if ui
                .checkbox(&mut visible, tr.t(""))
                .on_hover_text(tr.t("Show or hide this layer on the map"))
                .changed()
            {
                visibility = Some((index, visible));
            }
            let label = if is_active {
                RichText::new(title).strong()
            } else {
                RichText::new(title)
            };
            let response = ui
                .selectable_label(is_active, label)
                .on_hover_text(format!("{detail}\n{}", tr.t("Click to make this the active layer")));
            response.context_menu(|ui| {
                ui.label(RichText::new(tr.t("Info")).strong());
                ui.label(format!("{}: {}", tr.t("Nodes"), counts.0));
                ui.label(format!("{}: {}", tr.t("Ways"), counts.1));
                ui.label(format!("{}: {}", tr.t("Relations"), counts.2));
                ui.separator();
                // The Nodes/Ways rows used to sit under the layer; they are
                // visibility toggles, so they live in the Info menu too.
                visibility_changed |= ui
                    .checkbox(&mut app.map.show_nodes, tr.t("Nodes"))
                    .changed();
                visibility_changed |= ui
                    .checkbox(&mut app.map.show_ways, tr.t("Ways"))
                    .changed();
            });
            if response.clicked() {
                switch = Some(index);
            }
            if !is_active
                && ui
                    .small_button(tr.t("⤵"))
                    .on_hover_text(tr.t("Merge this layer into the active one"))
                    .clicked()
            {
                merge = Some(index);
            }
            if ui
                .small_button(tr.t("×"))
                .on_hover_text(tr.t("Remove this layer (its unsaved edits are discarded)"))
                .clicked()
            {
                remove = Some(index);
            }
        });
    }
    if visibility_changed {
        app.remember_ui_settings();
    }
    if let Some((index, visible)) = visibility {
        app.set_data_layer_visible(index, visible);
    }
    if let Some(index) = switch {
        app.switch_data_layer(index);
    }
    if let Some(index) = remove {
        app.remove_data_layer(index);
    }
    if let Some(index) = merge {
        if let Err(error) = app.merge_data_layer(index) {
            app.shell.set_status(error);
        }
    }
    extra_layers(app, ui);
    ui.horizontal(|ui| {
        if ui
            .small_button(tr.t("+ Data"))
            .on_hover_text(tr.t("Add an empty OSM data layer"))
            .clicked()
        {
            app.add_data_layer();
        }
        if ui
            .small_button(tr.t("+ Imagery"))
            .on_hover_text(tr.t("Add a tile background"))
            .clicked()
        {
            app.layers.imagery_dialog = true;
            app.layers.error = None;
        }
        if ui
            .small_button(tr.t("+ GPX"))
            .on_hover_text(tr.t("Import a GPX track"))
            .clicked()
        {
            app.layers.gpx_dialog = true;
            app.layers.error = None;
        }
    });
    if ui
        .button(tr.t("Fit to data"))
        .on_hover_text(tr.t("Frame all loaded data (F)"))
        .clicked()
    {
        app.request_fit();
    }
}

/// The imagery/GPX layers under the OSM data layers, with their toggles and
/// remove buttons.
fn extra_layers(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let mut remove = None;
    let mut convert = None;
    for (index, layer) in app.layers.items.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            let mut visible = layer.visible();
            if ui
                .checkbox(&mut visible, layer.name())
                .on_hover_text(format!("{} {}: {}", tr.t(layer.kind_label()), tr.t("layer"), layer.detail()))
                .changed()
            {
                layer.set_visible(visible);
            }
            if matches!(layer, Layer::Imagery(_)) {
                ui.label(RichText::new(layer.kind_label()).weak().size(10.5));
            }
            if matches!(layer, Layer::Gpx(_))
                && ui
                    .small_button(tr.t("→"))
                    .on_hover_text(tr.t("Convert this GPX layer into OSM data"))
                    .clicked()
            {
                convert = Some(index);
            }
            if ui
                .small_button(tr.t("×"))
                .on_hover_text(tr.t("Remove this layer"))
                .clicked()
            {
                remove = Some(index);
            }
        });
        if let Layer::Imagery(imagery) = layer {
            if let Some(error) = imagery.last_error.clone() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("{}: {error}", tr.t("Tile failed")))
                            .color(ui.visuals().error_fg_color)
                            .size(11.0),
                    );
                    if ui
                        .small_button(tr.t("Retry"))
                        .on_hover_text(tr.t("Forget the cached tiles and fetch them again"))
                        .clicked()
                    {
                        imagery.retry_tiles();
                    }
                });
            }
            egui::CollapsingHeader::new(RichText::new(tr.t("Adjust")).weak().size(12.0))
                .id_salt(("imagery-adjust", index))
                .show(ui, |ui| {
                    ui.add(
                        egui::Slider::new(&mut imagery.opacity, 0.0..=1.0)
                            .text(tr.t("Opacity"))
                            .fixed_decimals(2),
                    );
                    ui.add(
                        egui::Slider::new(&mut imagery.adjustment.brightness, -1.0..=1.0)
                            .text(tr.t("Brightness"))
                            .fixed_decimals(2),
                    );
                    ui.add(
                        egui::Slider::new(&mut imagery.adjustment.contrast, 0.0..=2.0)
                            .text(tr.t("Contrast"))
                            .fixed_decimals(2),
                    );
                    ui.add(
                        egui::Slider::new(&mut imagery.adjustment.gamma, 0.1..=3.0)
                            .text(tr.t("Gamma"))
                            .fixed_decimals(2),
                    );
                    if ui.small_button(tr.t("Reset")).clicked() {
                        imagery.reset_adjustment();
                    }
                });
            egui::CollapsingHeader::new(RichText::new(tr.t("Imagery offset")).weak().size(12.0))
                .id_salt(("imagery-offset", index))
                .default_open(true)
                .show(ui, |ui| {
                    ui.label(format!(
                        "{}: E {:+.1} m, N {:+.1} m",
                        tr.t("Offset"),
                        imagery.offset.east,
                        imagery.offset.north
                    ));
                    // Shift makes every nudge ten times larger.
                    let step = if ui.input(|input| input.modifiers.shift) {
                        10.0
                    } else {
                        1.0
                    };
                    ui.horizontal(|ui| {
                        if ui
                            .small_button("←")
                            .on_hover_text(format!("{} ({step} m)", tr.t("Move imagery west")))
                            .clicked()
                        {
                            imagery.nudge_offset(-step, 0.0);
                        }
                        if ui
                            .small_button("↑")
                            .on_hover_text(format!("{} ({step} m)", tr.t("Move imagery north")))
                            .clicked()
                        {
                            imagery.nudge_offset(0.0, step);
                        }
                        if ui
                            .small_button("↓")
                            .on_hover_text(format!("{} ({step} m)", tr.t("Move imagery south")))
                            .clicked()
                        {
                            imagery.nudge_offset(0.0, -step);
                        }
                        if ui
                            .small_button("→")
                            .on_hover_text(format!("{} ({step} m)", tr.t("Move imagery east")))
                            .clicked()
                        {
                            imagery.nudge_offset(step, 0.0);
                        }
                        if ui
                            .small_button(tr.t("Reset"))
                            .on_hover_text(tr.t("Set the imagery offset back to zero"))
                            .clicked()
                        {
                            imagery.reset_offset();
                        }
                    });
                    ui.label(
                        RichText::new(tr.t(
                            "Ctrl+drag the map to move this imagery only; Shift nudges 10 m",
                        ))
                        .weak()
                        .size(11.0),
                    );
                });
        }
    }
    if let Some(index) = convert {
        app.open_gpx_merge_dialog(index);
    }
    if let Some(index) = remove {
        app.layers.remove(index);
    }
}

fn data_tree(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let (nodes, ways, relations) = app.live_counts();
    let RosmApp { editor, shell, .. } = app;
    let data = &editor.data;
    let selection = &mut shell.selection;
    let status = &mut shell.status;

    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let total = nodes + ways + relations;
            CollapsingHeader::new(RichText::new(format!("{} ({total} {})", tr.t("OSM data"), tr.t("primitives"))).strong())
                .id_salt("osm_data_tree")
                .default_open(true)
                .show(ui, |ui| {
                    primitive_section(
                        ui,
                        tr,
                        tr.t("Nodes"),
                        nodes,
                        selection,
                        status,
                        data.nodes
                            .values()
                            .filter(|node| !node.deleted)
                            .map(|node| (PrimitiveRef::Node(node.id), node_label(node, tr))),
                    );
                    primitive_section(
                        ui,
                        tr,
                        tr.t("Ways"),
                        ways,
                        selection,
                        status,
                        data.ways
                            .values()
                            .filter(|way| !way.deleted)
                            .map(|way| (PrimitiveRef::Way(way.id), way_label(way, tr))),
                    );
                    primitive_section(
                        ui,
                        tr,
                        tr.t("Relations"),
                        relations,
                        selection,
                        status,
                        data.relations
                            .values()
                            .filter(|relation| !relation.deleted)
                            .map(|relation| {
                                (
                                    PrimitiveRef::Relation(relation.id),
                                    relation_label(relation, tr),
                                )
                            }),
                    );
                });
        });
}

fn primitive_section(
    ui: &mut egui::Ui,
    tr: crate::i18n::Language,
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
                ui.label(RichText::new(tr.t("none")).weak());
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
                            *status = format!("{} {}", tr.t("Selected"), primitive.label());
                        }
                    }
                });
        });
}

fn node_label(node: &Node, tr: crate::i18n::Language) -> String {
    with_tags(format!("{} {}", tr.t("Node"), node.id), &node.tags)
}

fn way_label(way: &Way, tr: crate::i18n::Language) -> String {
    let suffix = if way.is_closed() {
        format!("{} {}, closed", way.nodes.len(), tr.t("nodes"))
    } else {
        format!("{} {}", way.nodes.len(), tr.t("nodes"))
    };
    with_tags(format!("{} {} ({suffix})", tr.t("Way"), way.id), &way.tags)
}

fn relation_label(relation: &Relation, tr: crate::i18n::Language) -> String {
    with_tags(
        format!(
            "{} {} ({} {})",
            tr.t("Relation"),
            relation.id,
            relation.members.len(),
            tr.t("members")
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

fn tags_contents(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    app.ensure_tags();
    match app.shell.selection.single() {
        Some(primitive) => show_primitive(app, ui, primitive),
        None if app.shell.selection.len() > 1 => multi_inspector(app, ui),
        None => empty_inspector(ui, tr),
    }
}

fn show_primitive(app: &mut RosmApp, ui: &mut egui::Ui, primitive: PrimitiveRef) {
    let tr = app.shell.language;
    ui.horizontal(|ui| {
        ui.label(RichText::new(primitive.label()).strong());
        if ui
            .small_button(tr.t("Clear"))
            .on_hover_text(tr.t("Clear the selection (Esc)"))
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
            None => missing(ui, primitive, tr),
        },
        PrimitiveRef::Way(id) => match app.data().way(id) {
            Some(way) => {
                let shape = if way.is_closed() { "closed" } else { "open" };
                ui.label(format!("{} {}, {shape}", way.nodes.len(), tr.t("nodes")));
            }
            None => missing(ui, primitive, tr),
        },
        PrimitiveRef::Relation(id) => match app.data().relation(id) {
            Some(relation) => {
                let count = relation.members.len();
                ui.label(format!("{count} {}", tr.t("members")));
                if ui
                    .button(tr.t("Edit relation…"))
                    .on_hover_text(tr.t("Open the member table"))
                    .clicked()
                {
                    app.open_relation_editor(id);
                }
            }
            None => missing(ui, primitive, tr),
        },
    }
    ui.add_space(4.0);
    tag_editor(app, ui);
}

const TAG_ROW_HEIGHT: f32 = 24.0;

fn tag_table_width(ui: &egui::Ui) -> (f32, f32) {
    let total = ui.available_width().max(160.0);
    let key = (total * 0.42).round().clamp(70.0, (total - 80.0).max(70.0));
    (key, (total - key).max(80.0))
}

fn tag_grid_stroke(ui: &egui::Ui) -> egui::Stroke {
    egui::Stroke::new(
        1.0,
        ui.visuals().widgets.noninteractive.bg_stroke.color,
    )
}

fn sort_arrow(sort: Option<(TagField, bool)>, field: TagField) -> &'static str {
    match sort {
        Some((current, true)) if current == field => " (asc)",
        Some((current, false)) if current == field => " (desc)",
        _ => "",
    }
}

fn tag_header_cell(
    ui: &mut egui::Ui,
    rect: Rect,
    label: &str,
    hover: &str,
) -> bool {
    let mut clicked = false;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            clicked = ui
                .add_sized(
                    rect.size(),
                    egui::Button::new(RichText::new(label).strong()).frame(false),
                )
                .on_hover_text(hover)
                .clicked();
        },
    );
    clicked
}

fn tag_header(
    ui: &mut egui::Ui,
    key_width: f32,
    value_width: f32,
    sort: Option<(TagField, bool)>,
    tr: crate::i18n::Language,
) -> Option<TagField> {
    let total_width = key_width + value_width;
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(total_width, TAG_ROW_HEIGHT), Sense::hover());
    ui.painter()
        .rect_filled(rect, 0.0, ui.visuals().widgets.inactive.weak_bg_fill);
    let key_rect = Rect::from_min_max(rect.min, Pos2::new(rect.min.x + key_width, rect.max.y));
    let value_rect = Rect::from_min_max(
        Pos2::new(rect.min.x + key_width, rect.min.y),
        rect.max,
    );
    let key_label = format!("{}{}", tr.t("Tag"), sort_arrow(sort, TagField::Key));
    let value_label = format!("{}{}", tr.t("Value"), sort_arrow(sort, TagField::Value));
    let key_clicked = tag_header_cell(ui, key_rect, &key_label, tr.t("Sort by tag"));
    let value_clicked = tag_header_cell(ui, value_rect, &value_label, tr.t("Sort by value"));
    let stroke = tag_grid_stroke(ui);
    ui.painter().hline(rect.x_range(), rect.max.y, stroke);
    ui.painter().vline(rect.min.x + key_width, rect.y_range(), stroke);
    if key_clicked {
        Some(TagField::Key)
    } else if value_clicked {
        Some(TagField::Value)
    } else {
        None
    }
}

fn tag_text_cell(
    ui: &mut egui::Ui,
    rect: Rect,
    text: &mut String,
    id: egui::Id,
    hint: &str,
    mono: bool,
) -> egui::Response {
    let mut response = None;
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            let mut edit = TextEdit::singleline(text)
                .id(id)
                .frame(egui::Frame::NONE)
                .margin(Margin::symmetric(4, 2))
                .desired_width(rect.width());
            if mono {
                edit = edit.font(egui::TextStyle::Monospace);
            }
            if !hint.is_empty() {
                edit = edit.hint_text(hint);
            }
            response = Some(ui.add_sized(rect.size(), edit));
        },
    );
    response.expect("a tag cell draws")
}

fn tag_label_cell(ui: &mut egui::Ui, rect: Rect, text: &str, hover: Option<String>) {
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            let label = ui.add(
                egui::Label::new(RichText::new(text).monospace().size(12.5)).truncate(),
            );
            if let Some(hover) = hover {
                label.on_hover_text(hover);
            }
        },
    );
}

pub(crate) fn tag_editor(app: &mut RosmApp, ui: &mut egui::Ui) {
    tag_editor_salted(app, ui, "tags");
}

/// [`tag_editor`] with an id salt, so the table can also live in a window
/// (the relation editor) without clashing with the dock's widget ids.
pub(crate) fn tag_editor_salted(app: &mut RosmApp, ui: &mut egui::Ui, salt: &'static str) {
    let tr = app.shell.language;
    ui.label(RichText::new(tr.t("Tags")).strong());
    let data_keys = TagSuggestions::data_keys(app.data());
    let data_pairs = crate::tags::data_tag_pairs(app.data());
    let mut edit: Option<TagEdit> = None;
    // Which text field is focused while the table is drawn.
    let mut focus: Option<(usize, TagField, String, String)> = None;
    let (key_width, value_width) = tag_table_width(ui);
    if let Some(field) = tag_header(ui, key_width, value_width, app.tags.sort, tr) {
        app.tags.sort_by(field);
    }
    {
        let editor = &mut app.tags;
        let stroke = tag_grid_stroke(ui);
        let stripe = ui.visuals().faint_bg_color;
        let total_width = key_width + value_width;
        for index in 0..editor.rows.len() {
            let (row_rect, _) =
                ui.allocate_exact_size(egui::vec2(total_width, TAG_ROW_HEIGHT), Sense::hover());
            if index % 2 == 1 {
                ui.painter().rect_filled(row_rect, 0.0, stripe);
            }
            let key_rect = Rect::from_min_max(
                Pos2::new(row_rect.min.x + 1.0, row_rect.min.y),
                Pos2::new(row_rect.min.x + key_width, row_rect.max.y),
            );
            let value_rect = Rect::from_min_max(
                Pos2::new(row_rect.min.x + key_width + 1.0, row_rect.min.y),
                Pos2::new(row_rect.max.x - 1.0, row_rect.max.y),
            );
            let row = &mut editor.rows[index];
            let key_response = tag_text_cell(
                ui,
                key_rect,
                &mut row.key,
                egui::Id::new((salt, "tag-key", index)),
                "",
                true,
            );
            let value_response = tag_text_cell(
                ui,
                value_rect,
                &mut row.value,
                egui::Id::new((salt, "tag-value", index)),
                "",
                false,
            );
            ui.painter().hline(row_rect.x_range(), row_rect.max.y, stroke);
            ui.painter()
                .vline(row_rect.min.x + key_width, row_rect.y_range(), stroke);

            if key_response.has_focus() {
                focus = Some((index, TagField::Key, String::new(), row.key.clone()));
            }
            if value_response.has_focus() {
                focus = Some((index, TagField::Value, row.key.clone(), row.value.clone()));
            }
            let enter = value_response.has_focus()
                && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if enter || value_response.lost_focus() {
                if let Some(committed) = editor.commit_row(index) {
                    edit = Some(committed);
                }
            }
        }

        let new_index = editor.rows.len();
        let (row_rect, _) =
            ui.allocate_exact_size(egui::vec2(total_width, TAG_ROW_HEIGHT), Sense::hover());
        let key_rect = Rect::from_min_max(
            Pos2::new(row_rect.min.x + 1.0, row_rect.min.y),
            Pos2::new(row_rect.min.x + key_width, row_rect.max.y),
        );
        let value_rect = Rect::from_min_max(
            Pos2::new(row_rect.min.x + key_width + 1.0, row_rect.min.y),
            Pos2::new(row_rect.max.x - 1.0, row_rect.max.y),
        );
        let key_response = tag_text_cell(
            ui,
            key_rect,
            &mut editor.new_key,
            egui::Id::new((salt, "tag-new-key")),
            "key",
            true,
        );
        let value_response = tag_text_cell(
            ui,
            value_rect,
            &mut editor.new_value,
            egui::Id::new((salt, "tag-new-value")),
            "value",
            false,
        );
        ui.painter().hline(row_rect.x_range(), row_rect.max.y, stroke);
        ui.painter()
            .vline(row_rect.min.x + key_width, row_rect.y_range(), stroke);
        let enter_in_value =
            value_response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let enter_in_key =
            key_response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if key_response.has_focus() {
            focus = Some((
                new_index,
                TagField::Key,
                String::new(),
                editor.new_key.clone(),
            ));
        }
        if value_response.has_focus() {
            focus = Some((
                new_index,
                TagField::Value,
                editor.new_key.clone(),
                editor.new_value.clone(),
            ));
        }
        if enter_in_key && !editor.new_key.trim().is_empty() {
            ui.memory_mut(|memory| memory.request_focus(egui::Id::new((salt, "tag-new-value"))));
        }
        ui.add_space(3.0);
        if ui
            .button(tr.t("Add tag"))
            .on_hover_text(tr.t("Add the key and value above (Enter in the value does the same)"))
            .clicked()
            || enter_in_value
        {
            if let Some(added) = editor.take_new() {
                edit = Some(added);
                // Leave a fresh row ready for the next tag.
                ui.memory_mut(|memory| memory.request_focus(egui::Id::new((salt, "tag-new-key"))));
            }
        }
        if editor.rows.is_empty() {
            ui.label(RichText::new(tr.t("No tags on this primitive.")).weak());
        }
    }

    // Completion for the focused field: click a suggestion to fill it in.
    if let Some((index, field, key, text)) = focus {
        let suggestions = &app.tag_suggestions;
        let candidates = match field {
            TagField::Key => suggestions.key_candidates(&text, &data_keys),
            TagField::Value => {
                let values: Vec<String> = data_pairs
                    .iter()
                    .filter(|(pair_key, _)| *pair_key == key)
                    .map(|(_, value)| value.clone())
                    .collect();
                suggestions.value_candidates(&key, &text, &values)
            }
        };
        if !candidates.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(tr.t("Suggest:")).weak().size(11.5));
                for candidate in candidates {
                    if ui.small_button(&candidate).clicked() {
                        let row = if index < app.tags.rows.len() {
                            Some(&mut app.tags.rows[index])
                        } else {
                            None
                        };
                        match (field, row) {
                            (TagField::Key, Some(row)) => row.key = candidate,
                            (TagField::Value, Some(row)) => row.value = candidate,
                            (TagField::Key, None) => app.tags.new_key = candidate,
                            (TagField::Value, None) => app.tags.new_value = candidate,
                        }
                    }
                }
            });
        }
    }

    // Recent tags: click to apply one to the selection.
    let recent = app.tag_suggestions.recent.clone();
    if !recent.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tr.t("Recent:")).weak().size(11.5));
            for (key, value) in &recent {
                if ui
                    .small_button(format!("{key}={value}"))
                    .on_hover_text(tr.t("Apply to the selection"))
                    .clicked()
                {
                    app.apply_recent_tag(key, value);
                }
            }
            if ui.small_button(tr.t("clear")).clicked() {
                app.clear_recent_tags();
            }
        });
    }

    if let Some(edit) = edit {
        app.apply_tag_edit(edit);
    }
}

fn multi_inspector(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    ui.add_space(4.0);
    ui.label(RichText::new(format!("{} {}", app.shell.selection.len(), tr.t("primitives selected"))).strong());
    ui.add_space(4.0);
    for primitive in app.shell.selection.items() {
        ui.label(RichText::new(primitive.label()).monospace());
    }
    ui.add_space(8.0);
    if ui
        .button(tr.t("Create relation from selection"))
        .on_hover_text(tr.t("Put every selected primitive in a new relation"))
        .clicked()
    {
        app.create_relation_from_selection();
    }
    ui.add_space(4.0);

    ensure_multi_tags(app);
    multi_tag_editor(app, ui);
    ui.add_space(8.0);
    ui.label(
        RichText::new(tr.t(
            "Delete removes all of them. Click a single primitive (or shift-click to \
             narrow the selection) to edit its tags one by one.",
        ))
        .weak(),
    );
}

fn ensure_multi_tags(app: &mut RosmApp) {
    let selection = app.shell.selection.items().to_vec();
    app.multi_tags.ensure(&app.editor.data, &selection);
}

fn multi_tag_editor(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    ui.label(RichText::new(tr.t("Tags (all selected)")).strong());
    let mut edit: Option<crate::tags::MultiTagEdit> = None;
    let (key_width, value_width) = tag_table_width(ui);
    if let Some(field) = tag_header(ui, key_width, value_width, app.multi_tags.sort, tr) {
        app.multi_tags.sort_by(field);
    }
    {
        let editor = &mut app.multi_tags;
        let stroke = tag_grid_stroke(ui);
        let stripe = ui.visuals().faint_bg_color;
        let total_width = key_width + value_width;
        for index in 0..editor.rows.len() {
            let (row_rect, _) =
                ui.allocate_exact_size(egui::vec2(total_width, TAG_ROW_HEIGHT), Sense::hover());
            if index % 2 == 1 {
                ui.painter().rect_filled(row_rect, 0.0, stripe);
            }
            let key_rect = Rect::from_min_max(
                Pos2::new(row_rect.min.x + 4.0, row_rect.min.y),
                Pos2::new(row_rect.min.x + key_width, row_rect.max.y),
            );
            let value_rect = Rect::from_min_max(
                Pos2::new(row_rect.min.x + key_width + 1.0, row_rect.min.y),
                Pos2::new(row_rect.max.x - 1.0, row_rect.max.y),
            );
            let total = editor.total();
            let row = &mut editor.rows[index];
            let key = row.key.clone();
            let hover = tr.tf(
                "{0}: {1} of {2} selected primitives have this key",
                &[&key, &row.present, &total],
            );
            tag_label_cell(ui, key_rect, &key, Some(hover));
            let hint = match &row.common {
                Some(_) => "",
                None if row.present > 1 => "mixed values",
                None => "some primitives only",
            };
            let response = tag_text_cell(
                ui,
                value_rect,
                &mut row.value,
                egui::Id::new(("multi-tag-value", index)),
                hint,
                false,
            );
            ui.painter().hline(row_rect.x_range(), row_rect.max.y, stroke);
            ui.painter()
                .vline(row_rect.min.x + key_width, row_rect.y_range(), stroke);
            let enter =
                response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if enter || response.lost_focus() {
                if let Some(committed) = editor.commit_row(index) {
                    edit = Some(committed);
                }
            }
        }
        let (row_rect, _) =
            ui.allocate_exact_size(egui::vec2(total_width, TAG_ROW_HEIGHT), Sense::hover());
        let key_rect = Rect::from_min_max(
            Pos2::new(row_rect.min.x + 1.0, row_rect.min.y),
            Pos2::new(row_rect.min.x + key_width, row_rect.max.y),
        );
        let value_rect = Rect::from_min_max(
            Pos2::new(row_rect.min.x + key_width + 1.0, row_rect.min.y),
            Pos2::new(row_rect.max.x - 1.0, row_rect.max.y),
        );
        let key_response = tag_text_cell(
            ui,
            key_rect,
            &mut editor.new_key,
            egui::Id::new("multi-tag-new-key"),
            "key",
            true,
        );
        let new_value = tag_text_cell(
            ui,
            value_rect,
            &mut editor.new_value,
            egui::Id::new("multi-tag-new-value"),
            "value",
            false,
        );
        ui.painter().hline(row_rect.x_range(), row_rect.max.y, stroke);
        ui.painter()
            .vline(row_rect.min.x + key_width, row_rect.y_range(), stroke);
        let enter_in_value =
            new_value.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let enter_in_key =
            key_response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if enter_in_key && !editor.new_key.trim().is_empty() {
            ui.memory_mut(|memory| memory.request_focus(egui::Id::new("multi-tag-new-value")));
        }
        ui.add_space(3.0);
        if ui
            .button(tr.t("Add to all"))
            .on_hover_text(tr.t("Set the key and value above on every selected primitive"))
            .clicked()
            || enter_in_value
        {
            if let Some(added) = editor.take_new() {
                edit = Some(added);
                ui.memory_mut(|memory| memory.request_focus(egui::Id::new("multi-tag-new-key")));
            }
        }
        if editor.rows.is_empty() {
            ui.label(RichText::new(tr.t("No tags on the selection.")).weak());
        }
    }
    if let Some(edit) = edit {
        app.apply_multi_tag_edit(edit);
    }
}

fn empty_inspector(ui: &mut egui::Ui, tr: crate::i18n::Language) {
    ui.add_space(12.0);
    ui.label(RichText::new(tr.t("Nothing selected")).strong());
    ui.add_space(4.0);
    ui.label(tr.t(
        "Click a node or way on the map, or pick a primitive in the Layers dock, \
         to inspect and edit its tags.",
    ));
    ui.add_space(12.0);
    ui.separator();
    ui.label(RichText::new(tr.t("Map")).strong());
    ui.label(RichText::new(tr.t("Drag to pan · wheel to zoom · F to fit")).weak());
    ui.label(RichText::new(tr.t("Way tool: click nodes · Enter finishes · Esc keeps what is drawn")).weak());
}

fn missing(ui: &mut egui::Ui, primitive: PrimitiveRef, tr: crate::i18n::Language) {
    ui.label(
        RichText::new(format!(
            "{} {}",
            primitive.label(),
            tr.t("is no longer in the data set.")
        ))
        .weak(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsed_dock_tab_is_only_title_height() {
        let size = dock_tab_size(egui::vec2(32.0, 14.0));
        assert_eq!(size.x, 44.0);
        assert_eq!(size.y, 22.0);
        // A full-height side strip would be hundreds of points tall.
        assert!(size.y <= 24.0);
    }

    #[test]
    fn layer_info_counts_come_from_each_layer() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='0' lon='0'/><node id='2' lat='1' lon='1'/><way id='10'><nd ref='1'/><nd ref='2'/></way></osm>",
        ));
        assert_eq!(info_counts(&app, 0), (2, 1, 0));
        app.add_data_layer();
        assert_eq!(app.data_layers.active, 1);
        // The now-inactive first layer is read from its own editor.
        assert_eq!(info_counts(&app, 0), (2, 1, 0));
        assert_eq!(info_counts(&app, 1), (0, 0, 0));
        assert_eq!(info_counts(&app, 9), (0, 0, 0));
    }

    fn collect_text(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text(shape, out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn a_layer_row_lists_no_node_or_way_rows() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='0' lon='0'/><node id='2' lat='1' lon='1'/><way id='10'><nd ref='1'/><nd ref='2'/></way></osm>",
        ));
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(320.0, 600.0),
        ));
        let mut output = ctx.run_ui(input, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| layer_list(&mut app, ui));
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        // The Nodes/Ways rows (and their counts) belong to the Info menu now.
        assert!(
            !texts.iter().any(|text| text == "Nodes" || text == "Ways"),
            "layer row still lists primitive rows: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text.contains("(2)") || text.contains("(1)")),
            "layer row still lists counts: {texts:?}"
        );
        assert!(
            !texts.is_empty(),
            "the layer list rendered nothing: {texts:?}"
        );
    }

    #[test]
    fn the_minimized_tab_offers_an_explicit_extend_affordance() {
        let text = dock_tab_text(crate::i18n::Language::english());
        assert!(text.ends_with("<<"), "{text}");
        assert!(text.starts_with("Dock"), "{text}");
    }
}
