//! The validator window: run the checks and click an error to select it.

use egui::{Button, RichText, ScrollArea};

use crate::app::RosmApp;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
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
                        });
                    }
                });
            if let Some(index) = clicked {
                app.select_validation_error(index);
            }
            if let Some(index) = fixed {
                app.fix_validation_error(index);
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
