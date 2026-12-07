//! The tagging preset search window and the preset form.
//!
//! Presets are the JOSM-XML definitions from `rosm_core::preset::xml` (the
//! embedded catalog plus any installed preset files). The search window
//! searches them live; a preset with form fields opens the form, a preset
//! with only fixed tags is applied directly. Applying one tags every selected
//! primitive through the core, one undoable command per primitive.

use std::collections::HashMap;

use egui::{RichText, ScrollArea, TextEdit};

use crate::app::RosmApp;
use rosm_core::preset::xml::{FieldKind, PresetItem};

/// The form of one preset with editable fields.
#[derive(Clone, Debug)]
pub struct PresetForm {
    pub item: PresetItem,
    pub values: HashMap<String, String>,
}

impl PresetForm {
    /// Opens the form for `item`, prefilled from the first selected primitive's
    /// tags (or the preset defaults when nothing is selected).
    pub fn new(app: &RosmApp, item: PresetItem) -> Self {
        let tags = app
            .shell
            .selection
            .single()
            .and_then(|primitive| crate::osm::tags_of(&app.editor.data, primitive));
        let values = item.initial_values(tags);
        Self { item, values }
    }
}

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    search_window(app, ui);
    form_window(app, ui);
}

fn search_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.shell.presets_dialog {
        return;
    }
    let ctx = ui.ctx().clone();
    let mut open = true;
    // The preset to apply right away, or the one whose form to open.
    let mut apply: Option<PresetItem> = None;
    let mut configure: Option<PresetItem> = None;
    egui::Window::new("Presets")
        .open(&mut open)
        .default_width(380.0)
        .resizable(true)
        .show(&ctx, |ui| {
            let response = ui.add(
                TextEdit::singleline(&mut app.shell.preset_query)
                    .desired_width(350.0)
                    .hint_text("search presets by name, group or tag"),
            );
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.separator();
            let found = app.presets.search(&app.shell.preset_query);
            if found.is_empty() {
                ui.label(RichText::new("No matching presets.").weak());
            }
            let mut first = None;
            ScrollArea::vertical()
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for preset in found {
                        let summary = preset.tag_summary();
                        let label = if summary.is_empty() {
                            preset.label()
                        } else {
                            format!("{}  {summary}", preset.label())
                        };
                        let response = ui.add(
                            egui::Button::new(label).min_size(egui::vec2(350.0, 0.0)),
                        );
                        if response.clicked() {
                            if preset.fields.is_empty() {
                                apply = Some(preset.clone());
                            } else {
                                configure = Some(preset.clone());
                            }
                        }
                        first.get_or_insert(preset);
                    }
                });
            if enter {
                if let Some(preset) = first {
                    if preset.fields.is_empty() {
                        apply = Some(preset.clone());
                    } else {
                        configure = Some(preset.clone());
                    }
                }
            }
            ui.separator();
            ui.label(
                RichText::new(
                    "Click a preset (or press Enter) to apply it to the selection. \
                     Presets with fields open a form first. Every primitive gets \
                     the tags as one undoable command.",
                )
                .weak()
                .size(11.5),
            );
            if !app.presets.warnings.is_empty() {
                ui.collapsing("Preset file warnings", |ui| {
                    for warning in &app.presets.warnings {
                        ui.label(RichText::new(warning).weak().size(11.0));
                    }
                });
            }
        });
    if !open {
        app.shell.presets_dialog = false;
    }
    if let Some(item) = apply {
        app.apply_preset_item(&item, &HashMap::new());
    }
    if let Some(item) = configure {
        app.preset_form = Some(PresetForm::new(app, item));
    }
}

fn form_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let Some(form) = app.preset_form.clone() else {
        return;
    };
    let ctx = ui.ctx().clone();
    let mut open = true;
    let mut apply = false;
    let mut cancel = false;
    let title = format!("Preset: {}", form.item.name);
    egui::Window::new(title)
        .open(&mut open)
        .default_width(360.0)
        .resizable(true)
        .show(&ctx, |ui| {
            let Some(form) = app.preset_form.as_mut() else {
                return;
            };
            ui.label(RichText::new(form.item.label()).strong());
            ui.separator();
            for field in &form.item.fields {
                let value = form.values.entry(field.key.clone()).or_default();
                ui.horizontal(|ui| {
                    ui.label(&field.label);
                    match &field.kind {
                        FieldKind::Combo { values, editable, .. } => {
                            egui::ComboBox::from_id_salt(("preset-combo", &field.key))
                                .selected_text(if value.is_empty() {
                                    "-".to_owned()
                                } else {
                                    value.clone()
                                })
                                .show_ui(ui, |ui| {
                                    for choice in values {
                                        ui.selectable_value(value, choice.clone(), choice);
                                    }
                                });
                            if *editable {
                                ui.add(
                                    TextEdit::singleline(value)
                                        .desired_width(120.0)
                                        .hint_text("value"),
                                );
                            }
                        }
                        FieldKind::Check {
                            value_on, value_off, ..
                        } => {
                            let mut checked = *value == *value_on;
                            if ui.checkbox(&mut checked, "").changed() {
                                *value = if checked {
                                    value_on.clone()
                                } else {
                                    value_off.clone()
                                };
                            }
                            if !value.is_empty()
                                && ui
                                    .small_button("×")
                                    .on_hover_text("Leave the tag untouched")
                                    .clicked()
                            {
                                value.clear();
                            }
                        }
                        FieldKind::Text { .. } => {
                            ui.add(TextEdit::singleline(value).desired_width(180.0));
                        }
                        FieldKind::MultiSelect { values, .. } => {
                            ui.add(
                                TextEdit::singleline(value)
                                    .desired_width(180.0)
                                    .hint_text(values.join(",")),
                            );
                        }
                    }
                });
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Apply").clicked() {
                    apply = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
    if apply {
        if let Some(form) = app.preset_form.take() {
            app.apply_preset_item(&form.item, &form.values);
        }
    } else if cancel || !open {
        app.preset_form = None;
    }
}
