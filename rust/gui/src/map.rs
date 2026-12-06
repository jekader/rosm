//! Map viewport and painting, independent of any window.
//!
//! [`MapView`] is a plain value: centre, zoom, layer toggles (and, later, the
//! selection). Everything here can be exercised in a unit test with a bare
//! [`egui::Rect`]; only [`MapView::paint`] needs an egui painter, and egui itself
//! needs no window.

use egui::{Color32, Painter, Pos2, Rect, Stroke, Vec2};

use crate::osm::{DataSet, node_index};

/// The map background.
pub const MAP_BACKGROUND: Color32 = Color32::from_rgb(24, 28, 36);
/// Way polylines.
pub const WAY_COLOR: Color32 = Color32::from_rgb(120, 190, 255);
/// Node dots.
pub const NODE_COLOR: Color32 = Color32::from_rgb(255, 190, 80);

/// Web-Mercator-style projection: longitude in degrees, latitude in Mercator
/// degrees. The map only needs a locally consistent projection, and this one
/// keeps shapes sane away from the equator while the inverse stays exact.
pub fn project(lat: f64, lon: f64) -> (f64, f64) {
    let lat = lat.clamp(-85.0, 85.0).to_radians();
    let y = (std::f64::consts::FRAC_PI_4 + lat / 2.0)
        .tan()
        .ln()
        .to_degrees();
    (lon, y)
}

