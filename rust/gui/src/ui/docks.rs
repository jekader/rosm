//! The right dock: layers, tags and the optional tool sections, in JOSM order.

use egui::{CollapsingHeader, Margin, Pos2, Rect, RichText, ScrollArea, Sense, TextEdit};

use super::DockSection;
use super::icons;
use super::theme;
use crate::app::RosmApp;
use crate::layer_dock::{self, LayerKind, LayerRef, LayerRow};
use crate::layers::Layer;
use crate::osm::{Member, Node, PrimitiveRef, Relation, Tags, Way};
use crate::relations::{ParentGroup, RelationSummary, member_matches};
use crate::tags::{TagEdit, TagField, TagSuggestions};
use crate::tools::Selection;

pub fn show_right(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let scale = app.shell.chrome_scale();
    if !app.shell.right_dock_open {
        dock_tab(app, ui);
        return;
    }
    let sections: Vec<DockSection> = DockSection::ALL
        .into_iter()
        .filter(|section| section.is_open(&app.shell))
        .collect();
    // The dock mirrors to the left edge in RTL; the map keeps its world
    // orientation and only the panels swap sides.
    let panel = if app.shell.is_rtl() {
        egui::Panel::left("right_dock")
    } else {
        egui::Panel::right("right_dock")
    };
    panel
        .frame(
            egui::Frame::new()
                .fill(theme::dock_bg(ui.visuals().dark_mode))
                .inner_margin(theme::scaled_margin(app.shell.font_size, Margin::same(8))),
        )
        .resizable(true)
        .default_size(300.0 * scale)
        .min_size(240.0 * scale)
        .max_size(520.0 * scale)
        .show(ui, |ui| {
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.label(RichText::new(tr.t("Dock")).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button(tr.t(">>"))
                        .on_hover_text(tr.t("Minimize the dock (View -> Panels -> Right dock)"))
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
                        dock_section(app, ui, section);
                    }
                });
        });
}

/// The collapsed right dock: a small folder tab on the right edge, only as
/// tall as its title text. Clicking it reopens the dock; there is no separate
/// toolbar toggle any more.
#[cfg(test)]
fn dock_tab_size(text: egui::Vec2) -> egui::Vec2 {
    dock_tab_size_scaled(text, 1.0)
}

/// [`dock_tab_size`] at a UI scale.
fn dock_tab_size_scaled(text: egui::Vec2, scale: f32) -> egui::Vec2 {
    egui::vec2(text.x + 12.0 * scale, text.y + 8.0 * scale)
}

/// The minimized tab's text: the dock name plus the explicit extend affordance.
fn dock_tab_text(tr: crate::i18n::Language) -> String {
    format!("{} <<", tr.t("Dock"))
}

fn dock_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let dark = ui.visuals().dark_mode;
    let scale = app.shell.chrome_scale();
    let font = egui::FontId::proportional(10.5 * scale);
    let color = ui.visuals().strong_text_color();
    let text = dock_tab_text(tr);
    let galley = ui
        .painter()
        .layout_no_wrap(text.clone(), font.clone(), color);
    let size = dock_tab_size_scaled(galley.size(), scale);
    egui::Area::new(egui::Id::unique("right_dock_tab"))
        .anchor(
            if app.shell.is_rtl() {
                egui::Align2::LEFT_TOP
            } else {
                egui::Align2::RIGHT_TOP
            },
            if app.shell.is_rtl() {
                egui::vec2(4.0, 6.0) * scale
            } else {
                egui::vec2(-4.0, 6.0) * scale
            },
        )
        .fade_in(false)
        .show(ui.ctx(), |ui| {
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            let painter = ui.painter();
            painter.rect_filled(rect, 4.0 * scale, theme::dock_bg(dark));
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
        DockSection::Relations => relations_section(app, ui),
        DockSection::DataBrowser => data_tree(app, ui),
        DockSection::Changesets => changesets_section(app, ui),
        DockSection::Notes => notes_section(app, ui),
        DockSection::Validator => validator_section(app, ui),
    }
}

/// One dock section: the title sits on its own background (a step away from
/// both the dock and the section body) and a separator closes the body, so
/// two adjacent items (Tags then Relations, say) never run into each other.
fn dock_section(app: &mut RosmApp, ui: &mut egui::Ui, section: DockSection) {
    let tr = app.shell.language;
    let dark = ui.visuals().dark_mode;
    let scale = app.shell.chrome_scale();
    let label = match section {
        DockSection::Relations => tr.t("Relations").to_owned(),
        _ => tr.t(section.label()).to_owned(),
    };
    let header_bg = theme::dock_header_bg(dark);
    let border = egui::Stroke::new(1.0, theme::dock_section_border(dark));
    // The header draws itself with the inactive widget visuals; give it the
    // dock title colours for this one collapsing header and restore them as
    // soon as the body starts, so section widgets keep the normal theme.
    let previous = ui.visuals().clone();
    ui.visuals_mut().collapsing_header_frame = true;
    ui.visuals_mut().widgets.inactive.weak_bg_fill = header_bg;
    ui.visuals_mut().widgets.inactive.bg_fill = header_bg;
    ui.visuals_mut().widgets.inactive.bg_stroke = border;
    ui.visuals_mut().widgets.hovered.weak_bg_fill = header_bg.gamma_multiply(1.15);
    ui.visuals_mut().widgets.hovered.bg_fill = header_bg.gamma_multiply(1.15);
    ui.visuals_mut().widgets.hovered.bg_stroke = egui::Stroke::new(1.0, theme::ACCENT);
    ui.visuals_mut().widgets.open.weak_bg_fill = header_bg;
    ui.visuals_mut().widgets.open.bg_fill = header_bg;
    ui.visuals_mut().widgets.open.bg_stroke = border;
    CollapsingHeader::new(RichText::new(label).strong())
        .id_salt(("dock-section", section.label()))
        .default_open(true)
        .show(ui, |ui| {
            ui.visuals_mut().widgets = previous.widgets.clone();
            ui.visuals_mut().collapsing_header_frame = previous.collapsing_header_frame;
            section_contents(app, ui, section);
        });
    ui.visuals_mut().widgets = previous.widgets;
    ui.visuals_mut().collapsing_header_frame = previous.collapsing_header_frame;
    ui.separator();
    ui.add_space(2.0 * scale);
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
                RichText::new(format!(
                    "{} {} ({state}{count})",
                    tr.t("Changeset"),
                    changeset.id
                ))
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
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        if ui
            .button(tr.t("Download notes in view"))
            .on_hover_text(tr.t("Fetch the OSM notes of the visible map"))
            .clicked()
        {
            app.download_notes();
        }
        if ui
            .button(tr.t("Notes…"))
            .on_hover_text(tr.t("The notes window: download and create notes"))
            .clicked()
        {
            app.open_notes_dialog();
        }
        if ui
            .button(tr.t("Box…"))
            .on_hover_text(tr.t("Drag a box on the map and download its notes"))
            .clicked()
        {
            app.start_notes_box();
        }
    });
    if app.services.notes.notes.is_empty() {
        ui.label(
            RichText::new(tr.t("No notes loaded yet."))
                .weak()
                .size(12.0),
        );
        return;
    }
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        for filter in crate::services::NoteFilter::ALL {
            if ui
                .selectable_label(app.services.notes.mode == filter, tr.t(filter.label()))
                .clicked()
            {
                app.set_note_filter(filter);
            }
        }
    });
    ui.add(
        TextEdit::singleline(&mut app.services.notes.filter)
            .desired_width(f32::INFINITY)
            .hint_text(tr.t("search comment text or author")),
    );
    notes_list(app, ui, 220.0);
}

/// The note rows shared by the dock and the notes window: status colour, id,
/// first comment, age, and the Zoom/Details actions. Rows match the dock's
/// filters.
pub(crate) fn notes_list(app: &mut RosmApp, ui: &mut egui::Ui, max_height: f32) {
    let tr = app.shell.language;
    let now = crate::services::now_secs();
    let rows: Vec<(i64, bool, String, String, usize)> = app
        .services
        .notes
        .visible_notes()
        .into_iter()
        .map(|note| {
            (
                note.id,
                note.is_open(),
                super::services::truncate(note.first_text(), 48),
                app.services.notes.age_label(note, now),
                note.comments.len(),
            )
        })
        .collect();
    let total = app.services.notes.notes.len();
    ui.label(
        RichText::new(format!("{} of {total}", rows.len()))
            .weak()
            .size(11.5),
    );
    if rows.is_empty() {
        ui.label(RichText::new(tr.t("No notes match the filter.")).weak());
        return;
    }
    let mut zoom = None;
    let mut details = None;
    ScrollArea::vertical()
        .id_salt("notes_list")
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for (id, open, text, age, comments) in rows {
                crate::ui::rtl::horizontal(ui, |ui| {
                    let color = if open {
                        crate::map::NOTE_OPEN_COLOR
                    } else {
                        crate::map::NOTE_CLOSED_COLOR
                    };
                    ui.label(RichText::new("*").color(color));
                    let selected = app.services.notes.selected == Some(id);
                    if ui
                        .add(
                            egui::Button::new(format!("#{id} {text}"))
                                .selected(selected)
                                .frame(false)
                                .truncate(),
                        )
                        .on_hover_text(tr.t("Open the note detail"))
                        .clicked()
                    {
                        details = Some(id);
                    }
                });
                crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                    let state = tr.t(if open { "open" } else { "closed" });
                    ui.label(
                        RichText::new(format!("{state} · {age} · {comments}"))
                            .weak()
                            .size(11.0),
                    );
                    if ui
                        .small_button(tr.t("Zoom"))
                        .on_hover_text(tr.t("Centre the map on the note"))
                        .clicked()
                    {
                        zoom = Some(id);
                    }
                    if ui
                        .small_button(tr.t("Details"))
                        .on_hover_text(tr.t("Comments, resolve and reopen"))
                        .clicked()
                    {
                        details = Some(id);
                    }
                });
                ui.separator();
            }
        });
    if let Some(id) = zoom {
        app.select_note(id);
    }
    if let Some(id) = details {
        app.open_note_detail(id);
    }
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
        RichText::new(format!(
            "{errors} {}, {warnings} {}",
            tr.t("error(s)"),
            tr.t("warning(s)")
        ))
        .weak()
        .size(12.0),
    );
}

