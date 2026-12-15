//! The map style chooser.
//!
//! Lists the embedded JOSM default and minimal styles plus any `.mapcss`
//! files found in `$ROSM_STYLES_DIR` (or `$XDG_CONFIG_HOME/rosm/styles`).
//! Selecting an entry parses it through [`crate::mappaint::MapStyle`], makes it
//! the active paint style and persists its id in the settings file.

use std::path::PathBuf;

use egui::RichText;

use crate::app::RosmApp;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.shell.style_dialog {
        return;
    }
    let mut open = true;
    let mut toggle: Option<(String, bool)> = None;
    let mut reorder: Option<(String, i32)> = None;
    let mut load_path: Option<PathBuf> = None;
    let current = app.map.style.source_id.clone();
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "map_style",
        tr.t("Map style"),
        egui::vec2(430.0, 420.0),
    )
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            ui.label(
                RichText::new(tr.t(
                    "MapCSS stylesheets painted onto the map canvas, bottom first; \
                     a later style overlays the ones below it.",
                ))
                .weak(),
            );
            ui.separator();
            ui.label(RichText::new(tr.t("Active styles")).strong());
            let enabled = app.map.style.enabled_entries();
            let count = enabled.len();
            for (index, entry) in enabled.iter().enumerate() {
                let id = entry.id();
                crate::ui::rtl::horizontal(ui, |ui| {
                    let mut on = true;
                    if ui
                        .checkbox(&mut on, tr.t(&entry.name))
                        .on_hover_text(tr.t(if count > 1 {
                            "Disable this style"
                        } else {
                            "At least one style must stay enabled"
                        }))
                        .changed()
                        && !on
                    {
                        toggle = Some((id.clone(), false));
                    }
                    if index + 1 < count
                        && ui
                            .small_button(tr.t("Up"))
                            .on_hover_text(tr.t("Paint this style later (on top)"))
                            .clicked()
                    {
                        reorder = Some((id.clone(), 1));
                    }
                    if index > 0
                        && ui
                            .small_button(tr.t("Down"))
                            .on_hover_text(tr.t("Paint this style earlier (below)"))
                            .clicked()
                    {
                        reorder = Some((id.clone(), -1));
                    }
                    if id == current {
                        ui.label(RichText::new(tr.t("topmost")).weak().size(11.0));
                    }
                });
            }
            let available: Vec<_> = app
                .map
                .style
                .entries
                .iter()
                .filter(|entry| !app.map.style.is_enabled(&entry.id()))
                .cloned()
                .collect();
            if !available.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new(tr.t("Available styles")).weak());
                for entry in available {
                    if ui
                        .button(format!("{} {}", tr.t("Enable"), tr.t(&entry.name)))
                        .clicked()
                    {
                        toggle = Some((entry.id(), true));
                    }
                }
            }
            ui.separator();
            if !app.map.style.settings().is_empty()
                && ui.button(tr.t("Style settings…")).clicked()
            {
                app.shell.style_settings_dialog = true;
                app.shell.style_settings_error = None;
            }
            ui.separator();
            ui.label(RichText::new(tr.t("Load a stylesheet")).strong());
            crate::ui::rtl::horizontal(ui, |ui| {
                let path = if app.shell.style_path_input.is_empty() {
                    tr.t("/path/to/style.mapcss").to_owned()
                } else {
                    app.shell.style_path_input.clone()
                };
                ui.label(RichText::new(path).weak());
                if ui.button(tr.t("Browse…")).clicked() {
                    app.pick_style_file();
                }
                if ui.button(tr.t("Load")).clicked() {
                    let path = PathBuf::from(app.shell.style_path_input.trim());
                    if path.as_os_str().is_empty() {
                        app.shell.style_error = Some(tr.t("Choose a .mapcss file").to_owned());
                    } else {
                        load_path = Some(path);
                    }
                }
            });
            ui.label(
                RichText::new(tr.t(
                    "Styles are also discovered in ROSM_STYLES_DIR or \
                     $XDG_CONFIG_HOME/rosm/styles. @import is resolved relative to \
                     the loaded file.",
                ))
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
    if let Some((id, enabled)) = toggle {
        match app.map.style.set_enabled(&id, enabled) {
            Ok(()) => {
                app.shell.style_error = app.persist_settings().err();
                app.shell.set_status(if enabled {
                    format!("{}: {id}", tr.t("Map style enabled"))
                } else {
                    format!("{}: {id}", tr.t("Map style disabled"))
                });
            }
            Err(error) => app.shell.style_error = Some(error),
        }
    }
    if let Some((id, delta)) = reorder
        && app.map.style.move_style(&id, delta)
    {
        app.shell.style_error = app.persist_settings().err();
        app.shell.set_status(format!("{}: {id}", tr.t("Map style order")));
    }
    if let Some(path) = load_path {
        match app.map.style.load_file(&path) {
            Ok(()) => {
                app.shell.style_error = None;
                app.shell.style_path_input.clear();
                if let Err(error) = app.persist_settings() {
                    app.shell.style_error = Some(error);
                }
                app.shell.set_status(app.shell.tf(
                    "Loaded map style {0} from {1}",
                    &[&tr.t(&app.map.style.name), &path.display()],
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
    let tr = app.shell.language;
    app.map.style.select(id)?;
    app.persist_settings()?;
    app.shell
        .set_status(format!("{}: {}", tr.t("Map style"), tr.t(&app.map.style.name)));
    Ok(())
}

/// The active style's `setting::*` declarations as checkboxes, with their
/// current values and their defaults.
fn settings_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.shell.style_settings_dialog {
        return;
    }
    let mut open = true;
    let settings = app.map.style.settings().to_vec();
    let style_name = app.map.style.name.clone();
    let mut changed: Option<(String, bool)> = None;
    let mut reset = false;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "map_style_settings",
        tr.t("Map style settings"),
        egui::vec2(420.0, 360.0),
    )
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            ui.label(
                RichText::new(app.shell.tf(
                    "Settings declared by the {0} style.",
                    &[&tr.t(&style_name)],
                ))
                .weak(),
            );
            ui.separator();
            if settings.is_empty() {
                ui.label(tr.t("This style does not declare any settings."));
                return;
            }
            for setting in &settings {
                let mut value = app
                    .map
                    .style
                    .setting_value(&setting.name)
                    .unwrap_or(setting.default);
                if ui.checkbox(&mut value, tr.t(&setting.label)).changed() {
                    changed = Some((setting.name.clone(), value));
                }
                crate::ui::rtl::horizontal(ui, |ui| {
                    ui.add_space(18.0);
                    ui.label(
                        RichText::new(format!(
                            "{}  ·  {}: {}",
                            setting.name,
                            tr.t("default"),
                            tr.t(if setting.default { "on" } else { "off" })
                        ))
                        .weak()
                        .size(11.0),
                    );
                });
            }
            ui.separator();
            if ui.button(tr.t("Reset to defaults")).clicked() {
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
            format!("{} {name}: {}", tr.t("Style setting"), tr.t(if value { "on" } else { "off" })),
        );
    }
    if reset {
        app.map.style.reset_settings();
        finish_setting_change(app, tr.t("Style settings reset to defaults").to_owned());
    }
}

fn finish_setting_change(app: &mut RosmApp, message: String) {
    app.shell.style_settings_error = app.persist_settings().err();
    app.shell.set_status(message);
}
