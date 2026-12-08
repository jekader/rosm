//! The map style chooser.
//!
//! Lists the embedded JOSM default and minimal styles plus any `.mapcss`
//! files found in `$ROSM_STYLES_DIR` (or `$XDG_CONFIG_HOME/rosm/styles`).
//! Selecting an entry parses it through [`crate::mappaint::MapStyle`], makes it
//! the active paint style and persists its id in the settings file.

use std::path::PathBuf;

use egui::{RichText, TextEdit};

use crate::app::RosmApp;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.shell.style_dialog {
        return;
    }
    let mut open = true;
    let mut selected: Option<String> = None;
    let mut load_path: Option<PathBuf> = None;
    let current = app.map.style.source_id.clone();
    egui::Window::new("Map style")
        .collapsible(false)
        .resizable(true)
        .default_width(430.0)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label(
                RichText::new("MapCSS stylesheets applied to the map canvas.").weak(),
            );
            ui.separator();
            let entries = app.map.style.entries.clone();
            for entry in entries {
                let selected_style = entry.id() == current;
                if ui
                    .selectable_label(selected_style, entry.name.clone())
                    .clicked()
                    && !selected_style
                {
                    selected = Some(entry.id());
                }
            }
            ui.separator();
            if !app.map.style.settings().is_empty()
                && ui.button("Style settings…").clicked()
            {
                app.shell.style_settings_dialog = true;
                app.shell.style_settings_error = None;
            }
            ui.separator();
            ui.label(RichText::new("Load a stylesheet").strong());
            ui.horizontal(|ui| {
                let response = ui.add(
                    TextEdit::singleline(&mut app.shell.style_path_input)
                        .desired_width(300.0)
                        .hint_text("/path/to/style.mapcss"),
                );
                let submitted = response.lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.button("Load").clicked() || submitted {
                    let path = PathBuf::from(app.shell.style_path_input.trim());
                    if path.as_os_str().is_empty() {
                        app.shell.style_error = Some("Enter a path to a .mapcss file".to_owned());
                    } else {
                        load_path = Some(path);
                    }
                }
            });
            ui.label(
                RichText::new(
                    "Styles are also discovered in ROSM_STYLES_DIR or \
                     $XDG_CONFIG_HOME/rosm/styles. @import is resolved relative to \
                     the loaded file.",
                )
                .weak()
                .size(11.0),
            );
            if let Some(error) = &app.shell.style_error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
        });
    if !open {
        app.shell.style_dialog = false;
    }
    if let Some(id) = selected {
        if let Err(error) = select_style(app, &id) {
            app.shell.style_error = Some(error);
        }
    }
    if let Some(path) = load_path {
        match app.map.style.load_file(&path) {
            Ok(()) => {
                app.shell.style_error = None;
                app.shell.style_path_input.clear();
                if let Err(error) = app.persist_settings() {
                    app.shell.style_error = Some(error);
                }
                app.shell.set_status(format!(
                    "Loaded map style {} from {}",
                    app.map.style.name,
                    path.display()
                ));
            }
            Err(error) => app.shell.style_error = Some(error),
        }
    }
    settings_window(app, ui);
}

/// Makes a catalog style active and persists the choice. Shared by the style
/// dialog and the Preferences dialog's Map style tab.
pub(crate) fn select_style(app: &mut RosmApp, id: &str) -> Result<(), String> {
    app.map.style.select(id)?;
    app.persist_settings()?;
    app.shell
        .set_status(format!("Map style: {}", app.map.style.name));
    Ok(())
}

/// The active style's `setting::*` declarations as checkboxes, with their
/// current values and their defaults.
fn settings_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.shell.style_settings_dialog {
        return;
    }
    let mut open = true;
    let settings = app.map.style.settings().to_vec();
    let style_name = app.map.style.name.clone();
    let mut changed: Option<(String, bool)> = None;
    let mut reset = false;
    egui::Window::new("Map style settings")
        .collapsible(false)
        .resizable(true)
        .default_width(420.0)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label(
                RichText::new(format!("Settings declared by the {style_name} style.")).weak(),
            );
            ui.separator();
            if settings.is_empty() {
                ui.label("This style does not declare any settings.");
                return;
            }
            for setting in &settings {
                let mut value = app
                    .map
                    .style
                    .setting_value(&setting.name)
                    .unwrap_or(setting.default);
                if ui.checkbox(&mut value, &setting.label).changed() {
                    changed = Some((setting.name.clone(), value));
                }
                ui.horizontal(|ui| {
                    ui.add_space(18.0);
                    ui.label(
                        RichText::new(format!(
                            "{}  ·  default: {}",
                            setting.name,
                            if setting.default { "on" } else { "off" }
                        ))
                        .weak()
                        .size(11.0),
                    );
                });
            }
            ui.separator();
            if ui.button("Reset to defaults").clicked() {
                reset = true;
            }
            if let Some(error) = &app.shell.style_settings_error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
        });
    if !open {
        app.shell.style_settings_dialog = false;
    }
    if let Some((name, value)) = changed {
        app.map.style.set_setting(&name, value);
        finish_setting_change(
            app,
            format!("Style setting {name}: {}", if value { "on" } else { "off" }),
        );
    }
    if reset {
        app.map.style.reset_settings();
        finish_setting_change(app, "Style settings reset to defaults".to_owned());
    }
}

fn finish_setting_change(app: &mut RosmApp, message: String) {
    app.shell.style_settings_error = app.persist_settings().err();
    app.shell.set_status(message);
}