fn layer_list(app: &mut RosmApp, ui: &mut egui::Ui) {
    let rows = layer_dock::rows(app);
    let dragged = app.layer_dock.drag.as_ref().map(|drag| drag.layer);
    let mut row_rects: Vec<(LayerRef, Rect)> = Vec::new();
    let mut blocked: Vec<Rect> = Vec::new();
    for row in &rows {
        let layout = layer_row(app, ui, row, dragged == Some(row.layer));
        row_rects.push((row.layer, layout.rect));
        blocked.extend(layout.blocked);
    }
    app.layer_dock.row_rects = row_rects.clone();
    app.layer_dock.row_blocked = blocked;
    update_layer_drag(app, ui, &row_rects);
    layer_move_shortcuts(app, ui, &row_rects);
    paint_layer_drag(app, ui, &rows, &row_rects);
    // A scripted menu opens before the dock has row rectangles; place it now.
    if let Some(menu) = app.layer_dock.menu.as_mut()
        && menu.pos.is_none()
    {
        menu.pos = row_rects
            .iter()
            .find(|(layer, _)| *layer == menu.layer)
            .map(|(_, rect)| rect.left_bottom());
    }
    add_layer_buttons(app, ui);
    layer_menu(app, ui);
    layer_info_window(app, ui);
    rename_layer_window(app, ui);
    confirm_delete_window(app, ui);
}

struct LayerRowLayout {
    rect: Rect,
    /// Widgets on the row that keep their own press (checkbox, buttons).
    blocked: Vec<Rect>,
}

/// Starts, tracks and finishes a row drag. The row rectangles are the ones
/// just drawn, so a release lands on the row under the pointer.
fn update_layer_drag(app: &mut RosmApp, ui: &mut egui::Ui, row_rects: &[(LayerRef, Rect)]) {
    let (pointer, pressed, released, down) = ui.input(|input| {
        (
            input.pointer.interact_pos(),
            input.pointer.primary_pressed(),
            input.pointer.primary_released(),
            input.pointer.primary_down(),
        )
    });
    if let Some(drag) = app.layer_dock.drag.as_mut() {
        if drag.scripted {
            return;
        }
        drag.pointer = pointer;
        drag.target = pointer.and_then(|pos| layer_dock::drop_target(row_rects, pos, drag.layer));
    }
    if released || !down {
        if let Some(drag) = app.layer_dock.drag.take()
            && let Some(target) = drag.target
        {
            layer_dock::move_layer_next_to(app, drag.layer, target.layer, target.above);
        }
    }
    if pressed && app.layer_dock.drag.is_none() {
        let Some(pos) = pointer else {
            return;
        };
        if app
            .layer_dock
            .row_blocked
            .iter()
            .any(|rect| rect.contains(pos))
        {
            return;
        }
        if let Some((layer, _)) = row_rects.iter().find(|(_, rect)| rect.contains(pos)) {
            app.layer_dock.drag = Some(layer_dock::LayerDrag {
                layer: *layer,
                pointer: Some(pos),
                target: None,
                scripted: false,
            });
            ui.ctx().request_repaint();
        }
    }
}

/// Ctrl+Shift+Up/Down moves the focused row while the pointer is over the
/// layer list (the dock's keyboard focus follows the click there).
fn layer_move_shortcuts(app: &mut RosmApp, ui: &mut egui::Ui, row_rects: &[(LayerRef, Rect)]) {
    let hovered = ui
        .input(|input| input.pointer.hover_pos())
        .is_some_and(|pos| row_rects.iter().any(|(_, rect)| rect.contains(pos)));
    if !hovered || ui.ctx().egui_wants_keyboard_input() {
        return;
    }
    let shortcut = egui::Modifiers {
        ctrl: true,
        shift: true,
        ..Default::default()
    };
    let layer = app
        .layer_dock
        .keyboard_focus
        .or_else(|| app.layer_dock.menu.map(|menu| menu.layer));
    let Some(layer) = layer else {
        return;
    };
    if ui.input_mut(|input| input.consume_key(shortcut, egui::Key::ArrowUp)) {
        layer_dock::move_layer(app, layer, -1);
    } else if ui.input_mut(|input| input.consume_key(shortcut, egui::Key::ArrowDown)) {
        layer_dock::move_layer(app, layer, 1);
    }
}

/// The drop line and the row ghost following the pointer.
fn paint_layer_drag(
    app: &RosmApp,
    ui: &egui::Ui,
    rows: &[LayerRow],
    row_rects: &[(LayerRef, Rect)],
) {
    let Some(drag) = &app.layer_dock.drag else {
        return;
    };
    let target = drag.target;
    if let Some(drop) = target
        && let Some((_, rect)) = row_rects.iter().find(|(layer, _)| *layer == drop.layer)
    {
        let y = if drop.above {
            rect.top()
        } else {
            rect.bottom()
        };
        let line = Rect::from_min_max(
            egui::pos2(rect.left(), y - 1.0),
            egui::pos2(rect.right(), y + 1.0),
        );
        ui.painter().rect_filled(line, 1.0, theme::ACCENT);
        ui.painter()
            .circle_filled(egui::pos2(rect.left() + 5.0, y), 3.0, theme::ACCENT);
    }
    let name = rows
        .iter()
        .find(|row| row.layer == drag.layer)
        .map(|row| row.name.clone())
        .unwrap_or_default();
    let anchor = drag.pointer.or_else(|| {
        target.and_then(|drop| {
            row_rects
                .iter()
                .find(|(layer, _)| *layer == drop.layer)
                .map(|(_, rect)| rect.center())
        })
    });
    let Some(anchor) = anchor else {
        return;
    };
    let screen = ui.ctx().content_rect();
    egui::Area::new(egui::Id::unique("layer_drag_ghost"))
        .order(egui::Order::Tooltip)
        .fixed_pos(egui::pos2(
            (anchor.x + 14.0).min(screen.max.x - 160.0),
            (anchor.y + 10.0).min(screen.max.y - 24.0),
        ))
        .show(ui.ctx(), |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.set_min_width(140.0 * theme::scale(ui.ctx()));
                ui.label(RichText::new(name).strong());
            });
        });
}

/// Width the row's per-layer action buttons reserve on the right.
const LAYER_ACTIONS_WIDTH: f32 = 88.0;

/// One dock row: the visibility checkbox, a type icon chip, the left-aligned
/// name and the per-layer actions on the right.
fn layer_row(
    app: &mut RosmApp,
    ui: &mut egui::Ui,
    row: &LayerRow,
    dragged: bool,
) -> LayerRowLayout {
    let tr = app.shell.language;
    let scale = app.shell.chrome_scale();
    let mut blocked = Vec::new();
    let frame = if row.active {
        egui::Frame::new()
            .fill(ui.visuals().selection.bg_fill.gamma_multiply(0.35))
            .corner_radius(4.0 * scale)
            .inner_margin(theme::scaled_margin(
                app.shell.font_size,
                Margin::symmetric(2, 1),
            ))
    } else {
        egui::Frame::NONE
    };
    let inner = frame.show(ui, |ui| {
        if dragged {
            ui.set_opacity(0.35);
        }
        crate::ui::rtl::horizontal(ui, |ui| {
            let mut visible = row.visible;
            let checkbox = ui
                .checkbox(&mut visible, "")
                .on_hover_text(tr.t("Show or hide this layer on the map"));
            blocked.push(checkbox.rect);
            if checkbox.changed() {
                layer_dock::set_visibility(app, row.layer, visible);
            }
            if checkbox.clicked() || checkbox.secondary_clicked() {
                app.layer_dock.keyboard_focus = Some(row.layer);
            }
            if checkbox.secondary_clicked() {
                app.layer_dock.menu = Some(layer_dock::LayerMenu {
                    layer: row.layer,
                    pos: Some(checkbox.rect.left_bottom()),
                });
            }
            // A small chip behind the icon keeps light-filled JOSM icons (the
            // data layer's white object boxes) readable in both themes.
            let (icon_rect, _) =
                ui.allocate_exact_size(egui::vec2(18.0, 18.0) * scale, Sense::hover());
            ui.painter()
                .rect_filled(icon_rect, 4.0 * scale, ui.visuals().faint_bg_color);
            match icons::load(row.kind.icon()) {
                Some(shape) => {
                    crate::svg::paint(ui.painter(), &shape, icon_rect.center(), 14.0 * scale, 1.0)
                }
                None => {
                    ui.painter().text(
                        icon_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "?",
                        egui::FontId::proportional(11.0 * scale),
                        ui.visuals().text_color(),
                    );
                }
            }
            let title = if row.dirty {
                format!("{} •", row.name)
            } else {
                row.name.clone()
            };
            let text = if row.active {
                RichText::new(title).strong()
            } else {
                RichText::new(title)
            };
            let hint = if row.kind == LayerKind::Data {
                format!(
                    "{}\n{}",
                    row.detail,
                    tr.t("Click to make this the active layer")
                )
            } else {
                format!("{}\n{}", row.detail, tr.t("Right-click for the layer menu"))
            };
            let name_width = (ui.available_width() - LAYER_ACTIONS_WIDTH * scale).max(40.0 * scale);
            let label = ui
                .add_sized(
                    [name_width, 20.0 * scale],
                    egui::Label::new(text).sense(Sense::click()).truncate(),
                )
                .on_hover_text(hint);
            if label.clicked() {
                app.layer_dock.keyboard_focus = Some(row.layer);
                layer_dock::activate(app, row.layer);
            }
            if label.secondary_clicked() {
                app.layer_dock.keyboard_focus = Some(row.layer);
                app.layer_dock.menu = Some(layer_dock::LayerMenu {
                    layer: row.layer,
                    pos: Some(label.rect.left_bottom()),
                });
            }
            let entries = layer_dock::menu_entries(row);
            let enabled = |action: layer_dock::LayerAction| {
                entries
                    .iter()
                    .any(|(entry, enabled)| *entry == action && *enabled)
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let menu_button = ui.small_button("...").on_hover_text(tr.t("Layer actions"));
                blocked.push(menu_button.rect);
                if menu_button.clicked() {
                    app.layer_dock.keyboard_focus = Some(row.layer);
                    app.layer_dock.menu = Some(layer_dock::LayerMenu {
                        layer: row.layer,
                        pos: Some(menu_button.rect.left_bottom()),
                    });
                }
                let zoom = ui
                    .add_enabled(
                        enabled(layer_dock::LayerAction::ZoomToData),
                        egui::Button::new("[]").small(),
                    )
                    .on_hover_text(tr.t("Zoom to layer data"));
                blocked.push(zoom.rect);
                if zoom.clicked() {
                    app.layer_dock.keyboard_focus = Some(row.layer);
                    layer_dock::zoom_to_data(app, row.layer);
                }
                let info = ui.small_button("i").on_hover_text(tr.t("Layer info"));
                blocked.push(info.rect);
                if info.clicked() {
                    app.layer_dock.keyboard_focus = Some(row.layer);
                    app.layer_dock.info = Some(row.layer);
                }
            });
        });
    });
    LayerRowLayout {
        rect: inner.response.rect,
        blocked,
    }
}

