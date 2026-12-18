//! The GPX layer panel and the elevation profile window.

use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke};

use crate::app::RosmApp;
use crate::gpx::{format_value, GpxColorMode, ValueRange};
use crate::layers::Layer;

/// What a GPX panel button asked for, applied after the layer borrow ends.
enum Action {
    Select(usize),
    Reverse(usize),
    DeleteTrack(usize),
    MergeIntoPrevious(usize),
    Split { segment: usize, point: usize },
    DeleteRange { segment: usize, start: usize, end: usize },
    Thin(f64),
    Undo,
    Redo,
}

/// The GPX part of the layer info window: track rows with their statistics,
/// the colour mode and legend, the profile toggle and the track edits.
pub fn layer_info(app: &mut RosmApp, ui: &mut egui::Ui, index: usize) {
    let tr = app.shell.language;
    let Some(Layer::Gpx(layer)) = app.layers.items.get(index) else {
        return;
    };
    let total_length: f64 = layer
        .gpx
        .tracks
        .iter()
        .map(|track| track.stats().length)
        .sum();
    ui.label(format!("{}: {}", tr.t("Tracks"), layer.gpx.tracks.len()));
    ui.label(format!(
        "{}: {:.2} km",
        tr.t("Total line length"),
        total_length / 1000.0
    ));
    ui.label(format!(
        "{}: {} · {}: {}",
        tr.t("Routes"),
        layer.gpx.routes.len(),
        tr.t("Waypoints"),
        layer.gpx.waypoints.len()
    ));

    ui.separator();
    let current_mode = layer.color_mode;
    let mut mode = current_mode;
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(tr.t("Colour"));
        egui::ComboBox::from_id_salt(("gpx-colour", index))
            .selected_text(tr.t(mode.label()))
            .show_ui(ui, |ui| {
                for option in GpxColorMode::ALL {
                    ui.selectable_value(&mut mode, option, tr.t(option.label()));
                }
            });
    });
    let color_action = (mode != current_mode).then_some(mode);
    if current_mode.is_gradient() {
        let range = crate::gpx::value_range(&layer.gpx, current_mode);
        legend(ui, current_mode, range);
    }
    let mut profile_open = layer.profile_open;
    let profile_action = ui
        .checkbox(&mut profile_open, tr.t("Show elevation profile"))
        .changed()
        .then_some(profile_open);

    ui.separator();
    let mut action = None;
    let track_count = layer.gpx.tracks.len();
    let selected = layer.selected_track;
    for (track_index, track) in layer.gpx.tracks.iter().enumerate() {
        let stats = track.stats();
        let name = track
            .name
            .clone()
            .unwrap_or_else(|| format!("{} {}", tr.t("Track"), track_index + 1));
        let title = format!(
            "{name}  ·  {:.2} km  ·  {} pts",
            stats.length / 1000.0,
            stats.points
        );
        if ui
            .add(
                egui::Button::new(RichText::new(title).strong())
                    .selected(track_index == selected)
                    .frame(false),
            )
            .clicked()
        {
            action = Some(Action::Select(track_index));
        }
        let duration = stats
            .duration
            .map(format_duration)
            .unwrap_or_else(|| "–".to_owned());
        let speed = |value: Option<f64>| {
            value.map_or_else(|| "–".to_owned(), |speed| format!("{:.1} km/h", speed * 3.6))
        };
        let elevation = match (stats.min_elevation, stats.max_elevation) {
            (Some(min), Some(max)) => format!("{min:.0}–{max:.0} m"),
            _ => "–".to_owned(),
        };
        ui.label(
            RichText::new(format!(
                "{} {duration} · {} {} · {} {} / {} {} · +{:.0} m -{:.0} m · {}",
                tr.t("Time"),
                tr.t("Moving"),
                format_duration(stats.moving_time),
                tr.t("Avg"),
                speed(stats.avg_speed),
                tr.t("Max"),
                speed(stats.max_speed),
                stats.elevation_gain,
                stats.elevation_loss,
                elevation,
            ))
            .weak()
            .size(11.0),
        );
        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
            if ui.small_button(tr.t("Reverse")).clicked() {
                action = Some(Action::Reverse(track_index));
            }
            if ui
                .add_enabled(
                    track_index > 0,
                    egui::Button::new(tr.t("Merge into previous")).small(),
                )
                .clicked()
            {
                action = Some(Action::MergeIntoPrevious(track_index));
            }
            if ui.small_button(tr.t("Delete track")).clicked() {
                action = Some(Action::DeleteTrack(track_index));
            }
        });
        if track_index != selected {
            ui.separator();
            continue;
        }
        ui.separator();
    }
    if track_count == 0 {
        ui.label(RichText::new(tr.t("No tracks left")).weak());
    }

    // Split, delete range and thin act on the selected track.
    let selected_track = layer.gpx.tracks.get(selected);
    if let Some(track) = selected_track {
        let segment_count = track.segments.len();
        let mut segment: usize = ui
            .data_mut(|data| *data.get_temp_mut_or(egui::Id::unique(("gpx-split-seg", index)), 0));
        let mut point: usize = ui
            .data_mut(|data| *data.get_temp_mut_or(egui::Id::unique(("gpx-split-pt", index)), 0));
        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
            ui.label(tr.t("Split at"));
            ui.add(egui::DragValue::new(&mut segment).range(0..=segment_count.saturating_sub(1)));
            ui.add(egui::DragValue::new(&mut point).range(0..=usize::MAX));
            if ui.button(tr.t("Split")).clicked() {
                action = Some(Action::Split { segment, point });
            }
        });
        ui.data_mut(|data| {
            data.insert_temp(egui::Id::unique(("gpx-split-seg", index)), segment);
            data.insert_temp(egui::Id::unique(("gpx-split-pt", index)), point);
        });

        let mut start: usize = ui
            .data_mut(|data| *data.get_temp_mut_or(egui::Id::unique(("gpx-range-a", index)), 0));
        let mut end: usize = ui
            .data_mut(|data| *data.get_temp_mut_or(egui::Id::unique(("gpx-range-b", index)), 0));
        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
            ui.label(tr.t("Delete points"));
            ui.add(egui::DragValue::new(&mut segment).range(0..=segment_count.saturating_sub(1)));
            ui.add(egui::DragValue::new(&mut start).range(0..=usize::MAX));
            ui.add(egui::DragValue::new(&mut end).range(0..=usize::MAX));
            if ui.button(tr.t("Delete")).clicked() {
                action = Some(Action::DeleteRange {
                    segment,
                    start,
                    end,
                });
            }
        });
        ui.data_mut(|data| {
            data.insert_temp(egui::Id::unique(("gpx-range-a", index)), start);
            data.insert_temp(egui::Id::unique(("gpx-range-b", index)), end);
        });

        let mut thin: f64 = ui
            .data_mut(|data| *data.get_temp_mut_or(egui::Id::unique(("gpx-thin", index)), 10.0));
        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
            ui.label(tr.t("Thin"));
            ui.add(egui::DragValue::new(&mut thin).range(0.1..=10_000.0).suffix(" m"));
            if ui.button(tr.t("Thin track")).clicked() {
                action = Some(Action::Thin(thin));
            }
        });
        ui.data_mut(|data| data.insert_temp(egui::Id::unique(("gpx-thin", index)), thin));
    }

    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        if ui
            .add_enabled(!layer.undo.is_empty(), egui::Button::new(tr.t("Undo GPX edit")))
            .clicked()
        {
            action = Some(Action::Undo);
        }
        if ui
            .add_enabled(!layer.redo.is_empty(), egui::Button::new(tr.t("Redo GPX edit")))
            .clicked()
        {
            action = Some(Action::Redo);
        }
    });

    ui.separator();
    let Some(Layer::Gpx(layer)) = app.layers.items.get_mut(index) else {
        return;
    };
    if let Some(mode) = color_action {
        layer.color_mode = mode;
    }
    if let Some(open) = profile_action {
        layer.profile_open = open;
    }
    let Some(action) = action else {
        return;
    };
    let mut status = None;
    match action {
        Action::Select(track) => layer.select_track(track),
        Action::Reverse(track) => {
            if layer.reverse_track(track) {
                status = Some("Reversed the track".to_owned());
            }
        }
        Action::DeleteTrack(track) => {
            if layer.delete_track(track) {
                status = Some("Deleted the track".to_owned());
            }
        }
        Action::MergeIntoPrevious(track) => {
            if layer.merge_tracks(track - 1, track) {
                status = Some("Merged the tracks".to_owned());
            }
        }
        Action::Split { segment, point } => {
            if layer.split_track(layer.selected_track, segment, point) {
                status = Some("Split the track".to_owned());
            }
        }
        Action::DeleteRange {
            segment,
            start,
            end,
        } => {
            let removed = layer.delete_points(layer.selected_track, segment, start..end);
            if removed > 0 {
                status = Some(format!("Deleted {removed} point(s)"));
            }
        }
        Action::Thin(distance) => {
            let removed = layer.thin_track(layer.selected_track, distance);
            if removed > 0 {
                status = Some(format!("Removed {removed} point(s)"));
            }
        }
        Action::Undo => {
            if layer.undo_edit() {
                status = Some("Undid the GPX edit".to_owned());
            }
        }
        Action::Redo => {
            if layer.redo_edit() {
                status = Some("Redid the GPX edit".to_owned());
            }
        }
    }
    if let Some(status) = status {
        app.shell.set_status(status);
    }
}

