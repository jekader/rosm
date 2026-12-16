//! The overview minimap (JOSM's `MinimapDialog`).
//!
//! A small window shows the whole document (or the union of the document and
//! the current view, when the view is outside the data) with the current
//! viewport drawn as a rectangle. Clicking or dragging in the minimap centres
//! the map there.
//!
//! The projection and click maths are plain data ([`Overview`]), so the window
//! has unit tests without a real frame.

use egui::{Color32, Pos2, Rect, Sense, Stroke, Vec2};

use crate::app::RosmApp;
use crate::map::{MAP_BACKGROUND, project, unproject};

/// The geographic region shown by a minimap, in degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Overview {
    pub min_lat: f64,
    pub min_lon: f64,
    pub max_lat: f64,
    pub max_lon: f64,
}

impl Overview {
    /// The union of the document and view bounds, padded so the edge of the
    /// data is not flush with the minimap border. A missing document bounds
    /// falls back to the view and vice versa.
    pub fn around(
        data: Option<(f64, f64, f64, f64)>,
        view: Option<(f64, f64, f64, f64)>,
    ) -> Option<Self> {
        let (min_lat, min_lon, max_lat, max_lon) = match (data, view) {
            (Some(data), Some(view)) => (
                data.0.min(view.0),
                data.1.min(view.1),
                data.2.max(view.2),
                data.3.max(view.3),
            ),
            (Some(data), None) => data,
            (None, Some(view)) => view,
            (None, None) => return None,
        };
        let span_lat = (max_lat - min_lat).max(1e-6);
        let span_lon = (max_lon - min_lon).max(1e-6);
        let pad = (span_lat.max(span_lon) * 0.08).max(1e-4);
        Some(Self {
            min_lat: (min_lat - pad).clamp(-89.0, 89.0),
            min_lon: (min_lon - pad).clamp(-180.0, 180.0),
            max_lat: (max_lat + pad).clamp(-89.0, 89.0),
            max_lon: (max_lon + pad).clamp(-180.0, 180.0),
        })
    }

    /// The minimap position of a geographic point. The vertical axis is the
    /// Web Mercator y so shapes keep their proportions.
    pub fn screen(&self, rect: Rect, lat: f64, lon: f64) -> Pos2 {
        let (x0, y0) = project(self.min_lat, self.min_lon);
        let (x1, y1) = project(self.max_lat, self.max_lon);
        let (x, y) = project(lat, lon);
        let span_x = (x1 - x0).max(1e-12);
        let span_y = (y1 - y0).max(1e-12);
        let fx = (x - x0) / span_x;
        let fy = (y - y0) / span_y;
        Pos2::new(
            rect.left() + fx as f32 * rect.width(),
            rect.bottom() - fy as f32 * rect.height(),
        )
    }

    /// The geographic point under a minimap position, the inverse of
    /// [`Overview::screen`].
    pub fn lat_lon(&self, rect: Rect, pos: Pos2) -> (f64, f64) {
        let (x0, y0) = project(self.min_lat, self.min_lon);
        let (x1, y1) = project(self.max_lat, self.max_lon);
        let fx = f64::from((pos.x - rect.left()) / rect.width().max(1.0));
        let fy = f64::from((rect.bottom() - pos.y) / rect.height().max(1.0));
        unproject(
            x0 + fx * (x1 - x0),
            y0 + fy * (y1 - y0),
        )
    }

    /// The minimap rectangle covered by a geographic bounding box.
    pub fn rect(&self, rect: Rect, bounds: (f64, f64, f64, f64)) -> Rect {
        Rect::from_two_pos(
            self.screen(rect, bounds.0, bounds.1),
            self.screen(rect, bounds.2, bounds.3),
        )
    }
}