fn add_layer_buttons(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    // One row for the three buttons; the wrapped row only breaks when the
    // dock is at its narrowest and a long translation cannot fit.
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        if ui
            .small_button(tr.t("+ Data"))
            .on_hover_text(tr.t("Add an empty OSM data layer"))
            .clicked()
        {
            app.add_data_layer();
        }
        if ui
            .small_button(tr.t("+ GPX"))
            .on_hover_text(tr.t("Import a GPX track"))
            .clicked()
        {
            app.pick_gpx_file();
        }
        if ui
            .small_button(tr.t("Fit to data"))
            .on_hover_text(tr.t("Frame all loaded data (F)"))
            .clicked()
        {
            app.request_fit();
        }
    });
}

/// The right-click menu of one layer row, drawn as a floating area so a
/// scripted screenshot can open it without a pointer click.
fn layer_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let Some(menu) = app.layer_dock.menu else {
        return;
    };
    let Some(pos) = menu.pos else {
        return;
    };
    let screen = ui.ctx().content_rect();
    let pos = egui::pos2(
        pos.x.min(screen.max.x - 200.0).max(screen.min.x),
        pos.y.min(screen.max.y - 280.0).max(screen.min.y),
    );
    let tr = app.shell.language;
    let Some(row) = layer_dock::rows(app)
        .into_iter()
        .find(|row| row.layer == menu.layer)
    else {
        app.layer_dock.menu = None;
        return;
    };
    let entries = layer_dock::menu_entries(&row);
    let mut chosen = None;
    let area = egui::Area::new(egui::Id::unique("layer_dock_menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ui.ctx(), |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.set_min_width(190.0 * theme::scale(ui.ctx()));
                for (action, enabled) in entries {
                    if action.starts_group() {
                        ui.separator();
                    }
                    if ui
                        .add_enabled(enabled, egui::Button::new(action.label(tr)).frame(false))
                        .clicked()
                    {
                        chosen = Some(action);
                    }
                }
                if let Some(opacity) = layer_dock::layer_opacity(app, menu.layer) {
                    ui.separator();
                    let mut percent = opacity * 100.0;
                    let slider = ui.add(
                        egui::Slider::new(&mut percent, 0.0..=100.0)
                            .suffix("%")
                            .text(tr.t("Opacity")),
                    );
                    if slider.changed() {
                        layer_dock::set_layer_opacity(app, menu.layer, percent / 100.0);
                    }
                    slider.on_hover_text(
                        tr.t("Layer transparency: 0% hides the painting without hiding the layer"),
                    );
                }
            });
        });
    if let Some(action) = chosen {
        layer_dock::perform(app, menu.layer, action);
    } else if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        app.layer_dock.menu = None;
    } else if ui.input(|input| input.pointer.primary_pressed()) {
        let pointer = ui.input(|input| input.pointer.interact_pos());
        if pointer.is_none_or(|pos| !area.response.rect.contains(pos)) {
            app.layer_dock.menu = None;
        }
    }
}

/// The Info window: per-type counts, the file source, bounds and extent, plus
/// the per-type controls that used to sit under the row.
fn layer_info_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let Some(layer) = app.layer_dock.info else {
        return;
    };
    let tr = app.shell.language;
    let Some(row) = layer_dock::rows(app)
        .into_iter()
        .find(|row| row.layer == layer)
    else {
        app.layer_dock.info = None;
        return;
    };
    let mut open = true;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "layer_info",
        format!("{}: {}", tr.t("Layer info"), row.name),
        egui::vec2(360.0, 360.0),
    )
    .open(&mut open)
    .show(ui.ctx(), |ui| match layer {
        LayerRef::Data(index) => data_layer_info(app, ui, index),
        LayerRef::Extra(index) => extra_layer_info(app, ui, index),
        LayerRef::Notes => notes_layer_info(app, ui),
    });
    if !open {
        app.layer_dock.info = None;
    }
}

fn bounds_label(app: &RosmApp, ui: &mut egui::Ui, layer: LayerRef) {
    let tr = app.shell.language;
    match layer_dock::layer_bounds(app, layer) {
        Some(bounds) => ui.label(format!(
            "{}: {:.7}, {:.7} – {:.7}, {:.7}",
            tr.t("Bounds"),
            bounds.min_lat,
            bounds.min_lon,
            bounds.max_lat,
            bounds.max_lon
        )),
        None => ui.label(format!("{}: {}", tr.t("Bounds"), tr.t("none"))),
    };
}

fn data_layer_info(app: &mut RosmApp, ui: &mut egui::Ui, index: usize) {
    let tr = app.shell.language;
    if index >= app.data_layers.len() {
        return;
    }
    let active = index == app.data_layers.active;
    let (visible, extent, extent_areas, source) = {
        let layer = &app.data_layers.items[index];
        (
            layer.visible,
            layer.extent.overall(),
            layer.extent.areas().len(),
            if active {
                app.source.clone()
            } else {
                layer.source.clone()
            },
        )
    };
    let (nodes, ways, relations) = layer_dock::info_counts(app, index);
    ui.label(format!(
        "{}: {}",
        tr.t("Source"),
        source
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| tr.t("Unsaved OSM data").to_owned())
    ));
    ui.label(format!("{}: {nodes}", tr.t("Nodes")));
    ui.label(format!("{}: {ways}", tr.t("Ways")));
    ui.label(format!("{}: {relations}", tr.t("Relations")));
    ui.label(format!("{}: {visible}", tr.t("Visible")));
    if active {
        ui.label(tr.t("This is the active layer"));
    }
    bounds_label(app, ui, LayerRef::Data(index));
    match extent {
        Some(extent) => ui.label(format!(
            "{} ({}): {:.7}, {:.7} – {:.7}, {:.7}",
            tr.t("Extent"),
            extent_areas,
            extent.min_lat,
            extent.min_lon,
            extent.max_lat,
            extent.max_lon
        )),
        None => ui.label(format!("{}: {}", tr.t("Extent"), tr.t("none"))),
    };
    let has_bounds = layer_dock::layer_bounds(app, LayerRef::Data(index)).is_some();
    ui.separator();
    crate::ui::rtl::horizontal(ui, |ui| {
        if ui
            .add_enabled(!active, egui::Button::new(tr.t("Make active")))
            .clicked()
        {
            layer_dock::activate(app, LayerRef::Data(index));
        }
        if ui
            .add_enabled(
                !active,
                egui::Button::new(tr.t("Merge into the active layer")),
            )
            .clicked()
        {
            if let Err(error) = app.merge_data_layer(index) {
                app.shell.set_status(error);
            }
            app.layer_dock.info = None;
        }
        if ui
            .add_enabled(has_bounds, egui::Button::new(tr.t("Zoom to layer data")))
            .clicked()
        {
            layer_dock::zoom_to_data(app, LayerRef::Data(index));
        }
    });
}

