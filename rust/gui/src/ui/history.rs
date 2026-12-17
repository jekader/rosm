//! The object history window: every server version of one primitive, a tag
//! comparison and the revert button.
//!
//! The state and the revert command live in [`crate::history`]; this module is
//! only the egui view.

use egui::RichText;

use crate::app::RosmApp;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.history.open {
        return;
    }
    let ctx = ui.ctx().clone();
    let mut open = true;
    crate::ui::windows::window(
        app,
        &ctx,
        "object_history",
        tr.t("Object history"),
        egui::vec2(560.0, 520.0),
    )
    .open(&mut open)
    .show(&ctx, |ui| {
            let title = app
                .history
                .primitive
                .map(|primitive| {
                    super::presets::preset_display_name(
                        &app.editor.data,
                        &app.presets,
                        primitive,
                        tr,
                    )
                    .unwrap_or_else(|| primitive.label())
                })
                .unwrap_or_else(|| "No primitive".to_owned());
            ui.heading(title);
            ui.separator();
            if let Some(error) = &app.history.error {
                ui.label(RichText::new(error).color(egui::Color32::from_rgb(240, 120, 120)));
                ui.separator();
            }
            if app.history.versions.is_empty() {
                ui.label(
                    RichText::new(tr.t(
                        "No versions loaded. Select one primitive and open Edit -> Object \
                         history… (Ctrl+H).",
                    ))
                    .weak(),
                );
                return;
            }
            let mut selected = app.history.selected;
            let mut reference = app.history.reference;
            egui::ScrollArea::vertical()
                .max_height(180.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (index, version) in app.history.versions.iter().enumerate() {
                        let label = format!(
                            "{} · {} {}",
                            version.label(),
                            tr.t("changeset"),
                            version
                                .changeset
                                .map(|id| id.to_string())
                                .unwrap_or_else(|| "-".to_owned())
                        );
                        if ui.selectable_label(selected == Some(index), label).clicked() {
                            selected = Some(index);
                        }
                    }
                });
            app.history.selected = selected;
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.label(tr.t("Compare with:"));
                let reference_text = reference
                    .and_then(|index| app.history.versions.get(index))
                    .map(|version| version.label())
                    .unwrap_or_else(|| "(previous version)".to_owned());
                egui::ComboBox::from_id_salt("history_reference")
                    .selected_text(reference_text)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(reference.is_none(), tr.t("(previous version)"))
                            .clicked()
                        {
                            reference = None;
                        }
                        for (index, version) in app.history.versions.iter().enumerate() {
                            if ui
                                .selectable_label(reference == Some(index), version.label())
                                .clicked()
                            {
                                reference = Some(index);
                            }
                        }
                    });
            });
            app.history.reference = reference;
            ui.separator();
            if let Some(index) = app.history.selected {
                ui.label(RichText::new(tr.t("Geometry")).strong());
                ui.label(app.history.geometry_summary(index));
                ui.add_space(4.0);
            }
            ui.label(RichText::new(tr.t("Tags")).strong());
            let mut restore_selected = app.history.restore_selected.clone();
            egui::Grid::new("history_tags")
                .num_columns(4)
                .striped(true)
                .show(ui, |ui| {
                    ui.label("");
                    ui.label(RichText::new(tr.t("Key")).strong());
                    ui.label(RichText::new(tr.t("Reference")).strong());
                    ui.label(RichText::new(tr.t("Selected")).strong());
                    ui.end_row();
                    for row in app.history.tag_diff() {
                        let can_restore = row.selected.is_some();
                        let mut checked = can_restore && restore_selected.contains(&row.key);
                        let response = ui
                            .add_enabled(can_restore, egui::Checkbox::new(&mut checked, ""));
                        let response = if can_restore {
                            response.on_hover_text(tr.t(
                                "Tick to restore this tag from the selected version",
                            ))
                        } else {
                            response.on_disabled_hover_text(tr.t(
                                "This tag does not exist in the selected version",
                            ))
                        };
                        if response.changed() {
                            if checked {
                                restore_selected.insert(row.key.clone());
                            } else {
                                restore_selected.remove(&row.key);
                            }
                        }
                        ui.label(&row.key);
                        ui.label(
                            row.reference
                                .as_deref()
                                .map(|value| value.to_owned())
                                .unwrap_or_else(|| "-".to_owned()),
                        );
                        let selected_text = row
                            .selected
                            .as_deref()
                            .map(|value| value.to_owned())
                            .unwrap_or_else(|| "-".to_owned());
                        if row.changed() {
                            ui.label(RichText::new(selected_text).color(
                                egui::Color32::from_rgb(240, 180, 90),
                            ));
                        } else {
                            ui.label(selected_text);
                        }
                        ui.end_row();
                    }
                });
            app.history.restore_selected = restore_selected;
            ui.separator();
            crate::ui::rtl::horizontal(ui, |ui| {
                let can_revert = app.history.selected.is_some();
                if ui
                    .add_enabled(can_revert, egui::Button::new(tr.t("Revert to this version")))
                    .clicked()
                {
                    app.revert_history_version();
                }
                if ui.button(tr.t("Close")).clicked() {
                    app.history.close();
                }
                if let Some(status) = &app.history.status {
                    ui.label(RichText::new(status).weak());
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(tr.t(
                    "Reverting restores the old tags and geometry as one undoable command; \
                     the primitive stays at its current server version so the change \
                     uploads as a normal modification.",
                ))
                .weak()
                .size(11.5),
            );
        });
    if !open {
        app.history.close();
    }
}
