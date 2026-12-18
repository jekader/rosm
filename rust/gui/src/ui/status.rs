//! Bottom status bar, modelled on JOSM's `MapStatus`.
//!
//! One row of compact boxes, in JOSM's order: latitude, longitude, compass
//! heading, turn angle, length of the segment being drawn, the object under
//! the pointer (or the selection), and finally the single-line help text that
//! fills the rest. The help text truncates with an ellipsis and keeps the
//! full string as its tooltip, so a long localized message can never wrap the
//! bar into a second row.
//!
//! The icons are JOSM's `resources/images/statusline` artwork (GPL-2.0+),
//! copied unchanged into `resources/images/statusline`.

use egui::{Margin, RichText, Sense};

use super::theme;
use crate::app::RosmApp;
use crate::osm::{PrimitiveRef, row_label};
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

/// Ground distance in metres between two lat/lon points (haversine).
pub fn ground_distance_m(from: (f64, f64), to: (f64, f64)) -> f64 {
    const EARTH_RADIUS: f64 = 6_378_137.0;
    let (lat1, lat2) = (from.0.to_radians(), to.0.to_radians());
    let dlat = lat2 - lat1;
    let dlon = (to.1 - from.1).to_radians();
    let h = (dlat * 0.5).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon * 0.5).sin().powi(2);
    2.0 * EARTH_RADIUS * h.sqrt().asin()
}

/// Compass bearing in degrees (0 = north, 90 = east) from one point to the
/// next.
pub fn bearing_degrees(from: (f64, f64), to: (f64, f64)) -> f64 {
    let lat1 = from.0.to_radians();
    let lat2 = to.0.to_radians();
    let dlon = (to.1 - from.1).to_radians();
    let y = dlon.sin() * lat2.cos();
    let x = lat1.cos() * lat2.sin() - lat1.sin() * lat2.cos() * dlon.cos();
    let degrees = y.atan2(x).to_degrees();
    (degrees + 360.0) % 360.0
}

/// The unsigned turn between two bearings, in degrees 0..=180.
pub fn turn_angle_degrees(previous: f64, current: f64) -> f64 {
    let difference = (current - previous).rem_euclid(360.0);
    if difference > 180.0 {
        360.0 - difference
    } else {
        difference
    }
}

/// The heading, angle and length of the segment being drawn: from the last
/// draft node to the pointer, plus the turn against the previous segment.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DraftReadout {
    pub heading: Option<f64>,
    pub angle: Option<f64>,
    pub length: Option<f64>,
}

impl DraftReadout {
    pub fn of(app: &RosmApp) -> Self {
        let Some((lat, lon)) = app.cursor else {
            return Self::default();
        };
        let Some(last_id) = app.draft.nodes.last().copied() else {
            return Self::default();
        };
        let Some(last) = app.data().node(last_id) else {
            return Self::default();
        };
        let previous = app
            .draft
            .nodes
            .len()
            .checked_sub(2)
            .and_then(|index| app.data().node(app.draft.nodes[index]));
        let heading = bearing_degrees((last.lat, last.lon), (lat, lon));
        let angle = previous.map(|previous| {
            let before = bearing_degrees((previous.lat, previous.lon), (last.lat, last.lon));
            turn_angle_degrees(before, heading)
        });
        Self {
            heading: Some(heading),
            angle,
            length: Some(ground_distance_m((last.lat, last.lon), (lat, lon))),
        }
    }
}