fn extra_layer_info(app: &mut RosmApp, ui: &mut egui::Ui, index: usize) {
    let tr = app.shell.language;
    let Some(layer) = app.layers.items.get(index) else {
        return;
    };
    let kind = match layer {
        Layer::Imagery(_) => LayerKind::Imagery,
        Layer::Gpx(_) => LayerKind::Gpx,
    };
    let (detail, visible) = (layer.detail(), layer.visible());
    ui.label(format!("{}: {}", tr.t("Type"), kind.label(tr)));
    ui.label(format!("{}: {detail}", tr.t("Source")));
    ui.label(format!("{}: {visible}", tr.t("Visible")));
    bounds_label(app, ui, LayerRef::Extra(index));
    ui.label(format!("{}: {}", tr.t("Extent"), tr.t("none")));
    match layer {
        Layer::Imagery(imagery) => {
            ui.label(format!(
                "{}: {}",
                tr.t("Cached tiles"),
                imagery.cached_tiles()
            ));
            if let Some(error) = &imagery.last_error {
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
        }
        Layer::Gpx(_) => {}
    }
    if matches!(app.layers.items.get(index), Some(Layer::Gpx(_))) {
        ui.separator();
        crate::ui::gpx::layer_info(app, ui, index);
    }
    if let Some(Layer::Imagery(imagery)) = app.layers.items.get_mut(index) {
        ui.separator();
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
        if ui.button(tr.t("Reset adjustment")).clicked() {
            imagery.reset_adjustment();
        }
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
        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
            if ui
                .small_button("W")
                .on_hover_text(format!("{} ({step} m)", tr.t("Move imagery west")))
                .clicked()
            {
                imagery.nudge_offset(-step, 0.0);
            }
            if ui
                .small_button("N")
                .on_hover_text(format!("{} ({step} m)", tr.t("Move imagery north")))
                .clicked()
            {
                imagery.nudge_offset(0.0, step);
            }
            if ui
                .small_button("S")
                .on_hover_text(format!("{} ({step} m)", tr.t("Move imagery south")))
                .clicked()
            {
                imagery.nudge_offset(0.0, -step);
            }
            if ui
                .small_button("E")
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
            RichText::new(tr.t("Ctrl+drag the map to move this imagery only; Shift nudges 10 m"))
                .weak()
                .size(11.0),
        );
        if ui.button(tr.t("Retry tiles")).clicked() {
            imagery.retry_tiles();
        }
    }
    let has_bounds = layer_dock::layer_bounds(app, LayerRef::Extra(index)).is_some();
    let is_gpx = matches!(app.layers.items.get(index), Some(Layer::Gpx(_)));
    ui.separator();
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        if ui
            .add_enabled(has_bounds, egui::Button::new(tr.t("Zoom to layer data")))
            .clicked()
        {
            layer_dock::zoom_to_data(app, LayerRef::Extra(index));
        }
        if ui
            .add_enabled(is_gpx, egui::Button::new(tr.t("Convert to OSM data")))
            .clicked()
        {
            app.open_gpx_merge_dialog(index);
        }
        if ui.button(tr.t("Delete layer")).clicked() {
            layer_dock::request_delete(app, LayerRef::Extra(index));
            app.layer_dock.info = None;
        }
    });
}

fn notes_layer_info(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let count = app.services.notes.notes.len();
    let visible_count = app.services.notes.visible_notes().len();
    ui.label(format!("{}: {count}", tr.t("Notes")));
    ui.label(format!("{}: {visible_count}", tr.t("Visible")));
    let mut visible = app.services.notes.visible;
    if ui
        .checkbox(&mut visible, tr.t("Show notes on the map"))
        .changed()
    {
        app.services.notes.visible = visible;
    }
    bounds_label(app, ui, LayerRef::Notes);
    ui.label(format!("{}: {}", tr.t("Extent"), tr.t("none")));
    ui.separator();
    crate::ui::rtl::horizontal(ui, |ui| {
        if ui.button(tr.t("Open notes…")).clicked() {
            app.open_notes_dialog();
        }
    });
}

fn rename_layer_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let Some(mut state) = app.layer_dock.rename.clone() else {
        return;
    };
    let tr = app.shell.language;
    let mut open = true;
    let mut apply = false;
    let mut cancel = false;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "rename_layer",
        tr.t("Rename layer"),
        egui::vec2(320.0, 150.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| {
        let response = ui.add(
            TextEdit::singleline(&mut state.text)
                .desired_width(240.0)
                .hint_text(tr.t("Layer name")),
        );
        if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
            apply = true;
        }
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui.button(tr.t("OK")).clicked() {
                apply = true;
            }
            if ui.button(tr.t("Cancel")).clicked() {
                cancel = true;
            }
        });
    });
    if apply {
        layer_dock::set_layer_name(app, state.layer, state.text);
        app.layer_dock.rename = None;
    } else if cancel || !open {
        app.layer_dock.rename = None;
    } else {
        app.layer_dock.rename = Some(state);
    }
}

fn confirm_delete_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let Some(confirm) = app.layer_dock.confirm_delete else {
        return;
    };
    let tr = app.shell.language;
    let name = layer_dock::layer_name(app, confirm.layer).unwrap_or_default();
    let mut open = true;
    let mut delete = false;
    let mut cancel = false;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "delete_layer",
        tr.t("Delete layer"),
        egui::vec2(360.0, 160.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| {
        ui.label(tr.tf("{0} has unsaved changes. Delete it anyway?", &[&name]));
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui.button(tr.t("Delete")).clicked() {
                delete = true;
            }
            if ui.button(tr.t("Cancel")).clicked() {
                cancel = true;
            }
        });
    });
    if delete {
        layer_dock::delete(app, confirm.layer);
        app.layer_dock.confirm_delete = None;
    } else if cancel || !open {
        app.layer_dock.confirm_delete = None;
    }
}

