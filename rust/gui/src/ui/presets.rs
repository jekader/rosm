//! The tagging preset search window.
//!
//! Presets are the built-in tag sets from `rosm_core::preset`. The window
//! searches them live and applies one to every selected primitive, each as one
//! undoable core command.

use egui::{RichText, ScrollArea, TextEdit};

use crate::app::RosmApp;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.shell.presets_dialog {
        return;
    }
    let ctx = ui.ctx().clone();
    let mut open = true;
    let mut apply: Option<rosm_core::Preset> = None;
    egui::Window::new("Presets")
        .open(&mut open)
        .default_width(360.0)
        .resizable(true)
        .show(&ctx, |ui| {
            let response = ui.add(
                TextEdit::singleline(&mut app.shell.preset_query)
                    .desired_width(330.0)
                    .hint_text("search presets by name, group or tag"),
            );
            if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                if let Some(first) = rosm_core::preset::search(&app.shell.preset_query).first() {
                    apply = Some(**first);
                }
            }
            ui.separator();
            let found = rosm_core::preset::search(&app.shell.preset_query);
            if found.is_empty() {
                ui.label(RichText::new("No matching presets.").weak());
            }
            ScrollArea::vertical()
                .max_height(280.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for preset in found {
                        let tags = preset
                            .tags
                            .iter()
                            .map(|(key, value)| format!("{key}={value}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        let response = ui.add(
                            egui::Button::new(format!("{}  {tags}", preset.label()))
                                .min_size(egui::vec2(330.0, 0.0)),
                        );
                        if response.clicked() {
                            apply = Some(*preset);
                        }
                    }
                });
            ui.separator();
            ui.label(
                RichText::new(
                    "Click a preset (or press Enter) to apply it to the selection. \
                     Every primitive gets the tags as one undoable command.",
                )
                .weak()
                .size(11.5),
            );
        });
    if !open {
        app.shell.presets_dialog = false;
    }
    if let Some(preset) = apply {
        app.apply_preset(preset);
    }
}
