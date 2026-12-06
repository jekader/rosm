//! OSM service windows: download from OSM and upload changes.

use egui::{Button, RichText};

use crate::app::RosmApp;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    download_window(app, ui);
    upload_window(app, ui);
}

fn download_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.services.download.open {
        return;
    }
    let mut open = true;
    egui::Window::new("Download from OSM")
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label("Bounding box to download (degrees):");
            egui::Grid::new("download_bbox")
                .num_columns(2)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    for (label, field) in [
                        ("Min lat", &mut app.services.download.min_lat),
                        ("Min lon", &mut app.services.download.min_lon),
                        ("Max lat", &mut app.services.download.max_lat),
                        ("Max lon", &mut app.services.download.max_lon),
                    ] {
                        ui.label(label);
                        ui.add(egui::TextEdit::singleline(field).desired_width(160.0));
                        ui.end_row();
                    }
                });
            ui.horizontal(|ui| {
                if ui
                    .button("Use current view")
                    .on_hover_text("Fill the box from the visible map")
                    .clicked()
                {
                    app.download_current_view();
                }
                if ui.button("Download").clicked() {
                    app.download_from_osm();
                }
                if ui.button("Cancel").clicked() {
                    app.services.download.open = false;
                }
            });
            if let Some(error) = &app.services.download.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Downloads every node, way and relation in the box and merges it \
                     into the current document as one undoable step.",
                )
                .weak()
                .size(11.5),
            );
        });
    if !open {
        app.services.download.open = false;
    }
}

fn upload_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.services.upload.open {
        return;
    }
    let mut open = true;
    egui::Window::new("Upload changes")
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            let pending = app.pending_upload_count();
            ui.label(format!("{pending} primitive(s) changed since the last upload."));
            ui.add_space(4.0);
            ui.label("Changeset tags:");
            egui::Grid::new("upload_tags")
                .num_columns(2)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    ui.label("Comment");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.services.upload.comment)
                            .desired_width(300.0)
                            .hint_text("What did you change?"),
                    );
                    ui.end_row();
                    ui.label("Source");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.services.upload.source)
                            .desired_width(300.0)
                            .hint_text("survey, Bing, ... (optional)"),
                    );
                    ui.end_row();
                });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        pending > 0 && app.api.has_token(),
                        Button::new("Upload"),
                    )
                    .on_hover_text("Create a changeset and send the changes")
                    .clicked()
                {
                    app.upload_changes();
                }
                if ui.button("Cancel").clicked() {
                    app.services.upload.open = false;
                }
            });
            if !app.api.has_token() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "No token: set ROSM_OSM_TOKEN or ROSM_OSM_TOKEN_FILE \
                         (ROSM_OSM_API_URL changes the server).",
                    )
                    .weak(),
                );
            }
            if let Some(error) = &app.services.upload.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "A 409 answer opens the conflict window; the changeset stays open \
                     until every conflict is resolved.",
                )
                .weak()
                .size(11.5),
            );
        });
    if !open {
        app.services.upload.open = false;
    }
}