fn data_tree(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let (nodes, ways, relations) = app.live_counts();
    app.ensure_presets();
    let RosmApp {
        editor,
        shell,
        presets,
        ..
    } = app;
    let data = &editor.data;
    let selection = &mut shell.selection;
    let status = &mut shell.status;

    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let total = nodes + ways + relations;
            CollapsingHeader::new(
                RichText::new(format!(
                    "{} ({total} {})",
                    tr.t("OSM data"),
                    tr.t("primitives")
                ))
                .strong(),
            )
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
                        .map(|node| {
                            (
                                PrimitiveRef::Node(node.id),
                                node_label(node, tr, data, presets),
                            )
                        }),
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
                        .map(|way| {
                            (PrimitiveRef::Way(way.id), way_label(way, tr, data, presets))
                        }),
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
                                relation_label(relation, tr, data, presets),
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

fn node_label(
    node: &Node,
    tr: crate::i18n::Language,
    data: &crate::osm::DataSet,
    presets: &rosm_core::preset::xml::PresetCatalog,
) -> String {
    if let Some(name) = super::presets::preset_display_name(
        data,
        presets,
        PrimitiveRef::Node(node.id),
        tr,
    ) {
        return name;
    }
    with_tags(format!("{} {}", tr.t("Node"), node.id), &node.tags)
}

fn way_label(
    way: &Way,
    tr: crate::i18n::Language,
    data: &crate::osm::DataSet,
    presets: &rosm_core::preset::xml::PresetCatalog,
) -> String {
    if let Some(name) = super::presets::preset_display_name(
        data,
        presets,
        PrimitiveRef::Way(way.id),
        tr,
    ) {
        return name;
    }
    let suffix = if way.is_closed() {
        format!("{} {}, closed", way.nodes.len(), tr.t("nodes"))
    } else {
        format!("{} {}", way.nodes.len(), tr.t("nodes"))
    };
    with_tags(format!("{} {} ({suffix})", tr.t("Way"), way.id), &way.tags)
}

fn relation_label(
    relation: &Relation,
    tr: crate::i18n::Language,
    data: &crate::osm::DataSet,
    presets: &rosm_core::preset::xml::PresetCatalog,
) -> String {
    if let Some(name) = super::presets::preset_display_name(
        data,
        presets,
        PrimitiveRef::Relation(relation.id),
        tr,
    ) {
        return format!(
            "{} ({} {})",
            name,
            relation.members.len(),
            tr.t("members")
        );
    }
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
    crate::ui::rtl::horizontal(ui, |ui| {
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
    history_tag_restore(app, ui, primitive);
    memberships_section(app, ui, &[primitive]);
}

/// The "Restore selected tags" shortcut under the tag table. It copies the
/// rows ticked in the object history window from the selected version onto
/// this primitive as one undoable command, and explains itself while disabled.
fn history_tag_restore(app: &mut RosmApp, ui: &mut egui::Ui, primitive: PrimitiveRef) {
    let tr = app.shell.language;
    let loaded = app.history.primitive == Some(primitive) && !app.history.versions.is_empty();
    let selected = if loaded {
        app.history.restorable_keys().len()
    } else {
        0
    };
    let button = ui.add_enabled(
        loaded && selected > 0,
        egui::Button::new(tr.t("Restore selected tags")),
    );
    let response = if !loaded {
        button.on_disabled_hover_text(
            tr.t("No object history is loaded. Open Edit -> Object history… (Ctrl+H) first."),
        )
    } else if selected == 0 {
        button.on_disabled_hover_text(tr.t("Tick tag rows in the object history window first."))
    } else {
        button.on_hover_text(
            tr.t("Copy the ticked history tags onto this primitive as one undoable command."),
        )
    };
    if response.clicked() {
        app.restore_history_tags();
    }
}

const TAG_ROW_HEIGHT: f32 = 24.0;

/// One tag table row's height at the current UI scale.
fn tag_row_height(ui: &egui::Ui) -> f32 {
    TAG_ROW_HEIGHT * theme::scale(ui.ctx())
}

fn tag_table_width(ui: &egui::Ui) -> (f32, f32) {
    let scale = theme::scale(ui.ctx());
    let total = ui.available_width().max(160.0 * scale);
    let key = (total * 0.42)
        .round()
        .clamp(70.0 * scale, (total - 80.0 * scale).max(70.0 * scale));
    (key, (total - key).max(80.0))
}

fn tag_grid_stroke(ui: &egui::Ui) -> egui::Stroke {
    egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color)
}

fn sort_arrow(sort: Option<(TagField, bool)>, field: TagField) -> &'static str {
    match sort {
        Some((current, true)) if current == field => " (asc)",
        Some((current, false)) if current == field => " (desc)",
        _ => "",
    }
}

fn tag_header_cell(ui: &mut egui::Ui, rect: Rect, label: &str, hover: &str) -> bool {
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

/// Key and value cell rectangles of one table row. In RTL the tag column
/// mirrors to the right edge (the value column keeps the remaining width),
/// the way JOSM's properties table flips its purely layout columns.
fn tag_column_rects(row_rect: Rect, key_width: f32, rtl: bool, header: bool) -> (Rect, Rect) {
    if rtl {
        let key_rect = Rect::from_min_max(
            Pos2::new(row_rect.max.x - key_width, row_rect.min.y),
            Pos2::new(
                row_rect.max.x - if header { 0.0 } else { 1.0 },
                row_rect.max.y,
            ),
        );
        let value_rect = Rect::from_min_max(
            Pos2::new(
                row_rect.min.x + if header { 0.0 } else { 1.0 },
                row_rect.min.y,
            ),
            Pos2::new(row_rect.max.x - key_width, row_rect.max.y),
        );
        (key_rect, value_rect)
    } else if header {
        let key_rect = Rect::from_min_max(
            Pos2::new(row_rect.min.x, row_rect.min.y),
            Pos2::new(row_rect.min.x + key_width, row_rect.max.y),
        );
        let value_rect = Rect::from_min_max(
            Pos2::new(row_rect.min.x + key_width, row_rect.min.y),
            Pos2::new(row_rect.max.x, row_rect.max.y),
        );
        (key_rect, value_rect)
    } else {
        let key_rect = Rect::from_min_max(
            Pos2::new(row_rect.min.x + 1.0, row_rect.min.y),
            Pos2::new(row_rect.min.x + key_width, row_rect.max.y),
        );
        let value_rect = Rect::from_min_max(
            Pos2::new(row_rect.min.x + key_width + 1.0, row_rect.min.y),
            Pos2::new(row_rect.max.x - 1.0, row_rect.max.y),
        );
        (key_rect, value_rect)
    }
}

/// The x of the divider between the two table columns.
fn tag_divider_x(row_rect: Rect, key_width: f32, rtl: bool) -> f32 {
    if rtl {
        row_rect.max.x - key_width
    } else {
        row_rect.min.x + key_width
    }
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
        ui.allocate_exact_size(egui::vec2(total_width, tag_row_height(ui)), Sense::hover());
    ui.painter()
        .rect_filled(rect, 0.0, ui.visuals().widgets.inactive.weak_bg_fill);
    let rtl = crate::ui::rtl::is_rtl();
    let (key_rect, value_rect) = tag_column_rects(rect, key_width, rtl, true);
    let key_label = format!("{}{}", tr.t("Tag"), sort_arrow(sort, TagField::Key));
    let value_label = format!("{}{}", tr.t("Value"), sort_arrow(sort, TagField::Value));
    let key_clicked = tag_header_cell(ui, key_rect, &key_label, tr.t("Sort by tag"));
    let value_clicked = tag_header_cell(ui, value_rect, &value_label, tr.t("Sort by value"));
    let stroke = tag_grid_stroke(ui);
    ui.painter().hline(rect.x_range(), rect.max.y, stroke);
    ui.painter()
        .vline(tag_divider_x(rect, key_width, rtl), rect.y_range(), stroke);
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
            .layout(crate::ui::rtl::row_layout(crate::ui::rtl::direction())),
        |ui| {
            let mut edit = TextEdit::singleline(text)
                .id(id)
                .frame(egui::Frame::NONE)
                .margin(Margin::symmetric(4, 2))
                .desired_width(rect.width());
            if crate::ui::rtl::is_rtl() {
                edit = edit.align(egui::Align2::RIGHT_CENTER);
            }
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
            .layout(crate::ui::rtl::row_layout(crate::ui::rtl::direction())),
        |ui| {
            let label =
                ui.add(egui::Label::new(RichText::new(text).monospace().size(12.5)).truncate());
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
    if salt == "tags"
        && let Some((row, field)) = app.pending_tag_focus.take()
    {
        let id = tag_cell_id(salt, row, app.tags.rows.len(), field);
        ui.memory_mut(|memory| memory.request_focus(id));
    }
    refresh_tag_popup(app, ui, salt, false);
    let mut edit: Option<TagEdit> = None;
    let (key_width, value_width) = tag_table_width(ui);
    if let Some(field) = tag_header(ui, key_width, value_width, app.tags.sort, tr) {
        app.tags.sort_by(field);
    }
    {
        let editor = &mut app.tags;
        let rows = editor.rows.len();
        let stroke = tag_grid_stroke(ui);
        let stripe = ui.visuals().faint_bg_color;
        let total_width = key_width + value_width;
        for index in 0..editor.rows.len() {
            let (row_rect, _) =
                ui.allocate_exact_size(egui::vec2(total_width, tag_row_height(ui)), Sense::hover());
            if index % 2 == 1 {
                ui.painter().rect_filled(row_rect, 0.0, stripe);
            }
            let (key_rect, value_rect) =
                tag_column_rects(row_rect, key_width, crate::ui::rtl::is_rtl(), false);
            let row = &mut editor.rows[index];
            tag_text_cell(
                ui,
                key_rect,
                &mut row.key,
                tag_cell_id(salt, index, rows, TagField::Key),
                "",
                true,
            );
            let value_response = tag_text_cell(
                ui,
                value_rect,
                &mut row.value,
                tag_cell_id(salt, index, rows, TagField::Value),
                "",
                false,
            );
            ui.painter()
                .hline(row_rect.x_range(), row_rect.max.y, stroke);
            ui.painter()
                .vline(row_rect.min.x + key_width, row_rect.y_range(), stroke);

            let enter =
                value_response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if enter || value_response.lost_focus() {
                if let Some(committed) = editor.commit_row(index) {
                    edit = Some(committed);
                }
            }
        }

        let (row_rect, _) =
            ui.allocate_exact_size(egui::vec2(total_width, tag_row_height(ui)), Sense::hover());
        let (key_rect, value_rect) =
            tag_column_rects(row_rect, key_width, crate::ui::rtl::is_rtl(), false);
        let key_response = tag_text_cell(
            ui,
            key_rect,
            &mut editor.new_key,
            tag_cell_id(salt, rows, rows, TagField::Key),
            "key",
            true,
        );
        let value_response = tag_text_cell(
            ui,
            value_rect,
            &mut editor.new_value,
            tag_cell_id(salt, rows, rows, TagField::Value),
            "value",
            false,
        );
        ui.painter()
            .hline(row_rect.x_range(), row_rect.max.y, stroke);
        ui.painter().vline(
            tag_divider_x(row_rect, key_width, crate::ui::rtl::is_rtl()),
            row_rect.y_range(),
            stroke,
        );
        let enter_in_value =
            value_response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let enter_in_key =
            key_response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if enter_in_key && !editor.new_key.trim().is_empty() {
            ui.memory_mut(|memory| memory.request_focus(egui::Id::unique((salt, "tag-new-value"))));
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
                ui.memory_mut(|memory| memory.request_focus(egui::Id::unique((salt, "tag-new-key"))));
            }
        }
        if editor.rows.is_empty() {
            ui.label(RichText::new(tr.t("No tags on this primitive.")).weak());
        }
    }

    draw_tag_popup(app, ui);

    // Recent tags: click to apply one to the selection.
    let recent = app.tag_suggestions.recent.clone();
    if !recent.is_empty() {
        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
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

/// Stable id of one tag text cell. `row == rows` is the new-tag row.
fn tag_cell_id(salt: &str, row: usize, rows: usize, field: TagField) -> egui::Id {
    let key = matches!(field, TagField::Key);
    if row == rows {
        egui::Id::unique((salt, if key { "tag-new-key" } else { "tag-new-value" }))
    } else {
        egui::Id::unique((salt, if key { "tag-key" } else { "tag-value" }, row))
    }
}

fn multi_cell_id(row: usize, rows: usize, field: TagField) -> egui::Id {
    match (row < rows, field) {
        (true, TagField::Key) => egui::Id::unique(("multi-tag-key", row)),
        (true, TagField::Value) => egui::Id::unique(("multi-tag-value", row)),
        (false, TagField::Key) => egui::Id::unique("multi-tag-new-key"),
        (false, TagField::Value) => egui::Id::unique("multi-tag-new-value"),
    }
}

fn focused_tag_field(ui: &egui::Ui, salt: &str, rows: usize) -> Option<(usize, TagField)> {
    (0..=rows)
        .flat_map(|row| [TagField::Key, TagField::Value].map(move |field| (row, field)))
        .find(|(row, field)| {
            ui.memory(|memory| memory.has_focus(tag_cell_id(salt, *row, rows, *field)))
        })
}

fn focused_multi_field(ui: &egui::Ui, rows: usize) -> Option<(usize, TagField)> {
    (0..=rows)
        .flat_map(|row| [TagField::Key, TagField::Value].map(move |field| (row, field)))
        .find(|(row, field)| {
            if *row < rows && matches!(field, TagField::Key) {
                return false;
            }
            ui.memory(|memory| memory.has_focus(multi_cell_id(*row, rows, *field)))
        })
}

/// Recomputes the suggestion list of the focused tag field and handles the
/// keyboard: Up/Down move, Enter/Tab accept, Esc closes. The keys are consumed
/// before the text field draws, so typing itself is never blocked.
fn refresh_tag_popup(app: &mut RosmApp, ui: &mut egui::Ui, salt: &str, multi: bool) {
    let rows = if multi {
        app.multi_tags.rows.len()
    } else {
        app.tags.rows.len()
    };
    let focus = if multi {
        focused_multi_field(ui, rows)
    } else {
        focused_tag_field(ui, salt, rows)
    };
    let Some((row, field)) = focus else {
        app.tag_suggestions.popup = None;
        return;
    };
    if !app.tag_suggestions.enabled {
        app.tag_suggestions.popup = None;
        return;
    }
    let (key, text) = if multi {
        app.multi_tags.field_text(row, field)
    } else {
        app.tags.field_text(row, field)
    };
    let target = format!(
        "{salt}:{row}:{}",
        if matches!(field, TagField::Key) {
            "key"
        } else {
            "value"
        }
    );
    if let Some((suppressed_target, suppressed_text)) = &app.tag_suggestions.suppressed {
        if suppressed_target == &target && suppressed_text == &text {
            app.tag_suggestions.popup = None;
            return;
        }
    }
    app.tag_suggestions.suppressed = None;
    app.tag_index.ensure(
        &app.editor.data,
        app.editor.revision(),
        app.data_layers.active,
    );
    app.tag_suggestions.ensure_presets(&app.presets);
    let data = match field {
        TagField::Key => app
            .tag_index
            .rank_keys(&text, TagSuggestions::MAX_CANDIDATES),
        TagField::Value => app
            .tag_index
            .rank_values(&key, &text, TagSuggestions::MAX_CANDIDATES),
    };
    let candidates = match field {
        TagField::Key => app.tag_suggestions.key_candidates(&text, &data),
        TagField::Value => app.tag_suggestions.value_candidates(&key, &text, &data),
    };
    if candidates.is_empty() {
        app.tag_suggestions.popup = None;
        return;
    }
    let mut accept = false;
    let mut tab = false;
    let escape;
    {
        let popup = app
            .tag_suggestions
            .popup
            .get_or_insert_with(|| crate::tags::TagPopup {
                target: target.clone(),
                field,
                candidates: Vec::new(),
                selected: 0,
            });
        if popup.target != target {
            popup.target = target.clone();
            popup.selected = 0;
        }
        popup.field = field;
        popup.candidates = candidates;
        if popup.selected >= popup.candidates.len() {
            popup.selected = 0;
        }
        let len = popup.candidates.len();
        if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
            popup.selected = (popup.selected + 1) % len;
        }
        if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
            popup.selected = (popup.selected + len - 1) % len;
        }
        escape = ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if !escape {
            tab = ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
            accept = tab
                || ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        }
    }
    if escape {
        app.tag_suggestions.popup = None;
        app.tag_suggestions.suppressed = Some((target, text));
        return;
    }
    if accept {
        let choice = app
            .tag_suggestions
            .popup
            .as_ref()
            .and_then(|popup| popup.selected_candidate().map(str::to_owned));
        if let Some(choice) = choice {
            if multi {
                app.multi_tags.set_field(row, field, choice.clone());
            } else {
                app.tags.set_field(row, field, choice.clone());
            }
            app.tag_suggestions.popup = None;
            app.tag_suggestions.suppressed = Some((target, choice));
            if tab && !multi && matches!(field, TagField::Key) {
                let id = tag_cell_id(salt, row, rows, TagField::Value);
                ui.memory_mut(|memory| memory.request_focus(id));
            }
        }
    }
}

/// Draws the open suggestion list and applies a clicked entry.
fn draw_tag_popup(app: &mut RosmApp, ui: &mut egui::Ui) {
    let Some(popup) = app.tag_suggestions.popup.clone() else {
        return;
    };
    if popup.candidates.is_empty() {
        return;
    }
    let tr = app.shell.language;
    let mut clicked: Option<String> = None;
    ui.add_space(2.0);
    egui::Frame::popup(ui.style()).show(ui, |ui| {
        ui.set_min_width(ui.available_width().min(280.0 * theme::scale(ui.ctx())));
        ui.label(RichText::new(tr.t("Suggestions")).weak().size(11.5));
        for (index, candidate) in popup.candidates.iter().enumerate() {
            let selected = index == popup.selected;
            let text = if selected {
                RichText::new(format!("> {candidate}")).strong()
            } else {
                RichText::new(format!("  {candidate}"))
            };
            if ui.selectable_label(selected, text).clicked() {
                clicked = Some(candidate.clone());
            }
        }
    });
    if let Some(choice) = clicked {
        let mut parts = popup.target.split(':');
        let salt = parts.next().unwrap_or_default();
        let row = parts
            .next()
            .and_then(|part| part.parse::<usize>().ok())
            .unwrap_or(0);
        if salt == "multi" {
            app.multi_tags.set_field(row, popup.field, choice.clone());
        } else {
            app.tags.set_field(row, popup.field, choice.clone());
        }
        app.tag_suggestions.popup = None;
        app.tag_suggestions.suppressed = Some((popup.target, choice));
    }
}

fn multi_inspector(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    ui.add_space(4.0);
    ui.label(
        RichText::new(format!(
            "{} {}",
            app.shell.selection.len(),
            tr.t("primitives selected")
        ))
        .strong(),
    );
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
    let selection = app.shell.selection.items().to_vec();
    memberships_section(app, ui, &selection);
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
    refresh_tag_popup(app, ui, "multi", true);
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
                ui.allocate_exact_size(egui::vec2(total_width, tag_row_height(ui)), Sense::hover());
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
                egui::Id::unique(("multi-tag-value", index)),
                hint,
                false,
            );
            ui.painter()
                .hline(row_rect.x_range(), row_rect.max.y, stroke);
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
            ui.allocate_exact_size(egui::vec2(total_width, tag_row_height(ui)), Sense::hover());
        let (key_rect, value_rect) =
            tag_column_rects(row_rect, key_width, crate::ui::rtl::is_rtl(), false);
        let key_response = tag_text_cell(
            ui,
            key_rect,
            &mut editor.new_key,
            egui::Id::unique("multi-tag-new-key"),
            "key",
            true,
        );
        let new_value = tag_text_cell(
            ui,
            value_rect,
            &mut editor.new_value,
            egui::Id::unique("multi-tag-new-value"),
            "value",
            false,
        );
        ui.painter()
            .hline(row_rect.x_range(), row_rect.max.y, stroke);
        ui.painter().vline(
            tag_divider_x(row_rect, key_width, crate::ui::rtl::is_rtl()),
            row_rect.y_range(),
            stroke,
        );
        let enter_in_value =
            new_value.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let enter_in_key =
            key_response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if enter_in_key && !editor.new_key.trim().is_empty() {
            ui.memory_mut(|memory| memory.request_focus(egui::Id::unique("multi-tag-new-value")));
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
                ui.memory_mut(|memory| memory.request_focus(egui::Id::unique("multi-tag-new-key")));
            }
        }
        if editor.rows.is_empty() {
            ui.label(RichText::new(tr.t("No tags on the selection.")).weak());
        }
    }
    draw_tag_popup(app, ui);
    if let Some(edit) = edit {
        app.apply_multi_tag_edit(edit);
    }
}

