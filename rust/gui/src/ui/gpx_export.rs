//! File → Export GPX…: choose the source layer and the destination file.

use crate::app::RosmApp;
use crate::gpx_export::GpxExportSource;
use crate::layers::Layer;

/// The source name shown in the combo box.
fn source_label(app: &RosmApp, source: GpxExportSource) -> String {
    let tr = app.shell.language;
    match source {
        GpxExportSource::ActiveDataLayer => format!(
            "{}: {}",
            tr.t("Active data layer"),
            app.active_layer_name()
        ),
        GpxExportSource::GpxLayer(index) => app
            .layers
            .items
            .get(index)
            .map(|layer| format!("GPX: {}", layer.name()))
            .unwrap_or_else(|| tr.t("GPX layer").to_owned()),
    }
}

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.gpx_export.open {
        return;
    }
    let tr = app.shell.language;
    let ctx = ui.ctx().clone();
    let mut open = true;
    crate::ui::windows::window(
        app,
        &ctx,
        "gpx_export",
        tr.t("Export GPX"),
        egui::vec2(560.0, 240.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(&ctx, |ui| {
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.label(tr.t("Source"));
            let active_label = format!(
                "{}: {}",
                tr.t("Active data layer"),
                app.active_layer_name()
            );
            egui::ComboBox::from_id_salt("gpx_export_source")
                .selected_text(source_label(app, app.gpx_export.source))
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut app.gpx_export.source,
                        GpxExportSource::ActiveDataLayer,
                        active_label,
                    );
                    for (index, layer) in app.layers.items.iter().enumerate() {
                        if let Layer::Gpx(gpx) = layer {
                            ui.selectable_value(
                                &mut app.gpx_export.source,
                                GpxExportSource::GpxLayer(index),
                                format!("GPX: {}", gpx.name),
                            );
                        }
                    }
                });
        });
        // A GPX layer removed while the dialog was open falls back to the data.
        if let GpxExportSource::GpxLayer(index) = app.gpx_export.source
            && !matches!(app.layers.items.get(index), Some(Layer::Gpx(_)))
        {
            app.gpx_export.source = GpxExportSource::ActiveDataLayer;
        }
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.label(tr.t("File"));
            ui.add(
                egui::TextEdit::singleline(&mut app.gpx_export.path)
                    .desired_width(f32::INFINITY),
            );
        });
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui.button(tr.t("Browse…")).clicked() {
                app.pick_gpx_export_file();
            }
            if ui.button(tr.t("Export")).clicked()
                && let Err(error) = app.export_gpx()
            {
                app.gpx_export.error = Some(error);
            }
            if ui.button(tr.t("Cancel")).clicked() {
                app.gpx_export.open = false;
            }
        });
        if let Some(error) = &app.gpx_export.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let summary = match app.gpx_export.source {
            GpxExportSource::ActiveDataLayer => tr.tf(
                "{0} node(s) as waypoints, {1} way(s) as tracks",
                &[&app.editor.data.nodes.len(), &app.editor.data.ways.len()],
            ),
            GpxExportSource::GpxLayer(index) => match app.layers.items.get(index) {
                Some(Layer::Gpx(layer)) => tr.tf(
                    "{0} track(s), {1} waypoint(s), written unchanged",
                    &[&layer.gpx.tracks.len(), &layer.gpx.waypoints.len()],
                ),
                _ => String::new(),
            },
        };
        ui.label(egui::RichText::new(summary).weak());
    });
    if !open {
        app.gpx_export.open = false;
    }
}
