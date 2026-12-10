//! The save/load session window.

use std::path::PathBuf;

use egui::{RichText, TextEdit};

use crate::app::RosmApp;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.session.dialog {
        return;
    }
    let mut open = true;
    egui::Window::new(tr.t("Session"))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label(tr.t("Session file (open file, viewport and layers):"));
            let response = ui.add(
                TextEdit::singleline(&mut app.session.path_input)
                    .desired_width(380.0)
                    .hint_text(tr.t("/path/to/editor.rosmsession")),
            );
            let submitted =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            ui.horizontal(|ui| {
                if ui.button(tr.t("Save")).clicked() || submitted {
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
                RichText::new(
                    "Loading reopens the OSM file and restores the centre, zoom, theme, \
                     layer visibility, GPX layers and imagery URLs.",
                )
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