/// A `HH:MM:SS` duration.
pub fn format_duration(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let (hours, rest) = (seconds / 3600, seconds % 3600);
    if hours > 0 {
        format!("{hours}:{:02}:{:02}", rest / 60, rest % 60)
    } else {
        format!("{}:{:02}", rest / 60, rest % 60)
    }
}

/// The colour legend: a gradient strip with the range ends labelled.
fn legend(ui: &mut egui::Ui, mode: GpxColorMode, range: Option<ValueRange>) {
    let Some(range) = range else {
        return;
    };
    // The strip plus a text row: the labels are painted under the strip, so
    // the allocation has to cover them or they overlap the next widget.
    let label_height = 13.0;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().min(240.0), 12.0 + label_height),
        Sense::hover(),
    );
    let strip = Rect::from_min_size(rect.min, egui::vec2(rect.width(), 12.0));
    let painter = ui.painter();
    let steps = 32;
    for step in 0..steps {
        let t0 = step as f32 / steps as f32;
        let t1 = (step + 1) as f32 / steps as f32;
        let x0 = strip.left() + strip.width() * t0;
        let x1 = strip.left() + strip.width() * t1;
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(x0, strip.top()), Pos2::new(x1, strip.bottom())),
            0.0,
            crate::gpx::gradient((t0 + t1) * 0.5),
        );
    }
    painter.text(
        Pos2::new(strip.left(), strip.bottom() + 2.0),
        Align2::LEFT_TOP,
        format_value(mode, range.min),
        FontId::proportional(10.0),
        ui.visuals().text_color(),
    );
    painter.text(
        Pos2::new(strip.right(), strip.bottom() + 2.0),
        Align2::RIGHT_TOP,
        format_value(mode, range.max),
        FontId::proportional(10.0),
        ui.visuals().text_color(),
    );
}