// ---------------------------------------------------------------------------
// Relation memberships and the Relations dock panel
// ---------------------------------------------------------------------------

/// The "Memberships" block under the tag table: the parent relations of the
/// selection with this member's role, plus the add/new actions.
fn memberships_section(app: &mut RosmApp, ui: &mut egui::Ui, primitives: &[PrimitiveRef]) {
    if primitives.is_empty() {
        return;
    }
    let tr = app.shell.language;
    ui.add_space(8.0);
    ui.separator();
    ui.label(RichText::new(tr.t("Memberships")).strong());
    let groups = app.parent_groups(primitives);
    if groups.is_empty() {
        ui.label(
            RichText::new(tr.t("Not a member of any relation"))
                .weak()
                .size(11.5),
        );
    } else {
        for group in &groups {
            parent_group_row(app, ui, group, false);
        }
    }
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        if ui
            .small_button(tr.t("Add to relation…"))
            .on_hover_text(tr.t("Append the selection to an existing relation"))
            .clicked()
        {
            app.relations_panel.add_open = true;
        }
        if ui
            .small_button(tr.t("New relation…"))
            .on_hover_text(tr.t("Create a relation from the selection"))
            .clicked()
        {
            app.create_relation_from_selection();
        }
    });
}

/// One parent-relation row shared by the memberships block and the panel.
/// The panel includes the relation's member count, the tags block does not.
fn parent_group_row(app: &mut RosmApp, ui: &mut egui::Ui, group: &ParentGroup, with_count: bool) {
    let tr = app.shell.language;
    let summary = app.relation_summary(group.relation);
    let label = relation_row_label(group.relation, summary.as_ref(), tr, with_count);
    let roles = group.roles();
    let role_text = role_summary(&roles, group.selected_count(), tr);
    let hover = group
        .members
        .iter()
        .map(|(primitive, role)| format!("{}: {}", primitive.label(), role_label(role, tr)))
        .collect::<Vec<_>>()
        .join("\n");
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        let active = app.shell.relation_editor.target == Some(group.relation);
        if ui
            .selectable_label(active, label)
            .on_hover_text(tr.t("Open this relation in the editor"))
            .clicked()
        {
            app.open_relation_editor(group.relation);
        }
    });
    if !role_text.is_empty() {
        // A role summary next to the relation name wraps into it in the narrow
        // dock, so it gets its own indented line.
        ui.indent(("relation-role", group.relation), |ui| {
            ui.label(RichText::new(role_text).weak().size(11.5))
                .on_hover_text(hover);
        });
    }
}

/// `Relation 20: Park [multipolygon]`, with the member count when asked.
pub(crate) fn relation_row_label(
    id: i64,
    summary: Option<&RelationSummary>,
    tr: crate::i18n::Language,
    with_count: bool,
) -> String {
    let name = summary.and_then(|summary| summary.name.clone());
    let kind = summary.and_then(|summary| summary.kind.clone());
    let mut title = name
        .clone()
        .or_else(|| kind.clone())
        .unwrap_or_else(|| tr.t("unnamed relation").to_owned());
    if name.is_some()
        && let Some(kind) = kind
    {
        title.push_str(&format!(" [{kind}]"));
    }
    if with_count {
        let count = summary.map(|summary| summary.members).unwrap_or(0);
        tr.tf("Relation {0}: {1} ({2} members)", &[&id, &title, &count])
    } else {
        format!("{} {}: {title}", tr.t("Relation"), id)
    }
}

fn role_label(role: &str, tr: crate::i18n::Language) -> String {
    if role.is_empty() {
        tr.t("no role").to_owned()
    } else {
        role.to_owned()
    }
}

/// The role column of a parent row: the role for one member, the count and
/// distinct roles for several.
fn role_summary(roles: &[String], count: usize, tr: crate::i18n::Language) -> String {
    if roles.is_empty() {
        return String::new();
    }
    if count <= 1 {
        return role_label(&roles[0], tr);
    }
    let joined = roles
        .iter()
        .map(|role| role_label(role, tr))
        .collect::<Vec<_>>()
        .join(", ");
    tr.tf("{0} members: {1}", &[&count, &joined])
}

/// The section header counts: parent relations of the selection and members
/// of the relation opened in the panel.
fn relations_header_label(app: &RosmApp, tr: crate::i18n::Language) -> String {
    let parents = app.parent_groups(app.shell.selection.items()).len();
    let members = app
        .relations_panel
        .target
        .and_then(|id| app.editor.data.relation(id))
        .filter(|relation| !relation.deleted)
        .map(|relation| relation.members.len())
        .unwrap_or(0);
    tr.tf(
        "Relations ({0} parent(s), {1} member(s))",
        &[&parents, &members],
    )
}

