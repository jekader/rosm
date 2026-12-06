//! The eframe application: layer panel, map canvas and status bar.

use crate::map::{MapView, data_bounds};
use crate::osm::{DataSet, parse_file};
use std::io;
use std::path::Path;

/// The whole GUI state. Everything except [`RosmApp::show`] is window-free.
pub struct RosmApp {
    pub data: DataSet,
    pub map: MapView,
    /// Last cursor position over the map, in degrees.
    pub cursor: Option<(f64, f64)>,
    /// File the data came from, shown in the layer panel.
    pub source: Option<String>,
    needs_fit: bool,
}

impl RosmApp {
    pub fn new(data: DataSet) -> Self {
        Self {
            data,
            map: MapView::default(),
            cursor: None,
            source: None,
            needs_fit: true,
        }
    }

    /// Reads an OSM XML file and prepares an app for it.
    pub fn open(path: &Path) -> io::Result<Self> {
        let data = parse_file(path)?;
        let mut app = Self::new(data);
        app.source = Some(path.display().to_string());
        Ok(app)
    }

    /// Draws one frame into the root UI: layer panel, status bar, map canvas.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("layers")
            .resizable(false)
            .default_size(170.0)
            .show(ui, |ui| {
                ui.add_space(4.0);
                ui.heading("Layers");
                ui.separator();
                ui.checkbox(
                    &mut self.map.show_nodes,
                    format!("Nodes  ({})", self.data.nodes.len()),
                );
                ui.checkbox(
                    &mut self.map.show_ways,
                    format!("Ways  ({})", self.data.ways.len()),
                );
                ui.separator();
                if ui.button("Fit to data").clicked() {
                    self.needs_fit = true;
                }
                if let Some(source) = &self.source {
                    ui.separator();
                    ui.label(source);
                }
            });

        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(format!(
                    "{} nodes  {} ways  {} relations",
                    self.data.nodes.len(),
                    self.data.ways.len(),
                    self.data.relations.len()
                ));
                ui.separator();
                let cursor = match self.cursor {
                    Some((lat, lon)) => format!("{lat:.6}, {lon:.6}"),
                    None => "–".to_owned(),
                };
                ui.label(format!("cursor {cursor}"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!("zoom {:.0} px/°", self.map.zoom));
                });
            });
        });

        egui::CentralPanel::no_frame().show(ui, |ui| {
            let rect = ui.max_rect();
            if rect.width() < 1.0 || rect.height() < 1.0 {
                return;
            }
            if self.needs_fit {
                if let Some((min_lat, min_lon, max_lat, max_lon)) = data_bounds(&self.data) {
                    self.map
                        .fit_bounds(rect, min_lat, min_lon, max_lat, max_lon);
                }
                self.needs_fit = false;
            }

            let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
            let painter = ui.painter().with_clip_rect(rect);
            self.map.paint(&painter, rect, &self.data);

            if response.dragged() {
                self.map.pan(response.drag_delta());
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }

            if let Some(pos) = response.hover_pos() {
                self.cursor = Some(self.map.lat_lon_at(rect, pos));
                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll != 0.0 {
                    self.map
                        .zoom_at(rect, pos, (f64::from(scroll) * 0.002).exp());
                }
            } else {
                self.cursor = None;
            }
        });
    }
}

impl eframe::App for RosmApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}
