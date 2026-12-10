//! Layer dialogs: add an imagery background or import a GPX file.

use egui::{RichText, TextEdit};

use crate::app::RosmApp;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    imagery_window(app, ui);
    gpx_window(app, ui);
    gpx_merge_window(app, ui);
    save_layers_window(app, ui);
}

/// JOSM's `MergeGpxLayerDialog`: choose which GPX elements become OSM data.
fn gpx_merge_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.layers.gpx_merge_dialog {
        return;
    }
    let mut open = true;
    let mut merge = false;
    let source = app
        .layers
        .gpx_merge_index
        .and_then(|index| app.layers.items.get(index))
        .map(|layer| layer.name().to_owned())
        .unwrap_or_else(|| "GPX".to_owned());
    egui::Window::new(tr.t("Merge GPX layer"))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label(format!("{} {source} {}", tr.t("Convert"), tr.t("into the active data layer.")));
            ui.checkbox(&mut app.layers.gpx_merge.tracks, tr.t("Track segments to ways"));
            ui.checkbox(&mut app.layers.gpx_merge.routes, tr.t("Routes to ways"));
            ui.checkbox(&mut app.layers.gpx_merge.waypoints, tr.t("Waypoints to nodes"));
            ui.label(
                RichText::new(tr.t(
                    "Ways keep the track/route name and a gpx:type tag; waypoints keep \
                     their name. The GPX layer is removed after a successful conversion.",
                ))
                .weak()
                .size(11.0),
            );
            if let Some(error) = &app.layers.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.horizontal(|ui| {
                if ui.button(tr.t("Convert")).clicked() {
                    merge = true;
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    app.layers.gpx_merge_dialog = false;
                }
            });
        });
    if !open {
        app.layers.gpx_merge_dialog = false;
    }
    if merge {
        if let Err(error) = app.merge_gpx_layer() {
            app.layers.error = Some(error);
        }
    }
}

/// JOSM's `SaveLayersDialog`: one file per checked data layer.
fn save_layers_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.shell.save_layers_dialog {
        return;
    }
    let mut open = true;
    let mut save = false;
    let mut browse: Option<usize> = None;
    egui::Window::new(tr.t("Save layers"))
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label(
                RichText::new(tr.t(
                    "Choose which data layers to write and where. An existing source \
                     path is prefilled; edit it for Save as.",
                ))
                .weak()
                .size(11.5),
            );
            ui.separator();
            egui::Grid::new("save_layers_grid")
                .num_columns(3)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    for (index, row) in app.shell.save_layers.iter_mut().enumerate() {
                        ui.checkbox(&mut row.include, tr.t(""));
                        let mut name = row.name.clone();
                        if row.active {
                            name.push_str(" (active)");
                        }
                        if row.dirty {
                            name.push_str(" •");
                        }
                        ui.label(name);
                        ui.horizontal(|ui| {
                            let path = if row.path.is_empty() {
                                tr.t("/path/to/layer.osm").to_owned()
                            } else {
                                row.path.clone()
                            };
                            ui.label(RichText::new(path).weak());
                            if ui.button(tr.t("Browse…")).clicked() {
                                browse = Some(index);
                            }
                        });
                        ui.end_row();
                    }
                });
            if let Some(error) = &app.shell.save_layers_error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button(tr.t("Save selected")).clicked() {
                    save = true;
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    app.shell.save_layers_dialog = false;
                }
            });
        });
    if !open {
        app.shell.save_layers_dialog = false;
    }
    if let Some(index) = browse {
        app.pick_save_layer_file(index);
    }
    if save {
        // Let the dialog show why a path was rejected instead of closing.
        if let Err(error) = app.save_layers() {
            app.shell.save_layers_error = Some(error);
        }
    }
}

fn imagery_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.layers.imagery_dialog {
        return;
    }
    let mut open = true;
    let presets: Vec<crate::imagery::ImageryPreset> = app
        .layers
        .visible_imagery_presets()
        .into_iter()
        .cloned()
        .collect();
    egui::Window::new(tr.t("Add imagery layer"))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label(tr.t("Service presets:"));
            egui::ScrollArea::vertical()
                .id_salt("imagery_presets")
                .max_height(150.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for preset in &presets {
                        let response = ui.add(
                            egui::Button::new(preset.label())
                                .min_size(egui::vec2(360.0, 0.0)),
                        );
                        if response.clicked() {
                            app.layers.imagery_url = preset.url.clone();
                            app.layers.imagery_name = preset.name.clone();
                        }
                    }
                });
            ui.separator();
            ui.label(tr.t(
                "Tile URL template ({z}, {x} and {y}) or a WMS GetMap template \
                 ({bbox}, {width}, {height}, optional {proj}):",
            ));
            let response = ui.add(
                TextEdit::singleline(&mut app.layers.imagery_url)
                    .desired_width(380.0)
                    .hint_text(tr.t("https://tile.openstreetmap.org/{z}/{x}/{y}.png")),
            );
            if response.changed() {
                app.layers.imagery_name.clear();
            }
            ui.horizontal(|ui| {
                if ui.button(tr.t("Add")).clicked() {
                    app.add_imagery_layer();
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    app.layers.imagery_dialog = false;
                }
            });
            if !app.layers.imagery_warnings.is_empty() {
                ui.collapsing("Imagery file warnings", |ui| {
                    for warning in &app.layers.imagery_warnings {
                        ui.label(RichText::new(warning).weak().size(11.0));
                    }
                });
            }
            if let Some(error) = &app.layers.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new(tr.t(
                    "Tiles are fetched on demand and cached; 4 requests per frame at most.",
                ))
                .weak()
                .size(11.5),
            );
        });
    if !open {
        app.layers.imagery_dialog = false;
    }
}

fn gpx_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.layers.gpx_dialog {
        return;
    }
    let mut open = true;
    egui::Window::new(tr.t("Import GPX"))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label(tr.t("Path to a GPX file:"));
            let path = if app.layers.gpx_path.is_empty() {
                tr.t("/path/to/track.gpx").to_owned()
            } else {
                app.layers.gpx_path.clone()
            };
            ui.horizontal(|ui| {
                ui.label(RichText::new(path).weak());
                if ui.button(tr.t("Browse…")).clicked() {
                    app.pick_gpx_file();
                }
            });
            ui.horizontal(|ui| {
                if ui.button(tr.t("Import")).clicked() {
                    app.import_gpx_layer();
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    app.layers.gpx_dialog = false;
                }
            });
            if let Some(error) = &app.layers.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new(tr.t("Tracks, routes and waypoints are drawn over the OSM data."))
                    .weak()
                    .size(11.5),
            );
        });
    if !open {
        app.layers.gpx_dialog = false;
    }
}