/// Every open elevation profile window.
pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let open: Vec<usize> = app
        .layers
        .items
        .iter()
        .enumerate()
        .filter_map(|(index, layer)| match layer {
            Layer::Gpx(layer) if layer.profile_open => Some(index),
            _ => None,
        })
        .collect();
    for index in open {
        profile_window(app, ui, index);
    }
}

fn profile_window(app: &mut RosmApp, ui: &mut egui::Ui, index: usize) {
    let tr = app.shell.language;
    let (name, mut open) = match app.layers.items.get(index) {
        Some(Layer::Gpx(layer)) => (layer.name.clone(), layer.profile_open),
        _ => return,
    };
    let window = crate::ui::windows::window_with_placement(
        app,
        ui.ctx(),
        &format!("gpx_profile_{index}"),
        format!("{}: {}", tr.t("Elevation profile"), name),
        egui::vec2(560.0, 230.0),
        crate::ui::windows::Placement::BottomLeft,
    );
    let Some(Layer::Gpx(layer)) = app.layers.items.get_mut(index) else {
        return;
    };
    window
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            if layer.profile.points.is_empty() {
                ui.label(RichText::new(tr.t("This track has no points")).weak());
                return;
            }
            let (rect, response) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), 150.0),
                Sense::click_and_drag(),
            );
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 2.0, Color32::from_gray(24));
            let (start, end) = layer.profile.visible_range();
            let span = (end - start).max(1e-9);
            let low = layer.profile.min_elevation;
            let high = layer.profile.max_elevation;
            let elevation_span = (high - low).max(1.0);
            let to_screen = |point: &crate::gpx::ProfilePoint| {
                let x = rect.left()
                    + rect.width() * (((point.distance - start) / span).clamp(0.0, 1.0) as f32);
                let y = rect.bottom()
                    - rect.height()
                        * (((point.elevation - low) / elevation_span).clamp(0.0, 1.0) as f32)
                        * 0.85
                    - rect.height() * 0.1;
                Pos2::new(x, y)
            };
            // A baseline and the strip of the selected track.
            painter.line_segment(
                [
                    Pos2::new(rect.left(), rect.bottom()),
                    Pos2::new(rect.right(), rect.bottom()),
                ],
                Stroke::new(1.0, Color32::from_gray(70)),
            );
            let line: Vec<Pos2> = {
                let in_range: Vec<&crate::gpx::ProfilePoint> = layer
                    .profile
                    .points
                    .iter()
                    .filter(|point| point.distance >= start && point.distance <= end)
                    .collect();
                let step = (in_range.len() / (rect.width() as usize * 2).max(2)).max(1);
                in_range.iter().step_by(step).map(|point| to_screen(point)).collect()
            };
            let fill = Color32::from_rgba_unmultiplied(90, 200, 255, 40);
            let mut fill_mesh = egui::Mesh::default();
            for pair in line.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                let base = fill_mesh.vertices.len() as u32;
                fill_mesh.colored_vertex(a, fill);
                fill_mesh.colored_vertex(b, fill);
                fill_mesh.colored_vertex(Pos2::new(b.x, rect.bottom()), fill);
                fill_mesh.colored_vertex(Pos2::new(a.x, rect.bottom()), fill);
                fill_mesh.add_triangle(base, base + 1, base + 2);
                fill_mesh.add_triangle(base, base + 2, base + 3);
            }
            painter.add(egui::Shape::mesh(fill_mesh));
            painter.add(egui::Shape::line(
                line,
                Stroke::new(1.5, Color32::from_rgb(90, 200, 255)),
            ));
            painter.text(
                Pos2::new(rect.left() + 4.0, rect.top() + 2.0),
                Align2::LEFT_TOP,
                format!("{high:.0} m"),
                FontId::proportional(10.0),
                Color32::from_gray(150),
            );
            painter.text(
                Pos2::new(rect.left() + 4.0, rect.bottom() - 2.0),
                Align2::LEFT_BOTTOM,
                format!("{low:.0} m"),
                FontId::proportional(10.0),
                Color32::from_gray(150),
            );

            // Wheel zooms around the cursor.
            if response.hovered() {
                let scroll = ui.input(|input| input.smooth_scroll_delta.y);
                if scroll != 0.0
                    && let Some(pointer) = response.hover_pos()
                {
                    let fraction = ((pointer.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                    let distance = start + f64::from(fraction) * span;
                    layer
                        .profile
                        .zoom_at(distance, (f64::from(scroll) * 0.002).exp());
                }
                if let Some(pointer) = response.hover_pos() {
                    let fraction = ((pointer.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                    let distance = start + f64::from(fraction) * span;
                    layer.profile.hover(distance);
                }
            } else {
                layer.profile.hovered = None;
            }
            if let Some(hovered) = layer.profile.hovered_point() {
                let pos = to_screen(&hovered);
                painter.line_segment(
                    [Pos2::new(pos.x, rect.top()), Pos2::new(pos.x, rect.bottom())],
                    Stroke::new(1.0, Color32::from_gray(120)),
                );
                painter.circle_filled(pos, 3.5, Color32::WHITE);
            }

            crate::ui::rtl::horizontal(ui, |ui| {
                let readout = layer.profile.hovered_point().map_or_else(
                    || tr.t("Hover the profile for distance, elevation and speed").to_owned(),
                    |point| {
                        format!(
                            "{:.2} km · {:.0} m · {}",
                            point.distance / 1000.0,
                            point.elevation,
                            point.speed.map_or_else(
                                || "–".to_owned(),
                                |speed| format!("{:.1} km/h", speed * 3.6)
                            )
                        )
                    },
                );
                ui.label(readout);
                if ui.button(tr.t("Reset zoom")).clicked() {
                    layer.profile.zoom = 1.0;
                    layer.profile.center = layer.profile.total_distance / 2.0;
                }
            });
            ui.label(
                RichText::new(tr.t("Wheel over the profile to zoom; the marker follows the hovered point on the map"))
                    .weak()
                    .size(10.5),
            );
        });
    layer.profile_open = open;
}
