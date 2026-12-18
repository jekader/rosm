//! The Filter dialog, JOSM's `FilterDialog`.
//!
//! Rows are JOSM search expressions with an enabled switch, a hide/disable
//! mode and an inverse flag. The matching itself lives in [`crate::filter`];
//! this module only edits the rows and reports the current counts.

use egui::{RichText, TextEdit};

use crate::app::RosmApp;
use crate::filter::FilterMode;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.filters.open {
        return;
    }
    let mut close = false;
    let mut changed = false;
    let mut remove: Option<usize> = None;
    let mut move_up: Option<usize> = None;
    let mut move_down: Option<usize> = None;
    let marks = app.filters.marks();
    let hidden = marks.hidden_count();
    let disabled = marks.disabled_count();

    let id = egui::Id::unique("filter_dialog");
    let area = egui::Modal::default_area(id).fade_in(false);
    egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
        ui.set_min_width(620.0);
        ui.heading(tr.t("Filter"));
        ui.label(
            RichText::new(tr.t(
                "Hide matching objects, or disable them (shown in grey and not \
                 selectable). Inverse keeps the matches and filters the rest.",
            ))
            .weak()
            .size(11.5),
        );
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.label(
                RichText::new(format!("{hidden} {} · {disabled} {}", tr.t("hidden"), tr.t("disabled"))).monospace(),
            );
            if !app.filters.entries.is_empty() && ui.button(tr.t("Clear all")).clicked() {
                app.filters.clear();
                changed = true;
            }
        });
        ui.separator();

        egui::ScrollArea::vertical()
            .id_salt("filter_rows")
            .max_height(280.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if app.filters.entries.is_empty() {
                    ui.label(RichText::new(tr.t("No filters.")).weak());
                }
                let count = app.filters.entries.len();
                for index in 0..count {
                    crate::ui::rtl::horizontal(ui, |ui| {
                        let entry = &mut app.filters.entries[index];
                        let key = crate::filter::multikey_label(index)
                            .map(|key| key.to_string())
                            .unwrap_or_default();
                        ui.label(RichText::new(key).monospace().weak())
                            .on_hover_text(tr.t("Multikey number for Ctrl+Alt+E / Ctrl+Alt+H"));
                        if ui.checkbox(&mut entry.enabled, tr.t("")).changed() {
                            changed = true;
                        }
                        egui::ComboBox::from_id_salt(("filter_mode", index))
                            .width(84.0)
                            .selected_text(entry.mode.label())
                            .show_ui(ui, |ui| {
                                for mode in [FilterMode::Hide, FilterMode::Disable] {
                                    if ui
                                        .selectable_value(&mut entry.mode, mode, mode.label())
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                }
                            });
                        if ui.checkbox(&mut entry.inverted, tr.t("inverse")).changed() {
                            changed = true;
                        }
                        let valid = rosm_core::search::SearchQuery::parse(&entry.expression).is_ok();
                        let mut text = entry.expression.clone();
                        let response = ui.add(
                            TextEdit::singleline(&mut text)
                                .desired_width(250.0)
                                .text_color_opt((!valid).then_some(ui.visuals().error_fg_color))
                                .hint_text(tr.t("highway=track")),
                        );
                        if response.changed() {
                            entry.expression = text;
                            changed = true;
                        }
                        if !valid {
                            response.on_hover_text(tr.t("This is not a valid search expression"));
                        }
                        if ui
                            .add_enabled(index > 0, egui::Button::new(tr.t("^")).frame(false))
                            .on_hover_text(tr.t("Move up"))
                            .clicked()
                        {
                            move_up = Some(index);
                        }
                        if ui
                            .add_enabled(
                                index + 1 < count,
                                egui::Button::new(tr.t("v")).frame(false),
                            )
                            .on_hover_text(tr.t("Move down"))
                            .clicked()
                        {
                            move_down = Some(index);
                        }
                        if ui
                            .button(tr.t("×"))
                            .on_hover_text(tr.t("Remove this filter"))
                            .clicked()
                        {
                            remove = Some(index);
                        }
                    });
                }
            });

        ui.separator();
        ui.label(RichText::new(tr.t("Add a filter")).strong());
        crate::ui::rtl::horizontal(ui, |ui| {
            egui::ComboBox::from_id_salt("filter_new_mode")
                .width(84.0)
                .selected_text(app.filters.new_mode.label())
                .show_ui(ui, |ui| {
                    for mode in [FilterMode::Hide, FilterMode::Disable] {
                        ui.selectable_value(&mut app.filters.new_mode, mode, mode.label());
                    }
                });
            ui.checkbox(&mut app.filters.new_inverted, tr.t("inverse"));
            let response = ui.add(
                TextEdit::singleline(&mut app.filters.new_expression)
                    .desired_width(300.0)
                    .hint_text(tr.t("landuse, building, highway=track, type:node …")),
            );
            let submitted =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if ui.button(tr.t("Add")).clicked() || submitted {
                match app.filters.add() {
                    Ok(()) => {
                        app.filters.error = None;
                        changed = true;
                    }
                    Err(error) => app.filters.error = Some(error),
                }
            }
        });
        if let Some(error) = &app.filters.error {
            ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
        }
        ui.label(
            RichText::new(tr.t(
                "The JOSM search syntax from Ctrl+F works here, including type:, \
                 key=value, key~text, selected, modified and parentheses. \
                 Ctrl+Alt+E then a row number toggles a filter, Ctrl+Alt+H its hide mode.",
            ))
            .weak()
            .size(11.0),
        );
        ui.separator();
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui.button(tr.t("Close")).clicked() {
                close = true;
            }
            ui.label(
                RichText::new(tr.t("Filters are saved in the config file."))
                    .weak()
                    .size(11.5),
            );
        });
    });

    if let Some(index) = remove {
        app.filters.remove(index);
        changed = true;
    }
    if let Some(index) = move_up {
        app.filters.move_up(index);
        changed = true;
    }
    if let Some(index) = move_down {
        app.filters.move_down(index);
        changed = true;
    }
    if changed {
        app.remember_ui_settings();
        app.sync_filters();
    }
    if close {
        app.filters.open = false;
    }
}