/// Inverse of [`project`].
pub fn unproject(x: f64, y: f64) -> (f64, f64) {
    let lat = (2.0 * y.to_radians().exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees();
    (lat, x)
}

/// Bounding box of a data set in (min_lat, min_lon, max_lat, max_lon) order.
pub fn data_bounds(data: &DataSet) -> Option<(f64, f64, f64, f64)> {
    let mut iter = data.nodes.iter();
    let first = iter.next()?;
    let (mut min_lat, mut min_lon, mut max_lat, mut max_lon) =
        (first.lat, first.lon, first.lat, first.lon);
    for node in iter {
        min_lat = min_lat.min(node.lat);
        min_lon = min_lon.min(node.lon);
        max_lat = max_lat.max(node.lat);
        max_lon = max_lon.max(node.lon);
    }
    Some((min_lat, min_lon, max_lat, max_lon))
}

/// Viewport state: where the map looks and how far in.
#[derive(Clone, Debug)]
pub struct MapView {
    pub center_lat: f64,
    pub center_lon: f64,
    /// Pixels per degree in the projected plane.
    pub zoom: f64,
    pub show_nodes: bool,
    pub show_ways: bool,
}

impl Default for MapView {
    fn default() -> Self {
        Self {
            center_lat: 0.0,
            center_lon: 0.0,
            zoom: 200.0,
            show_nodes: true,
            show_ways: true,
        }
    }
}

impl MapView {
    pub const MIN_ZOOM: f64 = 1e-3;
    pub const MAX_ZOOM: f64 = 1e9;

    /// Screen position of a geographic point inside `rect`.
    pub fn screen_pos(&self, rect: Rect, lat: f64, lon: f64) -> Pos2 {
        let (x, y) = project(lat, lon);
        let (cx, cy) = project(self.center_lat, self.center_lon);
        rect.center()
            + Vec2::new(
                ((x - cx) * self.zoom) as f32,
                (-(y - cy) * self.zoom) as f32,
            )
    }

    /// Geographic position under a screen point.
    pub fn lat_lon_at(&self, rect: Rect, pos: Pos2) -> (f64, f64) {
        let (cx, cy) = project(self.center_lat, self.center_lon);
        let dx = (pos.x - rect.center().x) as f64 / self.zoom;
        let dy = (pos.y - rect.center().y) as f64 / self.zoom;
        unproject(cx + dx, cy - dy)
    }

    /// Moves the map with a screen-space drag (the content follows the pointer).
    pub fn pan(&mut self, delta: Vec2) {
        let (cx, cy) = project(self.center_lat, self.center_lon);
        let (lat, lon) = unproject(
            cx - delta.x as f64 / self.zoom,
            cy + delta.y as f64 / self.zoom,
        );
        self.center_lat = lat;
        self.center_lon = lon;
    }

    /// Zooms by `factor` while keeping the point under `anchor` in place.
    pub fn zoom_at(&mut self, rect: Rect, anchor: Pos2, factor: f64) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let (lat, lon) = self.lat_lon_at(rect, anchor);
        let (ax, ay) = project(lat, lon);
        self.zoom = (self.zoom * factor).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        // Put the anchor back under the cursor after the scale change.
        let dx = (anchor.x - rect.center().x) as f64 / self.zoom;
        let dy = (anchor.y - rect.center().y) as f64 / self.zoom;
        let (lat, lon) = unproject(ax - dx, ay + dy);
        self.center_lat = lat;
        self.center_lon = lon;
    }

    /// Frames a bounding box inside `rect` with a small margin.
    pub fn fit_bounds(
        &mut self,
        rect: Rect,
        min_lat: f64,
        min_lon: f64,
        max_lat: f64,
        max_lon: f64,
    ) {
        let (x0, y0) = project(min_lat, min_lon);
        let (x1, y1) = project(max_lat, max_lon);
        let (x0, x1) = (x0.min(x1), x0.max(x1));
        let (y0, y1) = (y0.min(y1), y0.max(y1));
        let span_x = (x1 - x0).max(1e-9);
        let span_y = (y1 - y0).max(1e-9);
        let zoom_x = f64::from(rect.width()) / span_x;
        let zoom_y = f64::from(rect.height()) / span_y;
        self.zoom = (zoom_x.min(zoom_y) * 0.9).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        let (lat, lon) = unproject((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        self.center_lat = lat;
        self.center_lon = lon;
    }

    /// Draws the background, ways and nodes into `rect`.
    pub fn paint(&self, painter: &Painter, rect: Rect, data: &DataSet) {
        painter.rect_filled(rect, 0.0, MAP_BACKGROUND);

        if self.show_ways {
            let index = node_index(data);
            let stroke = Stroke::new(1.5, WAY_COLOR);
            for way in &data.ways {
                let points: Vec<Pos2> = way
                    .nodes
                    .iter()
                    .filter_map(|id| index.get(id).map(|&i| &data.nodes[i]))
                    .map(|node| self.screen_pos(rect, node.lat, node.lon))
                    .collect();
                if points.len() >= 2 {
                    painter.add(egui::Shape::line(points, stroke));
                }
            }
        }

        if self.show_nodes {
            for node in &data.nodes {
                let pos = self.screen_pos(rect, node.lat, node.lon);
                if rect.contains(pos) {
                    painter.circle_filled(pos, 2.5, NODE_COLOR);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::parse_str;

    fn rect() -> Rect {
        Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(800.0, 600.0))
    }

    #[test]
    fn projection_round_trips() {
        for (lat, lon) in [(0.0, 0.0), (52.5, 13.4), (-33.9, 151.2), (60.0, -120.0)] {
            let (x, y) = project(lat, lon);
            let (lat2, lon2) = unproject(x, y);
            assert!((lat - lat2).abs() < 1e-9, "{lat} vs {lat2}");
            assert!((lon - lon2).abs() < 1e-9, "{lon} vs {lon2}");
        }
    }

    #[test]
    fn screen_round_trips() {
        let mut view = MapView::default();
        view.center_lat = 52.9;
        view.center_lon = 8.4;
        view.zoom = 10_000.0;
        let pos = view.screen_pos(rect(), 52.901, 8.406);
        let (lat, lon) = view.lat_lon_at(rect(), pos);
        assert!((lat - 52.901).abs() < 1e-9);
        assert!((lon - 8.406).abs() < 1e-9);
    }

    #[test]
    fn pan_moves_content_with_the_pointer() {
        let mut view = MapView::default();
        view.center_lat = 52.9;
        view.center_lon = 8.4;
        view.zoom = 10_000.0;
        let before = view.screen_pos(rect(), 52.9, 8.4);
        view.pan(Vec2::new(50.0, -25.0));
        let after = view.screen_pos(rect(), 52.9, 8.4);
        assert!((after.x - before.x - 50.0).abs() < 1e-3);
        assert!((after.y - before.y + 25.0).abs() < 1e-3);
    }

    #[test]
    fn zoom_keeps_the_anchor_fixed() {
        let mut view = MapView::default();
        view.center_lat = 52.9;
        view.center_lon = 8.4;
        view.zoom = 10_000.0;
        let anchor = Pos2::new(620.0, 180.0);
        let before = view.lat_lon_at(rect(), anchor);
        view.zoom_at(rect(), anchor, 2.5);
        let after = view.lat_lon_at(rect(), anchor);
        assert!((before.0 - after.0).abs() < 1e-9, "{before:?} vs {after:?}");
        assert!((before.1 - after.1).abs() < 1e-9, "{before:?} vs {after:?}");
        assert!((view.zoom - 25_000.0).abs() < 1e-6);
    }

    #[test]
    fn fit_bounds_contains_every_corner() {
        let data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'/>
              <node id='2' lat='52.91' lon='8.41'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
            </osm>"#,
        );
        let (min_lat, min_lon, max_lat, max_lon) = data_bounds(&data).unwrap();
        let r = rect();
        let mut view = MapView::default();
        view.fit_bounds(r, min_lat, min_lon, max_lat, max_lon);
        for node in &data.nodes {
            let pos = view.screen_pos(r, node.lat, node.lon);
            assert!(r.contains(pos), "{pos:?} escaped {r:?}");
        }
    }

    #[test]
    fn zoom_is_clamped() {
        let mut view = MapView::default();
        view.zoom = MapView::MAX_ZOOM;
        view.zoom_at(rect(), rect().center(), 10.0);
        assert_eq!(view.zoom, MapView::MAX_ZOOM);
        view.zoom = MapView::MIN_ZOOM;
        view.zoom_at(rect(), rect().center(), 0.1);
        assert_eq!(view.zoom, MapView::MIN_ZOOM);
    }
}
