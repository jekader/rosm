//! The save/load session window.

use std::path::PathBuf;

use egui::RichText;

use crate::app::RosmApp;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.session.dialog {
        return;
    }
    let mut open = true;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "session",
        tr.t("Session"),
        egui::vec2(420.0, 260.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            ui.label(tr.t("Session file (open file, viewport and layers):"));
            let path = if app.session.path_input.is_empty() {
                tr.t("/path/to/editor.rosmsession").to_owned()
            } else {
                app.session.path_input.clone()
            };
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.label(RichText::new(path).weak());
                if ui.button(tr.t("Browse…")).clicked() {
                    app.pick_session_file();
                }
            });
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui.button(tr.t("Save")).clicked() {
                    save_session(app);
                }
                if ui.button(tr.t("Load")).clicked() {
                    load_session(app);
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    app.session.dialog = false;
                }
            });
            if let Some(error) = &app.session.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new(tr.t(
                    "Loading reopens the OSM file and restores the centre, zoom, theme, \
                     layer visibility, GPX layers and imagery URLs.",
                ))
                .weak()
                .size(11.5),
            );
        });
    if !open {
        app.session.dialog = false;
    }
}

fn path_of(app: &RosmApp) -> Option<PathBuf> {
    let text = app.session.path_input.trim();
    (!text.is_empty()).then(|| PathBuf::from(text))
}

fn save_session(app: &mut RosmApp) {
    let Some(path) = path_of(app) else {
        app.session.error = Some("Enter a session file path".to_owned());
        return;
    };
    match app.save_session(&path) {
        Ok(()) => {
            app.session.error = None;
            app.session.dialog = false;
        }
        Err(error) => app.session.error = Some(error),
    }
}

fn load_session(app: &mut RosmApp) {
    let Some(path) = path_of(app) else {
        app.session.error = Some("Enter a session file path".to_owned());
        return;
    };
    match app.load_session(&path) {
        Ok(()) => {
            app.session.error = None;
            app.session.dialog = false;
        }
        Err(error) => app.session.error = Some(error),
    }
}