fn relations_section(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    // The counts live in the section body instead of the header: a long
    // translated header does not wrap and would force the dock wider than its
    // scaled default.
    ui.add(
        egui::Label::new(
            RichText::new(relations_header_label(app, tr))
                .weak()
                .size(11.5),
        )
        .truncate(),
    );
    if let Some(id) = app.relations_panel.target
        && !app
            .editor
            .data
            .relation(id)
            .is_some_and(|relation| !relation.deleted)
    {
        app.relations_panel.target = None;
    }
    ui.vertical(|ui| {
        if ui
            .button(tr.t("New relation"))
            .on_hover_text(tr.t("Create an empty relation, or one from the selection with a role"))
            .clicked()
        {
            if app.shell.selection.is_empty() {
                app.create_empty_relation();
            } else {
                app.relations_panel.new_open = true;
            }
        }
        let has_selection = !app.shell.selection.is_empty();
        if ui
            .add_enabled(
                has_selection,
                egui::Button::new(tr.t("Add selection to relation…")),
            )
            .on_hover_text(tr.t("Append the selection to an existing relation"))
            .clicked()
        {
            app.relations_panel.add_open = true;
        }
        if ui
            .add_enabled(
                has_selection,
                egui::Button::new(tr.t("Remove selection from relation…")),
            )
            .on_hover_text(tr.t("Drop the memberships but keep the objects"))
            .clicked()
        {
            app.relations_panel.remove_open = true;
        }
    });
    ui.add_space(4.0);
    ui.label(RichText::new(tr.t("Parent relations of the selection")).strong());
    let selection = app.shell.selection.items().to_vec();
    if selection.is_empty() {
        ui.label(RichText::new(tr.t("Nothing selected")).weak().size(11.5));
    } else {
        let groups = app.parent_groups(&selection);
        if groups.is_empty() {
            ui.label(
                RichText::new(tr.t("Not a member of any relation"))
                    .weak()
                    .size(11.5),
            );
        }
        for group in &groups {
            parent_group_row(app, ui, group, true);
        }
    }
    let Some(id) = app.relations_panel.target else {
        return;
    };
    ui.add_space(4.0);
    ui.separator();
    relation_members_panel(app, ui, id);
}

