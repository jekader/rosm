//! The central map canvas: MapView rendering plus pan, zoom, select and the
//! floating zoom controls.

use egui::{Button, Context, CornerRadius, Frame, Margin, Pos2, Rect};

use super::{Tool, theme};
use crate::app::RosmApp;

pub fn show(app: &mut RosmApp, ui: &mut egui::Ui) {
    egui::CentralPanel::no_frame().show(ui, |ui| {
        let rect = ui.max_rect();
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return;
        }
        app.fit_if_needed(rect);

        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        let painter = ui.painter().with_clip_rect(rect);
        app.map
            .paint(&painter, rect, &app.data, app.shell.selection);

        if response.dragged() {
            app.map.pan(response.drag_delta());
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }

        if let Some(pos) = response.hover_pos() {
            app.cursor = Some(app.map.lat_lon_at(rect, pos));
            let scroll = ui.input(|input| input.smooth_scroll_delta.y);
            if scroll != 0.0 {
                app.map
                    .zoom_at(rect, pos, (f64::from(scroll) * 0.002).exp());
            }
        } else {
            app.cursor = None;
        }

        if response.clicked() {
            if let Some(pos) = response.interact_pointer_pos() {
                handle_click(app, rect, pos);
            }
        }
        if response.double_clicked() {
            app.request_fit();
        }

        let ctx = ui.ctx().clone();
        overlay(app, &ctx, rect);
    });
}

fn handle_click(app: &mut RosmApp, rect: Rect, pos: Pos2) {
    if app.shell.tool != Tool::Select {
        app.shell.set_status(format!(
            "{} is coming in M1 - no edits are made yet",
            app.shell.tool.label()
        ));
        return;
    }
    let hit = app.map.hit_test(rect, pos, &app.data);
    app.shell.selection = hit;
    app.shell.set_status(match hit {
        Some(primitive) => format!("Selected {}", primitive.label()),
        None => "Selection cleared".to_owned(),
    });
}

/// Zoom in / out / fit buttons floating over the top-right of the canvas.
fn overlay(app: &mut RosmApp, ctx: &Context, rect: Rect) {
    egui::Area::new(egui::Id::unique("canvas_controls"))
        .fixed_pos(rect.right_top() + egui::vec2(-44.0, 10.0))
        .order(egui::Order::Foreground)
        .fade_in(false)
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::section_bg(true))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(4))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        let size = egui::vec2(28.0, 24.0);
                        if ui
                            .add_sized(size, Button::new("+"))
                            .on_hover_text("Zoom in")
                            .clicked()
                        {
                            app.map.zoom_at(rect, rect.center(), 1.5);
                        }
                        if ui
                            .add_sized(size, Button::new("-"))
                            .on_hover_text("Zoom out")
                            .clicked()
                        {
                            app.map.zoom_at(rect, rect.center(), 1.0 / 1.5);
                        }
                        if ui
                            .add_sized(size, Button::new("F"))
                            .on_hover_text("Fit map to data (F)")
                            .clicked()
                        {
                            app.request_fit();
                        }
                    });
                });
        });
}
