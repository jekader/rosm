//! The validator window: run the checks and click an error to select it.

use egui::{Button, RichText, ScrollArea};

use crate::app::RosmApp;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    validator_window(app, ui);
    management_window(app, ui);
}

fn validator_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.validator.open {
        return;
    }
    let mut open = true;
    egui::Window::new("Validator")
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.horizontal(|ui| {
                if ui.button("Run validation").clicked() {
                    app.run_validator();
                }
                ui.label(
                    RichText::new(format!(
                        "{} error(s), {} warning(s)",
                        app.validator.error_count(),
                        app.validator.warning_count()
                    ))
                    .weak(),
                );
            });
            ui.separator();
            if app.validator.errors.is_empty() {
                ui.label(RichText::new("No problems found.").weak());
                return;
            }
            let mut clicked = None;
            let mut fixed = None;
            let mut ignored = None;
            ScrollArea::vertical()
                .max_height(340.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (index, error) in app.validator.errors.iter().enumerate() {
                        let color = match error.severity {
                            rosm_core::validation::Severity::Error => {
                                ui.visuals().error_fg_color
                            }
                            rosm_core::validation::Severity::Warning => {
                                egui::Color32::from_rgb(230, 190, 90)
                            }
                            rosm_core::validation::Severity::Other => ui.visuals().weak_text_color(),
                        };
                        let where_ = error
                            .primitives
                            .first()
                            .map(|primitive| primitive.label())
                            .unwrap_or_else(|| "-".to_owned());
                        let label = format!(
                            "[{}] {}  ({where_}): {}",
                            error.severity.label(),
                            error.test,
                            error.summary()
                        );
                        ui.horizontal(|ui| {
                            if ui
                                .selectable_label(
                                    app.validator.selected == Some(index),
                                    RichText::new(label).color(color),
                                )
                                .clicked()
                            {
                                clicked = Some(index);
                            }
                            if let Some(fix) = error.fixes.first()
                                && ui
                                    .small_button("Fix")
                                    .on_hover_text(fix.label())
                                    .clicked()
                            {
                                fixed = Some(index);
                            }
                            if ui
                                .small_button("Ignore")
                                .on_hover_text("Add this error to the ignore list")
                                .clicked()
                            {
                                ignored = Some(index);
                            }
                        });
                    }
                });
            if let Some(index) = clicked {
                app.select_validation_error(index);
            }
            if let Some(index) = fixed {
                app.fix_validation_error(index);
            }
            if let Some(index) = ignored {
                app.ignore_validation_error(index);
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        app.validator
                            .errors
                            .iter()
                            .any(|error| !error.fixes.is_empty()),
                        Button::new("Fix all"),
                    )
                    .clicked()
                {
                    app.fix_all_validation_errors();
                }
                if ui
                    .button("Manage ignored…")
                    .on_hover_text("Edit the ignore list and the enabled validator rules")
                    .clicked()
                {
                    app.open_validator_management();
                }
                ui.label(
                    RichText::new("Click an entry to select the primitive it is about.")
                        .weak()
                        .size(11.5),
                );
            });
        });
    if !open {
        app.validator.open = false;
    }
}

/// JOSM's `ValidatorListManagementDialog`: the ignore list plus the rule
/// toggles that also live in Preferences → Validator.
fn management_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.validator.management_open {
        return;
    }
    let ignored: Vec<String> = app.validator.ignored.iter().cloned().collect();
    let mut remove: Option<String> = None;
    let mut clear = false;
    let mut close = false;
    let mut test_change: Option<(String, bool)> = None;
    let mut severity_change: Option<(String, Option<rosm_core::validation::Severity>)> = None;
    let mut style_change: Option<(String, bool)> = None;
    let mut open = true;

    egui::Window::new("Validator list management")
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label(RichText::new("Ignored errors").strong());
            ui.label(
                RichText::new(
                    "Ignored errors stay out of every validation run until they are \
                     removed here.",
                )
                .weak()
                .size(11.5),
            );
            if ignored.is_empty() {
                ui.label(RichText::new("The ignore list is empty.").weak());
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("validator_ignored")
                    .max_height(140.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for key in &ignored {
                            ui.horizontal(|ui| {
                                ui.monospace(key);
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button("Remove").clicked() {
                                            remove = Some(key.clone());
                                        }
                                    },
                                );
                            });
                            ui.separator();
                        }
                    });
                if ui.button("Clear the ignore list").clicked() {
                    clear = true;
                }
            }

            ui.separator();
            ui.label(RichText::new("Rules").strong());
            ui.label(
                RichText::new(
                    "Switch checks off or override their severity; these are the same \
                     choices as Preferences → Validator.",
                )
                .weak()
                .size(11.5),
            );
            egui::ScrollArea::vertical()
                .id_salt("validator_management_rules")
                .max_height(220.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Grid::new("validator_management_grid")
                        .num_columns(2)
                        .spacing([16.0, 3.0])
                        .striped(true)
                        .show(ui, |ui| {
                            for name in app.validator.test_names() {
                                let mut enabled = app.validator.test_enabled(&name);
                                if ui.checkbox(&mut enabled, &name).changed() {
                                    test_change = Some((name.clone(), enabled));
                                }
                                let current = app.validator.severity_override(&name);
                                let label =
                                    current.map(|severity| severity.label()).unwrap_or("Default");
                                egui::ComboBox::from_id_salt(("management_severity", &name))
                                    .width(92.0)
                                    .selected_text(label)
                                    .show_ui(ui, |ui| {
                                        if ui
                                            .selectable_label(current.is_none(), "Default")
                                            .clicked()
                                        {
                                            severity_change = Some((name.clone(), None));
                                        }
                                        for severity in [
                                            rosm_core::validation::Severity::Error,
                                            rosm_core::validation::Severity::Warning,
                                            rosm_core::validation::Severity::Other,
                                        ] {
                                            if ui
                                                .selectable_label(
                                                    current == Some(severity),
                                                    severity.label(),
                                                )
                                                .clicked()
                                            {
                                                severity_change =
                                                    Some((name.clone(), Some(severity)));
                                            }
                                        }
                                    });
                                ui.end_row();
                            }
                        });
                });

            ui.separator();
            ui.label(RichText::new("Tag checker rules").strong());
            egui::Grid::new("validator_management_checkers")
                .num_columns(2)
                .spacing([16.0, 3.0])
                .striped(true)
                .show(ui, |ui| {
                    for (id, label) in crate::mapcss::checker::STYLESHEETS {
                        let mut enabled = app.validator.checker_style_enabled(id);
                        if ui.checkbox(&mut enabled, *label).changed() {
                            style_change = Some(((*id).to_owned(), enabled));
                        }
                        ui.label("");
                        ui.end_row();
                    }
                });

            ui.separator();
            if ui.button("Close").clicked() {
                close = true;
            }
        });

    if let Some(key) = remove {
        app.unignore_validation_error(&key);
    }
    if clear {
        app.clear_ignored_validation_errors();
    }
    if let Some((name, enabled)) = test_change {
        app.validator.set_test_enabled(&name, enabled);
        app.persist_validator_preferences();
    }
    if let Some((name, severity)) = severity_change {
        app.validator.set_severity_override(&name, severity);
        app.persist_validator_preferences();
    }
    if let Some((id, enabled)) = style_change {
        app.validator.set_checker_style_enabled(&id, enabled);
        app.persist_validator_preferences();
    }
    if close || !open {
        app.validator.management_open = false;
    }
}
