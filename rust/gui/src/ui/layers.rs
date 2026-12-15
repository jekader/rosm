//! Layer dialogs: add an imagery background or import a GPX file.

use egui::{RichText, TextEdit};

use crate::app::RosmApp;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    imagery_window(app, ui);
    gpx_window(app, ui);
    gpx_merge_window(app, ui);
    save_layers_window(app, ui);
    crate::ui::gpx::windows(app, ui);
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
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "merge_gpx",
        tr.t("Merge GPX layer"),
        egui::vec2(430.0, 240.0),
    )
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
            crate::ui::rtl::horizontal(ui, |ui| {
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
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "save_layers",
        tr.t("Save layers"),
        egui::vec2(560.0, 360.0),
    )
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
                        crate::ui::rtl::horizontal(ui, |ui| {
                            let path = if row.path.is_empty() {
                                tr.t("/path/to/layer.osm").to_owned()
                            } else {
                                row.path.clone()
                            };
                            ui.add(egui::Label::new(RichText::new(path).weak()).truncate());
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
            crate::ui::rtl::horizontal(ui, |ui| {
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
    let mut add = false;
    let mut apply: Option<usize> = None;
    let presets: Vec<crate::imagery::ImageryPreset> = app
        .layers
        .visible_imagery_presets()
        .into_iter()
        .cloned()
        .collect();
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "add_imagery",
        tr.t("Add imagery layer"),
        egui::vec2(440.0, 420.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            ui.label(tr.t("Service presets:"));
            egui::ScrollArea::vertical()
                .id_salt("imagery_presets")
                .max_height(130.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (index, preset) in presets.iter().enumerate() {
                        let response = ui.add(
                            egui::Button::new(preset.label())
                                .min_size(egui::vec2(380.0, 0.0)),
                        );
                        if response.clicked() {
                            apply = Some(index);
                        }
                    }
                });
            ui.separator();
            crate::ui::rtl::horizontal(ui, |ui| {
                for kind in [
                    crate::layers::ImageryKind::Slippy,
                    crate::layers::ImageryKind::Wms,
                    crate::layers::ImageryKind::Template,
                ] {
                    ui.selectable_value(
                        &mut app.layers.imagery_kind,
                        kind,
                        tr.t(kind.label()),
                    );
                }
            });
            ui.add_space(4.0);
            match app.layers.imagery_kind {
                crate::layers::ImageryKind::Slippy => {
                    ui.label(tr.t("Slippy tile URL template ({z}, {x} and {y}, optional {s}):"));
                    let response = ui.add(
                        TextEdit::singleline(&mut app.layers.imagery_url)
                            .desired_width(380.0)
                            .hint_text(tr.t("https://tile.openstreetmap.org/{z}/{x}/{y}.png")),
                    );
                    if response.changed() {
                        app.layers.imagery_name.clear();
                    }
                }
                crate::layers::ImageryKind::Template => {
                    ui.label(tr.t(
                        "Template URL with {bbox} or {minx}/{miny}/{maxx}/{maxy} \
                         (also {width}, {height}, {proj} and {srs}):",
                    ));
                    let response = ui.add(
                        TextEdit::singleline(&mut app.layers.imagery_url)
                            .desired_width(380.0)
                            .hint_text(
                                "https://server.test/wms?BBOX={bbox}&WIDTH={width}&HEIGHT={height}",
                            ),
                    );
                    if response.changed() {
                        app.layers.imagery_name.clear();
                    }
                }
                crate::layers::ImageryKind::Wms => {
                    egui::Grid::new("imagery_wms_fields")
                        .num_columns(2)
                        .spacing([8.0, 4.0])
                        .show(ui, |ui| {
                            ui.label(tr.t("Base URL"));
                            if ui
                                .add(
                                    TextEdit::singleline(&mut app.layers.imagery_url)
                                        .desired_width(320.0)
                                        .hint_text("https://server.test/geoserver/wms"),
                                )
                                .changed()
                            {
                                app.layers.imagery_name.clear();
                            }
                            ui.end_row();

                            ui.label(tr.t("Layers"));
                            ui.add(
                                TextEdit::singleline(&mut app.layers.imagery_wms_layers)
                                    .desired_width(320.0)
                                    .hint_text("ortho:photo"),
                            );
                            ui.end_row();

                            ui.label(tr.t("Styles"));
                            ui.add(
                                TextEdit::singleline(&mut app.layers.imagery_wms_styles)
                                    .desired_width(320.0)
                                    .hint_text(tr.t("empty for the default")),
                            );
                            ui.end_row();

                            ui.label(tr.t("Format"));
                            ui.add(
                                TextEdit::singleline(&mut app.layers.imagery_wms_format)
                                    .desired_width(320.0)
                                    .hint_text("image/png"),
                            );
                            ui.end_row();

                            ui.label(tr.t("Version"));
                            ui.add(
                                TextEdit::singleline(&mut app.layers.imagery_wms_version)
                                    .desired_width(320.0)
                                    .hint_text("1.1.1 or 1.3.0"),
                            );
                            ui.end_row();

                            ui.label(tr.t("CRS"));
                            ui.add(
                                TextEdit::singleline(&mut app.layers.imagery_wms_crs)
                                    .desired_width(320.0)
                                    .hint_text("EPSG:3857 or EPSG:4326"),
                            );
                            ui.end_row();

                            ui.label(tr.t("Transparent"));
                            ui.checkbox(&mut app.layers.imagery_wms_transparent, "");
                            ui.end_row();
                        });
                }
            }
            let preview = app.layers.imagery_source_preview();
            if let Err(error) = &preview {
                ui.add_space(2.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.add_space(4.0);
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui
                    .add_enabled(preview.is_ok(), egui::Button::new(tr.t("Add")))
                    .clicked()
                {
                    add = true;
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    app.layers.imagery_dialog = false;
                }
            });
            if !app.layers.imagery_warnings.is_empty() {
                ui.collapsing(tr.t("Imagery file warnings"), |ui| {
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
    if let Some(index) = apply
        && let Some(preset) = presets.get(index)
    {
        app.layers.apply_imagery_preset(preset);
        app.layers.error = None;
    }
    if add {
        app.add_imagery_layer();
    }
}

fn gpx_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.layers.gpx_dialog {
        return;
    }
    let mut open = true;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "import_gpx",
        tr.t("Import GPX"),
        egui::vec2(420.0, 180.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            ui.label(tr.t("Path to a GPX file:"));
            let path = if app.layers.gpx_path.is_empty() {
                tr.t("/path/to/track.gpx").to_owned()
            } else {
                app.layers.gpx_path.clone()
            };
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.label(RichText::new(path).weak());
                if ui.button(tr.t("Browse…")).clicked() {
                    app.pick_gpx_file();
                }
            });
            crate::ui::rtl::horizontal(ui, |ui| {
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
