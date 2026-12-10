//! Bottom status bar: active layer, cursor, scale bar, selection and mode hint.

use egui::{Margin, RichText};

use super::theme;
use crate::app::RosmApp;
use crate::osm::PrimitiveRef;
use crate::tools::Selection;

/// The bar is sized for about this many pixels.
pub const SCALE_BAR_TARGET_PX: f64 = 80.0;

/// A round distance (1/2/5 x 10^k metres) no longer than `target_px` and the
/// pixel length it covers at `metres_per_pixel`. Returns zeros for an invalid
/// scale so the caller can skip the bar.
pub fn nice_scale(metres_per_pixel: f64, target_px: f64) -> (f64, f64) {
    if !metres_per_pixel.is_finite()
        || metres_per_pixel <= 0.0
        || !target_px.is_finite()
        || target_px <= 0.0
    {
        return (0.0, 0.0);
    }
    let target = metres_per_pixel * target_px;
    let magnitude = 10f64.powf(target.log10().floor());
    let mut best = magnitude;
    for factor in [1.0, 2.0, 5.0, 10.0] {
        let candidate = factor * magnitude;
        if candidate <= target {
            best = candidate;
        }
    }
    (best, best / metres_per_pixel)
}

/// "500 m" or "2 km" for a round scale distance.
pub fn format_distance(metres: f64) -> String {
    if !metres.is_finite() || metres <= 0.0 {
        return String::new();
    }
    if metres >= 1000.0 {
        let km = metres / 1000.0;
        if (km - km.round()).abs() < 1e-9 {
            format!("{} km", km.round() as i64)
        } else {
            format!("{km:.1} km")
        }
    } else {
        format!("{} m", metres.round() as i64)
    }
}

/// Metres per screen pixel at a latitude, for the map's current zoom.
pub fn metres_per_pixel(zoom: f64, lat: f64) -> f64 {
    if !zoom.is_finite() || zoom <= 0.0 || !lat.is_finite() {
        return 0.0;
    }
    let metres_per_degree = 111_320.0 * lat.to_radians().cos().max(0.01);
    metres_per_degree / zoom
}

/// Draws a Google-Maps-style scale bar: a line with end ticks and the round
/// distance plus its pixel length.
fn scale_bar(ui: &mut egui::Ui, metres_per_pixel: f64) {
    let (distance, pixels) = nice_scale(metres_per_pixel, SCALE_BAR_TARGET_PX);
    if distance <= 0.0 {
        return;
    }
    let width = pixels as f32;
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width.max(20.0), 16.0),
        egui::Sense::hover(),
    );
    let painter = ui.painter();
    let color = ui.visuals().text_color();
    let stroke = egui::Stroke::new(1.0, color);
    let y = rect.bottom() - 3.0;
    let left = rect.left();
    let right = left + width;
    painter.line_segment([egui::pos2(left, y), egui::pos2(right, y)], stroke);
    painter.line_segment([egui::pos2(left, y - 4.0), egui::pos2(left, y)], stroke);
    painter.line_segment([egui::pos2(right, y - 4.0), egui::pos2(right, y)], stroke);
    painter.text(
        egui::pos2(left, rect.top()),
        egui::Align2::LEFT_TOP,
        format!("{} · {:.0} px", format_distance(distance), pixels),
        egui::FontId::proportional(10.0),
        color,
    );
    response.on_hover_text("Scale bar: distance and its length on screen");
}

/// Node, way and relation counts of a selection.
pub fn selection_counts(selection: &Selection) -> (usize, usize, usize) {
    let mut nodes = 0;
    let mut ways = 0;
    let mut relations = 0;
    for primitive in selection.items() {
        match primitive {
            PrimitiveRef::Node(_) => nodes += 1,
            PrimitiveRef::Way(_) => ways += 1,
            PrimitiveRef::Relation(_) => relations += 1,
        }
    }
    (nodes, ways, relations)
}