/// One status field: JOSM's `ImageLabel` is an icon plus a value in a sunken
/// box. The box has a fixed width so the row never jumps while the pointer
/// moves.
fn field(ui: &mut egui::Ui, icon: &str, value: &str, tooltip: &str, width: f32, height: f32) {
    let scale = height / 20.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let visuals = ui.visuals();
    ui.painter()
        .rect_filled(rect, 2.0 * scale, visuals.faint_bg_color);
    let icon_size = 14.0 * scale;
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 3.0 * scale + icon_size / 2.0, rect.center().y),
        egui::vec2(icon_size, icon_size),
    );
    match super::icons::load(icon) {
        Some(shape) => {
            crate::svg::paint(ui.painter(), &shape, icon_rect.center(), icon_size, 1.0);
        }
        None => {
            ui.painter().text(
                icon_rect.center(),
                egui::Align2::CENTER_CENTER,
                "?",
                egui::FontId::proportional(10.0 * scale),
                visuals.text_color(),
            );
        }
    }
    let text_rect = egui::Rect::from_min_max(
        egui::pos2(icon_rect.right() + 3.0 * scale, rect.top()),
        rect.right_bottom(),
    );
    let mut text_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(text_rect.shrink2(egui::vec2(2.0 * scale, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    text_ui.add(
        egui::Label::new(RichText::new(value).size(11.0 * scale))
            .truncate()
            .selectable(false),
    );
    response.on_hover_text(tooltip);
}

/// The object under the pointer, else the selection, as one short line.
fn object_line(app: &RosmApp) -> Option<String> {
    if let Some(primitive) = app.hovered_primitive {
        return Some(row_label(app.data(), primitive));
    }
    let (nodes, ways, relations) = selection_counts(&app.shell.selection);
    match nodes + ways + relations {
        0 => None,
        1 => {
            let primitive = *app.shell.selection.items().first()?;
            Some(row_label(app.data(), primitive))
        }
        _ => Some(format!(
            "{nodes}n · {ways}w · {relations}r {}",
            app.shell.language.t("selected")
        )),
    }
}

/// The single-line help text: the current status message, else the active
/// mode's hint.
fn help_line(app: &RosmApp) -> String {
    if !app.shell.status.is_empty() {
        return app.shell.status.clone();
    }
    let tr = app.shell.language;
    if let Some(active) = &app.plugin_mode {
        return format!("{} · {}", active.mode.name, tr.t("plugin map mode"));
    }
    format!(
        "{} · {}",
        app.shell.tool.label(tr),
        app.shell.tool.short_hint(tr)
    )
}

pub fn show(app: &mut RosmApp, ui: &mut egui::Ui) {
    egui::Panel::bottom("status_bar")
        .frame(
            egui::Frame::new()
                .fill(theme::status_bg(ui.visuals().dark_mode))
                .inner_margin(theme::scaled_margin(
                    app.shell.font_size,
                    Margin::symmetric(6, 2),
                )),
        )
        .show(ui, |ui| row(app, ui));
}

/// The row itself, without the bottom panel: one line of fields plus the
/// truncating help text. Split out so a headless test can lay it out at any
/// width, locale and font scale.
pub fn row(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let scale = app.shell.chrome_scale();
    let height = (ui.text_style_height(&egui::TextStyle::Body) + 4.0 * scale).max(18.0 * scale);
    let (lat, lon) = match app.cursor {
        Some((lat, lon)) => (format!("{lat:.6}"), format!("{lon:.6}")),
        None => ("–".to_owned(), "–".to_owned()),
    };
    let readout = DraftReadout::of(app);
    let heading = readout
        .heading
        .map(|value| format!("{value:.1}°"))
        .unwrap_or_else(|| "–".to_owned());
    let angle = readout
        .angle
        .map(|value| format!("{value:.1}°"))
        .unwrap_or_else(|| "–".to_owned());
    let length = readout
        .length
        .map(format_distance)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "–".to_owned());
    let object = object_line(app);
    let help = help_line(app);
    // Widths in points at the design scale; the help text takes what
    // is left and truncates, so the row can never wrap.
    let coordinate = 96.0 * scale;
    let small = 60.0 * scale;
    let distance = 74.0 * scale;
    let object_width = (180.0 * scale).min((ui.available_width() * 0.35).max(0.0));
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 4.0 * scale;
        field(
            ui,
            "statusline/lat",
            &lat,
            tr.t("The geographic latitude at the mouse pointer."),
            coordinate,
            height,
        );
        field(
            ui,
            "statusline/lon",
            &lon,
            tr.t("The geographic longitude at the mouse pointer."),
            coordinate,
            height,
        );
        field(
            ui,
            "statusline/heading",
            &heading,
            tr.t("The (compass) heading of the line segment being drawn."),
            small,
            height,
        );
        field(
            ui,
            "statusline/angle",
            &angle,
            tr.t("The angle between the previous and the current way segment."),
            small,
            height,
        );
        field(
            ui,
            "statusline/dist",
            &length,
            tr.t("The length of the new way segment being drawn."),
            distance,
            height,
        );
        field(
            ui,
            "statusline/name",
            object.as_deref().unwrap_or("–"),
            tr.t("The name of the object at the mouse pointer."),
            object_width,
            height,
        );
        let help_width = ui.available_width().max(0.0);
        if help_width > 1.0 {
            ui.add_sized(
                [help_width, height],
                egui::Label::new(RichText::new(&help).size(11.5 * scale))
                    .truncate()
                    .selectable(false),
            )
            .on_hover_text(&help);
        }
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

    #[test]
    fn bearings_are_compass_degrees() {
        // One degree of longitude at the equator is due east; one degree of
        // latitude is due north.
        assert!((bearing_degrees((0.0, 0.0), (0.0, 1.0)) - 90.0).abs() < 1e-9);
        assert!((bearing_degrees((0.0, 0.0), (1.0, 0.0)) - 0.0).abs() < 1e-9);
        assert!((bearing_degrees((0.0, 0.0), (-1.0, 0.0)) - 180.0).abs() < 1e-9);
        assert!((bearing_degrees((0.0, 0.0), (0.0, -1.0)) - 270.0).abs() < 1e-9);
    }

    #[test]
    fn turn_angles_are_unsigned_and_wrap() {
        assert_eq!(turn_angle_degrees(10.0, 40.0), 30.0);
        assert_eq!(turn_angle_degrees(350.0, 10.0), 20.0);
        assert_eq!(turn_angle_degrees(10.0, 350.0), 20.0);
        assert_eq!(turn_angle_degrees(90.0, 270.0), 180.0);
    }

    #[test]
    fn ground_distance_matches_a_known_span() {
        // One degree of latitude is about 111 km.
        let distance = ground_distance_m((0.0, 0.0), (1.0, 0.0));
        assert!((distance - 111_195.0).abs() < 500.0, "{distance}");
        assert_eq!(ground_distance_m((5.0, 6.0), (5.0, 6.0)), 0.0);
    }

    /// Lays the row out headlessly and returns the bounding box of every
    /// painted shape, in points.
    fn row_bounds(app: &mut RosmApp, width: f32, ppp: f32) -> egui::Rect {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(ppp);
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, 700.0),
        ));
        let mut output = ctx.run_ui(input, |ui| {
            crate::ui::theme::apply(ui.ctx(), app.shell.theme, app.shell.font_size);
            crate::bidi::set_current_direction(crate::bidi::base_direction(app.shell.language));
            ui.allocate_ui_with_layout(
                egui::vec2(width, 80.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| row(app, ui),
            );
        });
        output.textures_delta.clear();
        fn walk(shape: &egui::Shape, bounds: &mut egui::Rect) {
            match shape {
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        walk(shape, bounds);
                    }
                }
                egui::Shape::Text(text) => {
                    let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                    *bounds = bounds.union(rect);
                }
                other => *bounds = bounds.union(other.visual_bounding_rect()),
            }
        }
        let mut bounds = egui::Rect::NOTHING;
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut bounds);
        }
        bounds
    }

    #[test]
    fn the_draft_readout_reports_heading_angle_and_length() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
                 <node id='1' lat='0.0' lon='0.0'/>
                 <node id='2' lat='0.0' lon='0.001'/>
               </osm>"#,
        ));
        assert_eq!(DraftReadout::of(&app), DraftReadout::default(), "no cursor");
        app.cursor = Some((0.0, 0.001));
        app.draft.nodes = vec![1];
        let one = DraftReadout::of(&app);
        assert!((one.heading.unwrap() - 90.0).abs() < 0.1, "{one:?}");
        assert_eq!(one.angle, None, "one node has no previous segment");
        assert!(one.length.unwrap() > 100.0, "{one:?}");
        app.draft.nodes = vec![1, 2];
        app.cursor = Some((0.001, 0.001));
        let two = DraftReadout::of(&app);
        assert!(two.angle.unwrap() > 45.0, "{two:?}");
        assert!(two.length.unwrap() > 100.0, "{two:?}");
    }

    #[test]
    fn the_status_row_stays_one_line_at_every_width_locale_and_scale() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        app.cursor = Some((52.9002, 8.4001));
        app.shell.status = "A deliberately long help message that used to wrap the \
             status bar into a second row, especially in a non-English translation."
            .to_owned();
        for language in ["en", "de", "ru", "he", "ar", "zh_CN", "zh_TW", "ja"] {
            app.set_language(language);
            for size in [9.0, 14.5, 24.0] {
                app.shell.font_size = size;
                let scale = crate::ui::theme::ui_scale(size);
                let one_row = (size + 4.0 * scale).max(18.0 * scale) + 2.0;
                for width in [1024.0, 1280.0] {
                    for ppp in [1.0, 2.0] {
                        let bounds = row_bounds(&mut app, width, ppp);
                        assert!(
                            bounds.width() <= width + 1.0,
                            "{language} at {size} pt, {width}x, ppp {ppp}: \
                             the row is {:.1} wide",
                            bounds.width()
                        );
                        assert!(
                            bounds.height() <= one_row * 1.5,
                            "{language} at {size} pt, {width}x, ppp {ppp}: \
                             the row wrapped to {:.1} high",
                            bounds.height()
                        );
                    }
                }
            }
        }
    }
}