/// Draws the minimap window when it is open.
pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.shell.minimap_open {
        return;
    }
    let mut open = true;
    let mut move_to: Option<(f64, f64)> = None;
    let scale = app.shell.chrome_scale();
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "minimap",
        tr.t("Minimap"),
        Vec2::new(280.0, 230.0),
    )
    .open(&mut open)
    .show(ui.ctx(), |ui| {
        let size = Vec2::new(
            ui.available_width().max(160.0),
            // A scroll area reports an unbounded height; keep the map bounded.
            (ui.available_height().min(400.0) - 18.0).max(120.0),
        );
            let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
            if !ui.is_rect_visible(rect) {
                return;
            }
            let painter = ui.painter().with_clip_rect(rect);
            painter.rect_filled(rect, 3.0, MAP_BACKGROUND);
            let view = app.view_bounds().map(|bounds| {
                (bounds.min_lat, bounds.min_lon, bounds.max_lat, bounds.max_lon)
            });
            let Some(overview) = Overview::around(crate::map::data_bounds(app.data()), view)
            else {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "No data",
                    egui::FontId::proportional(13.0 * scale),
                    ui.visuals().weak_text_color(),
                );
                return;
            };

            let way_color = Color32::from_rgb(110, 160, 210);
            for way in app.data().ways.values().filter(|way| !way.deleted).take(6000) {
                let points: Vec<Pos2> = way
                    .nodes
                    .iter()
                    .filter_map(|id| app.data().node(*id))
                    .filter(|node| !node.deleted)
                    .map(|node| overview.screen(rect, node.lat, node.lon))
                    .collect();
                if points.len() >= 2 {
                    painter.add(egui::Shape::line(points, Stroke::new(1.0, way_color)));
                }
            }
            if app.data().nodes.len() <= 4000 {
                for node in app.data().nodes.values().filter(|node| !node.deleted) {
                    let pos = overview.screen(rect, node.lat, node.lon);
                    painter.circle_filled(pos, 1.0, Color32::from_rgb(220, 180, 100));
                }
            }
            if let Some(view) = view {
                let view_rect = overview.rect(rect, view);
                painter.rect_stroke(
                    view_rect,
                    1.0,
                    Stroke::new(1.5, Color32::from_rgb(255, 150, 64)),
                    egui::StrokeKind::Middle,
                );
            }
            painter.rect_stroke(
                rect,
                3.0,
                Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
                egui::StrokeKind::Middle,
            );
            if response.clicked() || response.dragged() {
                if let Some(pos) = response.interact_pointer_pos() {
                    move_to = Some(overview.lat_lon(rect, pos));
                }
            }
            painter.text(
                rect.left_bottom() + Vec2::new(5.0, -4.0),
                egui::Align2::LEFT_BOTTOM,
                format!(
                    "{:.3}°, {:.3}°",
                    app.map.center_lat, app.map.center_lon
                ),
                egui::FontId::proportional(10.5 * scale),
                ui.visuals().weak_text_color(),
            );
        });
    if !open {
        app.shell.minimap_open = false;
    }
    if let Some((lat, lon)) = move_to {
        app.map.center_lat = lat.clamp(-89.0, 89.0);
        app.map.center_lon = lon.clamp(-180.0, 180.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect() -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0))
    }

    #[test]
    fn overview_covers_the_document_and_the_view() {
        let overview = Overview::around(
            Some((52.90, 8.40, 52.92, 8.43)),
            Some((52.80, 8.20, 52.85, 8.25)),
        )
        .unwrap();
        assert!(overview.min_lat < 52.80);
        assert!(overview.min_lon < 8.20);
        assert!(overview.max_lat > 52.92);
        assert!(overview.max_lon > 8.43);
        assert!(Overview::around(None, None).is_none());
    }

    #[test]
    fn screen_and_lat_lon_round_trip() {
        let overview = Overview {
            min_lat: 52.0,
            min_lon: 8.0,
            max_lat: 53.0,
            max_lon: 9.0,
        };
        let rect = rect();
        let center = overview.screen(rect, 52.5, 8.5);
        assert!((center.x - 100.0).abs() < 1.0);
        assert!((center.y - 50.0).abs() < 2.0);
        let (lat, lon) = overview.lat_lon(rect, center);
        assert!((lat - 52.5).abs() < 1e-6);
        assert!((lon - 8.5).abs() < 1e-6);
        let bounds = overview.rect(rect, (52.2, 8.2, 52.8, 8.8));
        assert!(bounds.min.x >= 0.0 && bounds.max.x <= 200.0);
        assert!(bounds.min.y >= 0.0 && bounds.max.y <= 100.0);
    }
}