pub fn show(app: &mut RosmApp, ui: &mut egui::Ui) {
    egui::Panel::bottom("status_bar")
        .frame(
            egui::Frame::new()
                .fill(theme::status_bg(ui.visuals().dark_mode))
                .inner_margin(Margin::symmetric(8, 3)),
        )
        .show(ui, |ui| {
            let tr = app.shell.language;
            ui.horizontal(|ui| {
                let layer = app.active_layer_name();
                ui.label(RichText::new(layer).strong())
                    .on_hover_text(tr.t("Active data layer"));
                ui.separator();
                let (nodes, ways, relations) = app.live_counts();
                ui.label(format!("{nodes}n · {ways}w · {relations}r"))
                    .on_hover_text(tr.t("Nodes · ways · relations in the active layer"));
                let (snodes, sways, srelations) =
                    selection_counts(&app.shell.selection);
                if snodes + sways + srelations > 0 {
                    ui.separator();
                    ui.label(format!(
                        "sel {snodes}n · {sways}w · {srelations}r"
                    ))
                    .on_hover_text(tr.t("Selected nodes · ways · relations"));
                }
                ui.separator();
                match app.cursor {
                    Some((lat, lon)) => {
                        ui.monospace(format!("{lat:+.6}, {lon:+.6}"));
                    }
                    None => {
                        ui.label(RichText::new("cursor –").weak());
                    }
                }
                ui.separator();
                scale_bar(ui, metres_per_pixel(app.map.zoom, app.map.center_lat));
                ui.separator();
                ui.label(RichText::new(format!(
                    "{} · {}",
                    app.shell.tool.label(),
                    tr.t(app.shell.tool.short_hint())
                )));
                ui.separator();
                if app.dirty {
                    ui.label(RichText::new("●").strong())
                        .on_hover_text(tr.t("Unsaved changes"));
                }
                ui.add(
                    egui::Label::new(
                        RichText::new(&app.shell.status).color(ui.visuals().weak_text_color()),
                    )
                    .truncate(),
                );
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_counts_split_by_primitive_kind() {
        let mut selection = Selection::default();
        selection.set_many([
            PrimitiveRef::Node(1),
            PrimitiveRef::Node(2),
            PrimitiveRef::Way(10),
            PrimitiveRef::Relation(20),
        ]);
        assert_eq!(selection_counts(&selection), (2, 1, 1));
        assert_eq!(selection_counts(&Selection::default()), (0, 0, 0));
    }

    #[test]
    fn the_scale_bar_uses_round_distances_that_fit() {
        // At 1 m/px the target is 80 m: the largest 1/2/5 step is 50 m.
        assert_eq!(nice_scale(1.0, 80.0), (50.0, 50.0));
        // At 10 m/px: 500 m over 50 px.
        assert_eq!(nice_scale(10.0, 80.0), (500.0, 50.0));
        // At 0.1 m/px: 5 m over 50 px.
        assert_eq!(nice_scale(0.1, 80.0), (5.0, 50.0));
        assert_eq!(nice_scale(0.0, 80.0), (0.0, 0.0));
        assert_eq!(nice_scale(f64::NAN, 80.0), (0.0, 0.0));
        // The bar never exceeds the target and shrinks as the map zooms in.
        let mut previous = f64::INFINITY;
        for step in 0..40 {
            let metres_per_pixel = 100.0 / 1.5f64.powi(step);
            let (distance, pixels) = nice_scale(metres_per_pixel, 80.0);
            assert!(pixels <= 80.0 + 1e-9, "{pixels}");
            assert!(distance <= previous, "distance grew while zooming in");
            previous = distance;
        }
    }

    #[test]
    fn distances_read_in_metres_or_kilometres() {
        assert_eq!(format_distance(5.0), "5 m");
        assert_eq!(format_distance(500.0), "500 m");
        assert_eq!(format_distance(1000.0), "1 km");
        assert_eq!(format_distance(2500.0), "2.5 km");
        assert_eq!(format_distance(0.0), "");
        assert_eq!(format_distance(f64::NAN), "");
    }

    #[test]
    fn metres_per_pixel_shrinks_when_zooming_in() {
        let wide = metres_per_pixel(100.0, 47.0);
        let close = metres_per_pixel(400.0, 47.0);
        assert!(wide > close && close > 0.0);
        assert_eq!(metres_per_pixel(0.0, 47.0), 0.0);
        assert_eq!(metres_per_pixel(100.0, f64::NAN), 0.0);
    }
}
