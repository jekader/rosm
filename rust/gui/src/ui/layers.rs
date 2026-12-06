//! Layer dialogs: add an imagery background or import a GPX file.

use egui::{RichText, TextEdit};

use crate::app::RosmApp;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    imagery_window(app, ui);
    gpx_window(app, ui);
}

fn imagery_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.layers.imagery_dialog {
        return;
    }
    let mut open = true;
    egui::Window::new("Add imagery layer")
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label("Tile URL template ({z}, {x} and {y} are replaced):");
            ui.add(
                TextEdit::singleline(&mut app.layers.imagery_url)
                    .desired_width(380.0)
                    .hint_text("https://tile.openstreetmap.org/{z}/{x}/{y}.png"),
            );
            ui.horizontal(|ui| {
                if ui.button("Add").clicked() {
                    app.add_imagery_layer();
                }
                if ui.button("Cancel").clicked() {
                    app.layers.imagery_dialog = false;
                }
            });
            if let Some(error) = &app.layers.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Tiles are fetched on demand and cached; 4 requests per frame at most.",
                )
                .weak()
                .size(11.5),
            );
        });
    if !open {
        app.layers.imagery_dialog = false;
    }
}

fn gpx_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.layers.gpx_dialog {
        return;
    }
    let mut open = true;
    egui::Window::new("Import GPX")
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label("Path to a GPX file:");
            let response = ui.add(
                TextEdit::singleline(&mut app.layers.gpx_path)
                    .desired_width(380.0)
                    .hint_text("/path/to/track.gpx"),
            );
            let submitted =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            ui.horizontal(|ui| {
                if ui.button("Import").clicked() || submitted {
                    app.import_gpx_layer();
                }
                if ui.button("Cancel").clicked() {
                    app.layers.gpx_dialog = false;
                }
            });
            if let Some(error) = &app.layers.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new("Tracks, routes and waypoints are drawn over the OSM data.")
                    .weak()
                    .size(11.5),
            );
        });
    if !open {
        app.layers.gpx_dialog = false;
    }
}