/// The member list of the relation opened in the panel, with the editor's
/// filter grammar and a "Select in map" action.
fn relation_members_panel(app: &mut RosmApp, ui: &mut egui::Ui, id: i64) {
    let tr = app.shell.language;
    let Some(summary) = app.relation_summary(id) else {
        return;
    };
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        ui.label(RichText::new(format!("{} {}", tr.t("Relation"), id)).strong());
        let title = summary
            .name
            .clone()
            .or_else(|| summary.kind.clone())
            .unwrap_or_else(|| tr.t("unnamed relation").to_owned());
        ui.label(RichText::new(title).weak());
        if ui
            .small_button(tr.t("Select in map"))
            .on_hover_text(tr.t("Select every downloaded member"))
            .clicked()
        {
            app.select_members_of(id);
        }
        if ui
            .small_button(tr.t("Edit relation…"))
            .on_hover_text(tr.t("Open the member table"))
            .clicked()
        {
            app.open_relation_editor(id);
        }
    });
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(RichText::new(tr.t("Filter members")).weak());
        ui.add(
            egui::TextEdit::singleline(&mut app.relations_panel.member_filter)
                .desired_width(f32::INFINITY)
                .hint_text(tr.t("type:way role:outer n123")),
        );
    });
    let filter = app.relations_panel.member_filter.clone();
    let rows: Vec<(PrimitiveRef, String, bool)> = app
        .editor
        .members_of(id)
        .into_iter()
        .filter_map(|member| {
            let model = Member {
                kind: member.kind().to_owned(),
                id: member.id(),
                role: member.role.clone(),
            };
            if !member_matches(&model, &filter) {
                return None;
            }
            let primitive = PrimitiveRef::from(member.primitive);
            let present = crate::osm::is_live(&app.editor.data, primitive);
            Some((primitive, member.role, present))
        })
        .collect();
    if rows.is_empty() {
        ui.label(
            RichText::new(if filter.trim().is_empty() {
                tr.t("The relation has no members.")
            } else {
                tr.t("No member matches the filter.")
            })
            .weak()
            .size(11.5),
        );
        return;
    }
    // A country-sized relation has thousands of members: lay out only the
    // rows the scroll viewport shows, not every member on every frame.
    let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
    egui::ScrollArea::vertical()
        .max_height(220.0)
        .auto_shrink([false, true])
        .show_rows(ui, row_height, rows.len(), |ui, range| {
            for (primitive, role, present) in &rows[range] {
                let mut text = format!("{} ({})", primitive.label(), role_label(role, tr));
                if !present {
                    text.push_str(&format!(" ({})", tr.t("missing")));
                }
                let rich = if *present {
                    RichText::new(text).monospace()
                } else {
                    RichText::new(text).monospace().weak().italics()
                };
                if ui
                    .selectable_label(app.shell.selection.contains(*primitive), rich)
                    .on_hover_text(tr.t("Select this member in the map"))
                    .clicked()
                {
                    app.select_primitive(*primitive);
                }
            }
        });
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
    ui.label(
        RichText::new(tr.t("Way tool: click nodes · Enter finishes · Esc keeps what is drawn"))
            .weak(),
    );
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
        assert_eq!(layer_dock::info_counts(&app, 0), (2, 1, 0));
        app.add_data_layer();
        assert_eq!(app.data_layers.active, 1);
        // The now-inactive first layer is read from its own editor.
        assert_eq!(layer_dock::info_counts(&app, 0), (2, 1, 0));
        assert_eq!(layer_dock::info_counts(&app, 1), (0, 0, 0));
        assert_eq!(layer_dock::info_counts(&app, 9), (0, 0, 0));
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
            !texts
                .iter()
                .any(|text| text.contains("(2)") || text.contains("(1)")),
            "layer row still lists counts: {texts:?}"
        );
        assert!(
            !texts.is_empty(),
            "the layer list rendered nothing: {texts:?}"
        );
        // The row reads icon, name, then its actions on the right.
        assert!(
            texts.iter().any(|text| text == "OSM data"),
            "the layer name is missing: {texts:?}"
        );
        for action in ["i", "[]", "..."] {
            assert!(
                texts.iter().any(|text| text == action),
                "the {action} row action is missing: {texts:?}"
            );
        }
    }

    /// One painted thing the dock-separation test cares about, in paint order.
    #[derive(Debug, PartialEq)]
    enum Mark {
        Fill(egui::Color32),
        Line(egui::Color32),
    }

    fn collect_marks(shape: &egui::Shape, out: &mut Vec<Mark>) {
        match shape {
            egui::Shape::Rect(rect) => out.push(Mark::Fill(rect.fill)),
            egui::Shape::LineSegment { stroke, .. } => out.push(Mark::Line(stroke.color)),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_marks(shape, out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn each_dock_section_paints_its_title_on_its_own_background() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='0' lon='0'/></osm>",
        ));
        app.shell.theme = crate::ui::ThemeMode::Dark;
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(320.0, 600.0),
        ));
        let mut output = ctx.run_ui(input, |ui| {
            crate::ui::theme::apply(ui.ctx(), app.shell.theme, app.shell.font_size);
            egui::ScrollArea::vertical().show(ui, |ui| {
                dock_section(&mut app, ui, DockSection::Tags);
                dock_section(&mut app, ui, DockSection::Relations);
            });
        });
        output.textures_delta.clear();
        let mut marks = Vec::new();
        for clipped in &output.shapes {
            collect_marks(&clipped.shape, &mut marks);
        }
        let header = Mark::Fill(crate::ui::theme::dock_header_bg(true));
        let headers: Vec<usize> = marks
            .iter()
            .enumerate()
            .filter(|(_, mark)| **mark == header)
            .map(|(index, _)| index)
            .collect();
        assert_eq!(headers.len(), 2, "one title background per section: {marks:?}");
        // The Tags body and its closing separator sit between the two title
        // backgrounds, so the next section cannot be read as part of Tags.
        assert!(
            marks[headers[0]..headers[1]]
                .iter()
                .any(|mark| matches!(mark, Mark::Line(_))),
            "no separator between the Tags and Relations sections: {marks:?}"
        );
    }

    #[test]
    fn the_minimized_tab_offers_an_explicit_extend_affordance() {
        let text = dock_tab_text(crate::i18n::Language::english());
        assert!(text.ends_with("<<"), "{text}");
        assert!(text.starts_with("Dock"), "{text}");
    }

    struct NoTiles;

    impl crate::layers::TileFetcher for NoTiles {
        fn fetch(&self, _url: &str) -> Result<Vec<u8>, String> {
            Err("no tiles in tests".to_owned())
        }
    }

    fn run_dock_frame(app: &mut RosmApp) -> Vec<String> {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(420.0, 700.0),
        ));
        let mut output = ctx.run_ui(input, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| layer_list(app, ui));
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        texts
    }

    #[test]
    fn the_dock_toolbar_has_no_imagery_button() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='0' lon='0'/></osm>",
        ));
        let texts = run_dock_frame(&mut app);
        assert!(texts.iter().any(|text| text == "+ Data"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "+ GPX"), "{texts:?}");
        assert!(
            !texts.iter().any(|text| text == "+ Imagery"),
            "the + Imagery button is gone from the dock toolbar: {texts:?}"
        );
        // The imagery menu and the Add imagery dialog remain the entry points.
        assert!(!app.layers.imagery_dialog);
    }

    fn render_layer_list_rects(
        app: &mut RosmApp,
        width: f32,
    ) -> Vec<(String, egui::Rect)> {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, 700.0),
        ));
        let mut output = ctx.run_ui(input, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| layer_list(app, ui));
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text_rects(&clipped.shape, &mut texts);
        }
        texts
    }

    #[test]
    fn fit_to_data_shares_the_row_with_the_add_layer_buttons() {
        for language in crate::i18n::Language::all() {
            crate::bidi::set_current_direction(language.direction());
            for width in [224.0, 300.0, 520.0] {
                let mut app = RosmApp::new(rosm_core::xml::parse_str(
                    "<osm version='0.6'><node id='1' lat='0' lon='0'/></osm>",
                ));
                app.shell.language = language;
                let texts = render_layer_list_rects(&mut app, width);
                let rect = |label: &str| {
                    texts
                        .iter()
                        .find(|(text, _)| text == label)
                        .map(|(_, rect)| *rect)
                        .unwrap_or_else(|| {
                            panic!(
                                "{} at {width}: {label:?} is missing: {texts:?}",
                                language.code()
                            )
                        })
                };
                let data = rect(language.t("+ Data"));
                let gpx = rect(language.t("+ GPX"));
                let fit = rect(language.t("Fit to data"));
                for (name, control) in
                    [("+ Data", data), ("+ GPX", gpx), ("Fit to data", fit)]
                {
                    assert!(
                        control.left() >= -1.0 && control.right() <= width + 1.0,
                        "{} at {width}: {name} overflows the dock: {control:?}",
                        language.code()
                    );
                }
                // At the usual dock widths all three share one row; at the
                // minimum width a long translation may wrap, but must stay
                // fully visible right below the row.
                for (name, control) in [("+ Data", data), ("+ GPX", gpx), ("Fit to data", fit)] {
                    let same_row = (control.center().y - gpx.center().y).abs() <= 1.0;
                    if width >= 300.0 {
                        assert!(
                            same_row,
                            "{} at {width}: {name} left the add-layer row: {control:?} vs {gpx:?}",
                            language.code()
                        );
                    } else {
                        assert!(
                            same_row || control.top() >= gpx.bottom() - 1.0,
                            "{} at {width}: {name} is clipped between rows: {control:?} vs {gpx:?}",
                            language.code()
                        );
                    }
                }
                for (first, second) in [(data, gpx), (gpx, fit), (data, fit)] {
                    let overlap = first.intersect(second);
                    assert!(
                        overlap.width() <= 1.0 || overlap.height() <= 1.0,
                        "{} at {width}: buttons overlap: {first:?} {second:?}",
                        language.code()
                    );
                }
            }
        }
        crate::bidi::set_current_direction(crate::i18n::Direction::Ltr);
    }

    #[test]
    fn the_info_window_renders_for_every_layer_kind() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='52.9' lon='8.4'/></osm>",
        ));
        app.layers
            .add_imagery_with(
                "https://tiles.test/{z}/{x}/{y}.png",
                std::rc::Rc::new(NoTiles),
            )
            .unwrap();
        app.layers
            .items
            .push(Layer::Gpx(crate::layers::GpxLayer::from_gpx(
                "Track",
                rosm_core::gpx::Gpx::default(),
            )));
        app.services.notes.notes.push(rosm_core::api::Note {
            id: 1,
            lat: 52.9,
            lon: 8.4,
            status: "open".to_owned(),
            comments: Vec::new(),
        });
        for layer in [
            LayerRef::Data(0),
            LayerRef::Extra(0),
            LayerRef::Extra(1),
            LayerRef::Notes,
        ] {
            app.layer_dock.info = Some(layer);
            run_dock_frame(&mut app);
        }
    }

    #[test]
    fn the_rename_and_delete_windows_render() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='52.9' lon='8.4'/></osm>",
        ));
        app.layer_dock.rename = Some(crate::layer_dock::RenameState {
            layer: LayerRef::Data(0),
            text: "Renamed".to_owned(),
        });
        run_dock_frame(&mut app);
        app.layer_dock.rename = None;
        app.layer_dock.confirm_delete = Some(crate::layer_dock::ConfirmDelete {
            layer: LayerRef::Data(0),
        });
        run_dock_frame(&mut app);
    }

    #[test]
    fn the_memberships_section_lists_each_parent_relation_and_its_role() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/>\
               <node id='2' lat='2' lon='2'/>\
               <relation id='20'><member type='node' ref='1' role='label'/>\
                 <tag k='name' v='Park'/></relation>\
               <relation id='30'><member type='node' ref='1' role='stop'/></relation>\
             </osm>",
        ));
        app.shell.selection.set(PrimitiveRef::Node(1));
        app.reload_tags();
        let texts = render_memberships(&mut app, PrimitiveRef::Node(1));
        assert!(texts.iter().any(|text| text == "Memberships"), "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|text| text.contains("Relation 20") && text.contains("Park")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text == "label"), "{texts:?}");
        assert!(
            texts.iter().any(|text| text.contains("Relation 30")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text == "stop"), "{texts:?}");

        // A primitive outside every relation says so.
        let texts = render_memberships(&mut app, PrimitiveRef::Node(2));
        assert!(
            texts
                .iter()
                .any(|text| text == "Not a member of any relation"),
            "{texts:?}"
        );
    }

    /// Renders the memberships block at a width and returns each drawn text
    /// with the rectangle its glyphs occupy.
    fn render_memberships_rects(
        app: &mut RosmApp,
        primitives: &[PrimitiveRef],
        width: f32,
    ) -> Vec<(String, egui::Rect)> {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, 700.0),
        ));
        let mut output = ctx.run_ui(input, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                memberships_section(app, ui, primitives);
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text_rects(&clipped.shape, &mut texts);
        }
        texts
    }

    fn collect_text_rects(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(text) => out.push((
                text.galley.text().to_owned(),
                text.galley.mesh_bounds.translate(text.pos.to_vec2()),
            )),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text_rects(shape, out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn the_memberships_rows_do_not_overlap_at_dock_width() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/>\
               <node id='2' lat='2' lon='2'/>\
               <relation id='20'>\
                 <member type='node' ref='1' role='platform'/>\
                 <member type='node' ref='2'/>\
                 <tag k='name' v='Bus 100'/>\
                 <tag k='type' v='route'/>\
               </relation>\
             </osm>",
        ));
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(1), PrimitiveRef::Node(2)]);
        app.reload_tags();
        let texts = render_memberships_rects(
            &mut app,
            &[PrimitiveRef::Node(1), PrimitiveRef::Node(2)],
            260.0,
        );
        for (index, (label, rect)) in texts.iter().enumerate() {
            for (other, other_rect) in &texts[index + 1..] {
                let overlap = rect.intersect(*other_rect);
                assert!(
                    overlap.width() <= 1.0 || overlap.height() <= 1.0,
                    "{label:?} {rect:?} overlaps {other:?} {other_rect:?}"
                );
            }
        }
    }

    fn render_memberships(app: &mut RosmApp, primitive: PrimitiveRef) -> Vec<String> {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(420.0, 700.0),
        ));
        let mut output = ctx.run_ui(input, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                memberships_section(app, ui, &[primitive]);
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        texts
    }

    #[test]
    fn the_relations_section_lists_parents_and_the_opened_relation_members() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/>\
               <way id='10'><nd ref='1'/></way>\
               <relation id='20'>\
                 <member type='node' ref='1' role='label'/>\
                 <member type='way' ref='10' role='outer'/>\
                 <tag k='name' v='Park'/>\
               </relation>\
               <relation id='30'><member type='node' ref='1' role='stop'/></relation>\
             </osm>",
        ));
        app.shell.selection.set(PrimitiveRef::Node(1));
        app.relations_panel.target = Some(20);
        let header = relations_header_label(&app, crate::i18n::Language::english());
        assert!(header.contains("2 parent"), "{header}");
        assert!(header.contains("2 member"), "{header}");

        let texts = render_relations_section(&mut app);
        for expected in [
            "Parent relations of the selection",
            "Relation 20",
            "label",
            "Relation 30",
            "stop",
            "Node 1",
            "Way 10",
            "outer",
        ] {
            assert!(
                texts.iter().any(|text| text.contains(expected)),
                "{expected:?} missing: {texts:?}"
            );
        }

        // The member filter uses the relation editor's grammar.
        app.relations_panel.member_filter = "type:way".to_owned();
        let texts = render_relations_section(&mut app);
        assert!(
            texts.iter().any(|text| text.contains("Way 10")),
            "{texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text.contains("Node 1")),
            "{texts:?}"
        );
    }

    fn render_relations_section(app: &mut RosmApp) -> Vec<String> {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(420.0, 700.0),
        ));
        let mut output = ctx.run_ui(input, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                section_contents(app, ui, DockSection::Relations);
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        texts
    }

    #[test]
    fn a_scripted_focus_opens_the_ranked_suggestion_popup() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'>
                <tag k='highway' v='residential'/><tag k='name' v='A'/>
              </node>
              <node id='2' lat='52.91' lon='8.41'><tag k='amenity' v='bench'/></node>
              <way id='10'><nd ref='1'/><nd ref='2'/>
                <tag k='highway' v='service'/><tag k='surface' v='asphalt'/>
              </way>
            </osm>"#,
        ));
        app.shell.selection.set(crate::osm::PrimitiveRef::Way(10));
        app.reload_tags();
        let rows = app.tags.rows.len();
        app.tags.new_key = "highway".to_owned();
        app.tags.new_value = "res".to_owned();
        app.pending_tag_focus = Some((rows, TagField::Value));

        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(420.0, 700.0),
        ));
        // Two passes: the first requests focus, the second sees it.
        for _ in 0..2 {
            let mut output =
                ctx.run_ui(input.clone(), |ui| tag_editor_salted(&mut app, ui, "tags"));
            output.textures_delta.clear();
        }
        let popup = app
            .tag_suggestions
            .popup
            .as_ref()
            .expect("the completion popup is open");
        assert!(
            popup.candidates.iter().any(|c| c == "residential"),
            "{:?}",
            popup.candidates
        );
    }
}
