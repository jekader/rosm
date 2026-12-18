//! The central map canvas: MapView rendering plus pan, zoom, selection, node
//! dragging, way drawing and the floating zoom controls.

use egui::{Button, Context, CornerRadius, Frame, Margin, Rect};

use super::shortcuts::Command;
use super::{Tool, context_menu, menu, theme};
use crate::app::RosmApp;
use crate::cursor::{Base, MapCursor, MapCursorMode, Overlay};
use crate::osm::PrimitiveRef;
use crate::tools::{
    AccuracyDrag, ExtrudeDrag, MoveDrag, ParallelDrag, SelectCandidate, SelectCommit, SelectPress,
    ZoomBox,
};

/// What a drag on the map canvas does, decided from the pointer buttons.
///
/// The secondary (right) button always pans, whatever tool is active; only the
/// primary button runs the tool's own drag (rubber band, move, draw, zoom box).
/// Keeping this decision in one place is what stops a right-button drag from
/// also starting a selection rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragIntent {
    Pan,
    Tool,
    None,
}

fn drag_intent(primary: bool, secondary: bool) -> DragIntent {
    if secondary {
        DragIntent::Pan
    } else if primary {
        DragIntent::Tool
    } else {
        DragIntent::None
    }
}

pub fn show(app: &mut RosmApp, ui: &mut egui::Ui) {
    egui::CentralPanel::no_frame().show(ui, |ui| {
        let rect = ui.max_rect();
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return;
        }
        app.fit_if_needed(rect);
        app.last_map_rect = Some(rect);
        app.map.sync_revision(app.editor.revision());
        app.sync_filters();
        // Scripted clicks wait for the real canvas rectangle, so they hit the
        // same point a pointer would.
        app.run_pending_canvas_clicks(rect);
        app.run_pending_plugin_events(rect);
        app.run_pending_extrude(rect);

        let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
        // Ctrl+drag moves the imagery under the data instead of panning or
        // running the active tool. The gesture is remembered until release, so
        // letting go of Ctrl mid-drag cannot hand the drag to the tool.
        // The explicit offset mode (Imagery → Adjust imagery offset) owns the
        // primary drag the same way until it is committed or cancelled.
        let ctrl = ui.input(|input| input.modifiers.ctrl);
        let adjusting = app.layers.imagery_adjust.is_some();
        if response.drag_started_by(egui::PointerButton::Primary) && !adjusting {
            app.layers.imagery_drag = ctrl && app.layers.has_visible_imagery();
        }
        let adjust_dragging = adjusting
            && (response.dragged_by(egui::PointerButton::Primary)
                || response.drag_started_by(egui::PointerButton::Primary));
        let imagery_dragging = adjust_dragging
            || (app.layers.imagery_drag
                && (response.dragged_by(egui::PointerButton::Primary)
                    || response.drag_started_by(egui::PointerButton::Primary)));
        let painter = ui.painter().with_clip_rect(rect);
        // The canvas background is filled once, then imagery is drawn over it
        // and the OSM data layers over the imagery. The data layers must not
        // fill the background themselves or they would hide the tiles.
        painter.rect_filled(rect, 0.0, app.map.background);
        // A scripted screenshot has no real pointer, so a script can place one
        // (and the modifiers) instead; interactive frames use the real input.
        let hover_pos = match app.forced_pointer {
            Some(target) => target.resolve(&app.map, rect, app.data()),
            None => response.hover_pos(),
        };
        let (shift, ctrl, alt) = app.forced_modifiers.unwrap_or_else(|| {
            ui.input(|input| {
                (
                    input.modifiers.shift,
                    input.modifiers.ctrl,
                    input.modifiers.alt,
                )
            })
        });
        // The node under the pointer: the draw tool snaps to it, and it stays
        // visible when the node level of detail hides the rest.
        let hovered = hover_pos.and_then(|pos| app.map.hit_test_node(rect, pos, app.data()));
        let extrude_hover = if app.shell.tool == Tool::Extrude {
            hover_pos.and_then(|pos| app.map.hit_test_segment(rect, pos, app.data()))
        } else {
            None
        };

        // Handle input before painting so a node added by this click is drawn
        // in the same frame instead of waiting for the next input event.
        // Only the primary button runs the tool: a right-button drag always
        // pans and must never start a rubber band or move a node.
        // A plugin map mode owns the primary button; the built-in tool block
        // below is skipped while one is active.
        let plugin_mode_active = app.plugin_mode.is_some();
        let drawing_notes = app.services.notes.drawing_box;
        if plugin_mode_active {
            let modifiers = rosm_core::plugin::Modifiers::new(shift, ctrl, alt);
            handle_plugin_mode_events(app, rect, ui, &response, hover_pos, modifiers);
        }
        if !plugin_mode_active {
            // Select/move is a two-phase gesture: the target is captured on press
            // with the hover picking, and only a pointer beyond the threshold
            // commits to moving it or to a rubber-band box on empty space.
            // PlayHeadDragMode: a press captures the position, dragging follows the
            // pointer along the track and Esc (in the command handler) restores it.
            let playhead_dragging = app.shell.tool == Tool::PlayHead;
            if playhead_dragging && response.drag_started_by(egui::PointerButton::Primary) {
                app.playhead.begin(&app.media, std::time::Instant::now());
            }
            if playhead_dragging
                && (response.dragged_by(egui::PointerButton::Primary)
                    || response.drag_started_by(egui::PointerButton::Primary))
                && let Some(pos) = response.interact_pointer_pos()
            {
                let (lat, lon) = app.map.lat_lon_at(rect, pos);
                app.move_playhead_to(lat, lon);
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            }
            if playhead_dragging && response.drag_stopped_by(egui::PointerButton::Primary) {
                app.playhead.finish();
            }
            let select_dragging =
                if app.shell.tool == Tool::Select && !imagery_dragging && !drawing_notes {
                    handle_select_pointer(app, rect, ui, &response)
                } else {
                    false
                };
            if response.drag_started_by(egui::PointerButton::Primary)
                && app.shell.tool != Tool::Select
                && !imagery_dragging
                && !drawing_notes
            {
                start_drag(app, rect, &response, shift, ctrl, alt, hover_pos);
            }
            // A press on a segment arms the extrude at once: a short drag can
            // end below egui's drag threshold, and the release handler below
            // then commits (or hints) instead of losing the gesture.
            if app.shell.tool == Tool::Extrude
                && app.extrude.is_none()
                && response.is_pointer_button_down_on()
                && ui.input(|input| input.pointer.button_pressed(egui::PointerButton::Primary))
            {
                app.begin_extrude(rect, response.interact_pointer_pos(), hover_pos);
            }
            if !imagery_dragging && !drawing_notes && app.shell.tool == Tool::Lasso {
                if response.drag_started_by(egui::PointerButton::Primary) {
                    app.lasso.cancel();
                    if let Some(pos) = response.interact_pointer_pos() {
                        let (lat, lon) = app.map.lat_lon_at(rect, pos);
                        app.lasso_add(lat, lon);
                    }
                }
                if response.dragged_by(egui::PointerButton::Primary) {
                    if let Some(pos) = response.interact_pointer_pos() {
                        let (lat, lon) = app.map.lat_lon_at(rect, pos);
                        app.lasso_add(lat, lon);
                    }
                }
                if response.drag_stopped_by(egui::PointerButton::Primary) {
                    let shift = ui.input(|input| input.modifiers.shift);
                    app.lasso_finish(shift);
                }
            }
            let drag = drag_intent(
                response.dragged_by(egui::PointerButton::Primary),
                response.dragged_by(egui::PointerButton::Secondary),
            );
            if drawing_notes {
                handle_notes_box(app, rect, ui, &response);
            }
            if drag == DragIntent::Pan {
                // JOSM pans with the right button; the primary button belongs to
                // the tool (rubber band, move, draw).
                app.remember_pan_zoom();
                app.map.pan(response.drag_delta());
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            if response.drag_stopped_by(egui::PointerButton::Secondary) {
                app.finish_pan();
            }
            if drag == DragIntent::Pan {
                // Handled above; a Ctrl+drag or the tool never also pans.
            } else if imagery_dragging {
                if response.dragged_by(egui::PointerButton::Primary) {
                    if adjusting {
                        app.layers
                            .drag_adjust_offset(&app.map, response.drag_delta());
                    } else {
                        app.layers
                            .drag_imagery_offset(&app.map, response.drag_delta());
                    }
                }
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            } else if drag == DragIntent::Tool && !drawing_notes {
                if let Some(select_box) = &mut app.select_box {
                    if let Some(pos) = response.interact_pointer_pos() {
                        select_box.update(pos);
                    }
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                } else if let Some(zoom) = &mut app.zoom_box {
                    if let Some(pos) = response.interact_pointer_pos() {
                        zoom.update(pos);
                    }
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                } else if let Some(parallel) = &mut app.parallel {
                    if let Some(pos) = response.interact_pointer_pos() {
                        parallel.update(pos);
                    }
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                } else if let Some(accuracy) = &mut app.accuracy {
                    if let Some(pos) = response.interact_pointer_pos() {
                        accuracy.update(pos);
                    }
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                } else if let Some(extrude) = &mut app.extrude {
                    if let Some(pos) = response
                        .interact_pointer_pos()
                        .or_else(|| ui.input(|input| input.pointer.latest_pos()))
                    {
                        extrude.angle_lock = ExtrudeDrag::locks_angle(ctrl, shift);
                        extrude.update(pos);
                    }
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                } else if let Some(transform) = &mut app.transform {
                    if let Some(pos) = response.interact_pointer_pos() {
                        transform.update(pos);
                    }
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                } else {
                    match &mut app.drag {
                        Some(drag) => {
                            if let Some(pos) = response.interact_pointer_pos() {
                                drag.update(pos);
                            }
                            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        }
                        None => {
                            // The lasso owns the left drag; the play head drag
                            // does too; every other tool pans when the drag
                            // started on nothing.
                            if app.shell.tool != Tool::Lasso && app.shell.tool != Tool::PlayHead {
                                app.remember_pan_zoom();
                                app.map.pan(response.drag_delta());
                            }
                        }
                    }
                }
            }
            // A 3 px gesture is below egui's own click threshold, so the release
            // can arrive without a drag_stopped event: commit the gesture started
            // by the press handler here as well.
            if !imagery_dragging
                && !adjusting
                && app.shell.tool == Tool::Select
                && ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary))
            {
                app.finish_select_box(rect);
                app.commit_drag(rect);
            }
            // Extrude commits on any primary release too: a sub-threshold drag
            // raises no drag_stopped, and the release may land outside the map.
            if !imagery_dragging
                && !adjusting
                && app.shell.tool == Tool::Extrude
                && ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary))
            {
                if let Some(pos) = ui.input(|input| input.pointer.latest_pos())
                    && let Some(drag) = &mut app.extrude
                {
                    drag.angle_lock = ExtrudeDrag::locks_angle(ctrl, shift);
                    drag.update(pos);
                }
                app.commit_extrude(rect, ExtrudeDrag::locks_angle(ctrl, shift));
            }
            if response.drag_stopped_by(egui::PointerButton::Primary) {
                if app.layers.imagery_drag {
                    // The Ctrl+drag only moved the imagery; nothing else to commit.
                    app.layers.imagery_drag = false;
                } else if !adjusting {
                    // In the offset mode the drag only moves the imagery; the
                    // mode stays open until Enter, Esc or a menu toggle ends it.
                    app.finish_select_box(rect);
                    app.finish_pan();
                    app.commit_drag(rect);
                    if let Some(pos) = ui.input(|input| input.pointer.latest_pos())
                        && let Some(drag) = &mut app.extrude
                    {
                        drag.angle_lock = ExtrudeDrag::locks_angle(ctrl, shift);
                        drag.update(pos);
                    }
                    app.commit_extrude(rect, ExtrudeDrag::locks_angle(ctrl, shift));
                    app.commit_accuracy(rect);
                    app.commit_parallel(rect);
                    app.commit_transform();
                    app.commit_zoom(rect);
                }
            }

            if let Some(pos) = hover_pos {
                app.cursor = Some(app.map.lat_lon_at(rect, pos));
                // What the status bar names: the object under the pointer.
                app.hovered_primitive = app.map.hit_test(rect, pos, app.data());
                let scroll = ui.input(|input| input.smooth_scroll_delta.y);
                if scroll != 0.0 {
                    let now = ui.input(|input| input.time);
                    app.wheel_zoom(rect, pos, scroll, now);
                }
            } else {
                app.cursor = None;
                app.hovered_primitive = None;
            }

            if response.secondary_clicked()
                && let Some(pos) = response.interact_pointer_pos().or(hover_pos)
            {
                context_menu::open_at(app, rect, pos);
            }
            if response.middle_clicked()
                && let Some(pos) = response.interact_pointer_pos().or(hover_pos)
            {
                app.open_properties_at(rect, pos);
            }

            if response.double_clicked() {
                // A double-click is its own gesture: it never continues a cycle.
                app.click_cycle.reset();
                if app.shell.tool == Tool::Add {
                    app.finish_way();
                } else if app.shell.tool == Tool::Select {
                    if let Some(pos) = response.interact_pointer_pos() {
                        let (shift, ctrl) =
                            ui.input(|input| (input.modifiers.shift, input.modifiers.ctrl));
                        app.select_by_internal_point_at(rect, pos, shift, ctrl);
                    }
                }
                ui.ctx().request_repaint();
            } else if response.clicked() && !select_dragging && !adjusting {
                if let Some(pos) = response.interact_pointer_pos() {
                    let (shift, ctrl) =
                        ui.input(|input| (input.modifiers.shift, input.modifiers.ctrl));
                    app.canvas_click(rect, pos, shift, ctrl);
                }
                // The click edited the document after the previous frame painted
                // it; ask for one more frame so the new node appears at once.
                ui.ctx().request_repaint();
            }
        }
        if plugin_mode_active {
            // The right button keeps meaning "pan" in a plugin map mode.
            if response.dragged_by(egui::PointerButton::Secondary) {
                // Moving the map abandons a half-drawn gesture: its corners
                // were set against the old view.
                app.abandon_plugin_gesture();
                app.remember_pan_zoom();
                app.map.pan(response.drag_delta());
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            if response.drag_stopped_by(egui::PointerButton::Secondary) {
                app.finish_pan();
            }
        }

        // View → Follow the pointer: one smooth pan step per frame while the
        // pointer sits in the edge margin. A drag (drawing, moving, a manual
        // pan) owns the view, so following pauses until the button is up.
        let follow_hovered = response.hovered() || app.forced_pointer.is_some();
        let drag_active = response.dragged() || ui.input(|input| input.pointer.any_down());
        let dt = ui.input(|input| input.stable_dt).clamp(0.0, 0.1);
        if app.follow_pointer_step(rect, hover_pos.filter(|_| follow_hovered), drag_active, dt) {
            ui.ctx().request_repaint();
        }

        let preview = if let Some(drag) = &app.drag {
            Some(drag.preview(&app.shell.selection))
        } else {
            app.transform
                .as_ref()
                .map(|transform| app.transform_preview(transform, rect))
        };
        app.paint_downloaded_extents(&painter, rect);
        paint_notes_box(app, &painter);
        app.map
            .set_hover_highlight(app.shell.relation_editor.hover_member);
        // One interleaved pass: the dock stack is the paint order for every
        // layer kind, bottom row first, sharing one vertex budget.
        app.paint_map_layers(ui.ctx(), &painter, rect, preview.as_ref(), hovered);
        paint_tile_bounds(app, &painter, rect);
        paint_select_hover(app, &painter, rect, hover_pos);
        app.paint_grid(&painter, rect);
        app.paint_plugin_overlays(&painter, rect);
        app.paint_plugin_preview(&painter, rect);
        paint_extrude_hover(app, &painter, rect, extrude_hover);
        if app.media.visible {
            let gpx = app.layers.items.iter().find_map(|layer| match layer {
                crate::layers::Layer::Gpx(gpx) if gpx.visible => Some(&gpx.gpx),
                _ => None,
            });
            let playhead = app.media.playhead_position(gpx, std::time::Instant::now());
            app.map.paint_media(
                &painter,
                rect,
                &app.media.entries,
                app.media.selected,
                &app.media.thumbnails,
                playhead,
            );
        }
        paint_extrude(app, &painter, rect);
        paint_accuracy(app, &painter, rect);
        paint_parallel(app, &painter, rect);
        let panning = response.dragged_by(egui::PointerButton::Secondary);
        let imagery_dragging_now =
            app.layers.imagery_drag && response.dragged_by(egui::PointerButton::Primary);
        let primary_down =
            ui.input(|input| input.pointer.button_down(egui::PointerButton::Primary));
        let plugin_cursor = plugin_map_cursor(app);
        // System means the old tool cursors: no sprite is built (or hidden).
        let custom_cursor = app.map_cursor.mode() == MapCursorMode::Custom;
        let map_cursor = if !custom_cursor || drawing_notes {
            None
        } else if app.plugin_mode.is_some() {
            // Only a rotated plugin cursor is painted; at 0 degrees the
            // system cursor stays exactly as before.
            plugin_cursor.filter(|cursor| cursor.rotation != 0.0)
        } else {
            map_cursor(
                app,
                &response,
                rect,
                hover_pos,
                shift,
                ctrl,
                primary_down,
                panning,
                imagery_dragging_now,
            )
        };

        // The draft preview belongs to the Add tool: a tool switch ends the
        // draft, and this guard keeps a stale one from painting a green
        // segment over another tool (notes boxes and plugin modes included).
        if app.shell.tool == Tool::Add
            && !drawing_notes
            && !plugin_mode_active
            && let Some(pos) = hover_pos
        {
            let snap = hovered;
            app.map
                .paint_draft(&painter, rect, app.data(), &app.draft, Some(pos), snap);
        }
        paint_lasso(app, &painter, rect);
        paint_select_box(app, &painter);
        paint_zoom_box(app, &painter);
        // The frame HUD is part of the map background layer, painted before
        // the cursor and under the floating controls and context menus, so it
        // can never cover the pointer sprite or an open menu.
        frame_hud(app, &painter, rect);
        // The cursor is the last map layer: it stays on top of the data, the
        // draft, the lasso and the rubber bands, but under the floating
        // controls painted by `overlay`.
        let painted = match (map_cursor, hover_pos) {
            (Some(cursor), Some(pointer)) => {
                crate::cursor::paint_scaled(&painter, cursor, pointer, app.shell.chrome_scale())
            }
            _ => false,
        };
        let mut icon = set_cursor(app, ui.ctx(), &response, hover_pos, rect, painted);
        if extrude_hover.is_some() && app.extrude.is_none() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            icon = Some(egui::CursorIcon::Grabbing);
        }
        if app.cursor_debug.enabled {
            let (pointer, window, native_scale, ppp, viewport) = ui.ctx().input(|input| {
                (
                    input.pointer.latest_pos(),
                    input.viewport().inner_rect,
                    input.viewport().native_pixels_per_point,
                    input.pixels_per_point,
                    input.viewport_rect(),
                )
            });
            if pointer.is_some() || app.forced_pointer.is_some() {
                let snapshot = crate::cursor::CursorDebugSnapshot {
                    session_type: String::new(),
                    wayland_display: String::new(),
                    display: String::new(),
                    window_size: window.map(|rect| rect.size()).unwrap_or(viewport.size()),
                    native_scale,
                    pixels_per_point: ppp,
                    pointer,
                    hover: hover_pos,
                    map_rect: rect,
                    hovered: response.hovered(),
                    sprite: map_cursor,
                    painted,
                    icon,
                    over_map: hover_pos.is_some_and(|pos| rect.contains(pos)),
                }
                .with_session_environment();
                if let Some(line) = app.cursor_debug.line(&snapshot) {
                    println!("{line}");
                }
                // Keep frames coming so the once-a-second line appears even
                // while the pointer rests still.
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(500));
            }
        }

        let ctx = ui.ctx().clone();
        overlay(app, &ctx, rect, hover_pos);
        context_menu::show(app, ui, rect);
    });
}

fn start_drag(
    app: &mut RosmApp,
    rect: Rect,
    response: &egui::Response,
    _shift: bool,
    _ctrl: bool,
    _alt: bool,
    hover_pos: Option<egui::Pos2>,
) {
    if app.shell.tool == Tool::Zoom {
        if let Some(pos) = response.interact_pointer_pos() {
            app.zoom_box = Some(ZoomBox::new(pos));
        }
        return;
    }
    if app.shell.tool == Tool::Parallel {
        let Some(pos) = response.interact_pointer_pos() else {
            return;
        };
        if let Some((way, _)) = app.map.hit_test_segment(rect, pos, app.data()) {
            app.parallel = Some(ParallelDrag::new(way, pos));
        }
        return;
    }
    if app.shell.tool == Tool::Improve {
        let Some(pos) = response.interact_pointer_pos() else {
            return;
        };
        let Some(PrimitiveRef::Node(id)) = app.map.hit_test(rect, pos, app.data()) else {
            return;
        };
        app.accuracy = Some(AccuracyDrag::new(id, pos));
        return;
    }
    if app.shell.tool == Tool::Extrude && app.extrude.is_none() {
        // A press can hit the segment while egui reports no interact position
        // (the pointer is already down or the widget just gained the drag):
        // begin_extrude falls back to the hover position.
        app.begin_extrude(rect, response.interact_pointer_pos(), hover_pos);
    }
}

/// The two-phase select/move gesture. Captures the target of a press with the
/// hover picking, then commits to a move (or a box on empty space) once the
/// pointer moved past [`SelectPress::DRAG_THRESHOLD`]. Returns true when a
/// gesture is or was running, so the click handler stays out of the way.
fn handle_select_pointer(
    app: &mut RosmApp,
    rect: Rect,
    ui: &egui::Ui,
    response: &egui::Response,
) -> bool {
    let (pressed, released, pointer, shift, ctrl, alt) = ui.input(|input| {
        (
            input.pointer.button_pressed(egui::PointerButton::Primary),
            input.pointer.button_released(egui::PointerButton::Primary),
            input.pointer.latest_pos(),
            input.modifiers.shift,
            input.modifiers.ctrl,
            input.modifiers.alt,
        )
    });
    if pressed
        && response.is_pointer_button_down_on()
        && app.drag.is_none()
        && app.select_box.is_none()
        && app.transform.is_none()
    {
        let start = ui.input(|input| input.pointer.press_origin()).or(pointer);
        if let Some(start) = start {
            let candidate = SelectCandidate::pick(&app.map, rect, start, app.data());
            app.select_press = Some(SelectPress {
                start,
                candidate,
                shift,
                ctrl,
                alt,
            });
        }
    }

    let dragging = app.drag.is_some() || app.select_box.is_some() || app.transform.is_some();
    let Some(press) = app.select_press else {
        return dragging;
    };
    let Some(pointer) = pointer else {
        return dragging;
    };
    let Some(commit) = press.update(pointer, released) else {
        return dragging;
    };
    app.select_press = None;
    match commit {
        SelectCommit::Move(candidate) => {
            app.click_cycle.reset();
            begin_select_move(app, rect, candidate, press);
            true
        }
        SelectCommit::Box => {
            app.click_cycle.reset();
            app.select_box = Some(crate::tools::SelectBox::new(
                press.start,
                press.shift,
                press.ctrl,
            ));
            true
        }
        // A press below the threshold is an ordinary click; the click
        // handler selects or clears exactly as before.
        SelectCommit::Click => false,
    }
}

/// Starts moving the primitive a select press grabbed. An already-selected
/// object keeps the whole selection, which then moves together.
fn begin_select_move(
    app: &mut RosmApp,
    rect: Rect,
    candidate: SelectCandidate,
    press: SelectPress,
) {
    match candidate {
        SelectCandidate::Node(id) => {
            let primitive = PrimitiveRef::Node(id);
            if !app.shell.selection.contains(primitive) {
                app.shell.selection.click(Some(primitive), press.shift);
                app.ensure_tags();
            }
            if (press.shift || press.alt)
                && let Some(pivot) = app.selection_pivot(rect)
            {
                let kind = if press.shift {
                    crate::tools::TransformKind::Rotate
                } else {
                    crate::tools::TransformKind::Scale
                };
                app.transform = Some(crate::tools::TransformDrag::new(kind, pivot, press.start));
                return;
            }
            app.drag = Some(MoveDrag::new(id, press.start));
        }
        SelectCandidate::Way(id, _segment) => {
            let primitive = PrimitiveRef::Way(id);
            if !app.shell.selection.contains(primitive) {
                app.shell.selection.click(Some(primitive), press.shift);
                app.ensure_tags();
            }
            if let Some(way) = app.data().way(id) {
                app.drag = Some(MoveDrag::with_nodes(way.nodes.clone(), press.start));
            }
        }
    }
}

/// The JOSM-style cursor for the current tool and pointer, when one is
/// painted. `None` leaves the system cursor alone (other tools, panning, a
/// pointer over the docks or a window that lost focus).
#[allow(clippy::too_many_arguments)]
fn map_cursor(
    app: &RosmApp,
    response: &egui::Response,
    rect: Rect,
    pointer: Option<egui::Pos2>,
    shift: bool,
    ctrl: bool,
    primary_down: bool,
    panning: bool,
    imagery_dragging: bool,
) -> Option<MapCursor> {
    // Headless frames have no pointer of their own; only a scripted one draws.
    if app.headless && app.forced_pointer.is_none() {
        return None;
    }
    if !response.hovered() && app.forced_pointer.is_none() {
        return None;
    }
    // A hidden or unfocused window must not keep a cursor on screen.
    if app.forced_pointer.is_none() && !response.ctx.input(|input| input.focused) {
        return None;
    }
    let pointer = pointer?;
    if !rect.contains(pointer) {
        return None;
    }
    if panning || imagery_dragging {
        return None;
    }
    match app.shell.tool {
        Tool::Select => {
            if app.drag.is_some() {
                return Some(MapCursor::new(Base::Normal, Some(Overlay::Move)));
            }
            if let Some(transform) = &app.transform {
                let base = match transform.kind {
                    crate::tools::TransformKind::Rotate => Base::Rotate,
                    crate::tools::TransformKind::Scale => Base::Scale,
                };
                return Some(MapCursor::new(base, None));
            }
            if app.select_box.is_some() {
                return Some(MapCursor::new(Base::Normal, Some(Overlay::Selection)));
            }
            let target = SelectCandidate::pick(&app.map, rect, pointer, app.data());
            let selected =
                target.is_some_and(|candidate| app.shell.selection.contains(candidate.primitive()));
            Some(crate::cursor::select_cursor(target, selected, shift, ctrl))
        }
        Tool::Add => {
            let target = SelectCandidate::pick(&app.map, rect, pointer, app.data());
            Some(crate::cursor::draw_cursor(target))
        }
        Tool::Lasso if primary_down => Some(MapCursor::new(Base::Normal, Some(Overlay::Rope))),
        _ => None,
    }
}

fn set_cursor(
    app: &RosmApp,
    ctx: &Context,
    response: &egui::Response,
    pointer: Option<egui::Pos2>,
    rect: Rect,
    painted: bool,
) -> Option<egui::CursorIcon> {
    if app.headless && app.forced_pointer.is_none() {
        return None;
    }
    if app.forced_pointer.is_none() && !response.ctx.input(|input| input.focused) {
        return None;
    }
    if !response.hovered() && app.forced_pointer.is_none() {
        return None;
    }
    if !pointer.is_some_and(|pos| rect.contains(pos)) {
        // Over the docks, the menus or the map's floating controls the normal
        // system cursor returns.
        return None;
    }
    let icon = cursor_request(app, painted)?;
    ctx.set_cursor_icon(icon);
    Some(icon)
}

/// The cursor icon the map asks the platform for, or `None` to leave the
/// current icon alone.
///
/// The system cursor is hidden (`CursorIcon::None`) only when `painted` says a
/// sprite really reached the screen. A failed sprite paint must never leave the
/// pointer invisible: the ordinary tool icon is requested instead.
fn cursor_request(app: &RosmApp, painted: bool) -> Option<egui::CursorIcon> {
    // A plugin map mode chooses its own cursor; the tool cursor stays out.
    if let Some(active) = &app.plugin_mode {
        if painted {
            // The mode asked for a rotated cursor sprite: hide the system
            // pointer and let the painted sprite turn (ABI v2.3).
            return Some(egui::CursorIcon::None);
        }
        return Some(plugin_cursor_icon(&active.mode.cursor));
    }
    if painted {
        return Some(egui::CursorIcon::None);
    }
    Some(match app.shell.tool {
        Tool::Select => {
            if app.drag.is_some() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            }
        }
        Tool::Delete => egui::CursorIcon::NotAllowed,
        Tool::Add
        | Tool::Improve
        | Tool::Insert
        | Tool::Split
        | Tool::Lasso
        | Tool::Extrude
        | Tool::Parallel
        | Tool::AddNote
        | Tool::PlayHead
        | Tool::Zoom => egui::CursorIcon::Crosshair,
    })
}

/// Draws the rectangle preview of the segment being extruded.
fn paint_extrude(app: &RosmApp, painter: &egui::Painter, rect: Rect) {
    let Some(drag) = &app.extrude else {
        return;
    };
    let Some((a0, b0)) = app.extrude_segment_points(rect, drag.way, drag.segment) else {
        return;
    };
    let normal = app
        .extrude_segment_normal(rect, drag.way, drag.segment)
        .unwrap_or(egui::Vec2::new(0.0, -1.0));
    let delta = drag.constrained_delta(normal);
    let a1 = a0 + delta;
    let b1 = b0 + delta;
    let stroke = egui::Stroke::new(2.0, crate::map::DRAFT_COLOR);
    for (from, to) in [(a0, a1), (a1, b1), (b1, b0)] {
        painter.line_segment([from, to], stroke);
    }
    for point in [a1, b1] {
        painter.circle_filled(point, 3.0, crate::map::DRAFT_COLOR);
    }
    if drag.angle_lock {
        painter.circle_stroke(
            drag.start,
            9.0,
            egui::Stroke::new(1.5, crate::map::DRAFT_COLOR),
        );
    }
}

/// Highlights the segment under the cursor while the Extrude tool is active.
fn paint_extrude_hover(
    app: &RosmApp,
    painter: &egui::Painter,
    rect: Rect,
    hover: Option<(i64, usize)>,
) {
    let Some((way, segment)) = hover else {
        return;
    };
    let Some((a, b)) = app.extrude_segment_points(rect, way, segment) else {
        return;
    };
    painter.line_segment(
        [a, b],
        egui::Stroke::new(6.0, egui::Color32::from_rgba_unmultiplied(255, 210, 90, 70)),
    );
    painter.line_segment([a, b], egui::Stroke::new(2.5, crate::map::SELECTION_COLOR));
    for point in [a, b] {
        painter.circle_filled(point, 4.0, crate::map::SELECTION_COLOR);
    }
}

/// Draws the offset copy of the way while a parallel drag is in progress.
fn paint_parallel(app: &RosmApp, painter: &egui::Painter, rect: Rect) {
    let Some(drag) = &app.parallel else {
        return;
    };
    let Some(way) = app.data().way(drag.way) else {
        return;
    };
    let delta = drag.delta();
    let points: Vec<egui::Pos2> = way
        .nodes
        .iter()
        .filter_map(|id| app.data().node(*id))
        .map(|node| app.map.screen_pos(rect, node.lat, node.lon) + delta)
        .collect();
    if points.len() < 2 {
        return;
    }
    painter.add(egui::Shape::line(
        points,
        egui::Stroke::new(2.0, crate::map::DRAFT_COLOR),
    ));
}

/// Draws the accuracy preview: a line to the pointer and a ring where the
/// node will land after snapping.
fn paint_accuracy(app: &RosmApp, painter: &egui::Painter, rect: Rect) {
    let Some(drag) = &app.accuracy else {
        return;
    };
    let Some(node) = app.data().node(drag.node) else {
        return;
    };
    let from = app.map.screen_pos(rect, node.lat, node.lon);
    let (lat, lon) = app.map.lat_lon_at(rect, drag.current);
    let tolerance = app.screen_tolerance(rect, drag.current, 12.0);
    let (slat, slon, snapped) = app.snap_position(drag.node, lat, lon, tolerance);
    let to = app.map.screen_pos(rect, slat, slon);
    painter.line_segment([from, to], egui::Stroke::new(1.0, crate::map::DRAFT_COLOR));
    painter.circle_stroke(to, 6.0, egui::Stroke::new(2.0, crate::map::DRAFT_COLOR));
    if snapped.is_some() {
        painter.circle_filled(to, 2.5, crate::map::DRAFT_COLOR);
    }
}

/// Draws the in-progress selection polygon.
fn paint_lasso(app: &RosmApp, painter: &egui::Painter, rect: Rect) {
    let points: Vec<egui::Pos2> = app
        .lasso
        .points()
        .iter()
        .map(|(lat, lon)| app.map.screen_pos(rect, *lat, *lon))
        .collect();
    if points.len() < 2 {
        return;
    }
    painter.add(egui::Shape::closed_line(
        points.clone(),
        egui::Stroke::new(2.0, crate::map::DRAFT_COLOR),
    ));
    for point in points {
        painter.circle_filled(point, 2.0, crate::map::DRAFT_COLOR);
    }
}

/// Runs the notes box mode: a primary drag draws the box, its release
/// downloads the notes inside it.
fn handle_notes_box(app: &mut RosmApp, rect: Rect, ui: &mut egui::Ui, response: &egui::Response) {
    if response.drag_started_by(egui::PointerButton::Primary)
        && let Some(pos) = response.interact_pointer_pos()
    {
        app.notes_box = Some(crate::tools::SelectBox::new(pos, false, false));
    }
    if let Some(notes_box) = &mut app.notes_box {
        if let Some(pos) = response.interact_pointer_pos() {
            notes_box.update(pos);
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }
    if response.drag_stopped_by(egui::PointerButton::Primary)
        && let Some(notes_box) = app.notes_box.take()
    {
        app.finish_notes_box(rect, notes_box.rect());
    }
}

/// Draws the notes download box while it is dragged.
fn paint_notes_box(app: &RosmApp, painter: &egui::Painter) {
    let Some(notes_box) = app.notes_box else {
        return;
    };
    let rect = notes_box.rect();
    painter.rect_filled(
        rect,
        2.0,
        egui::Color32::from_rgba_unmultiplied(255, 210, 90, 28),
    );
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.5, crate::map::NOTE_OPEN_COLOR),
        egui::StrokeKind::Inside,
    );
}

/// Draws the in-progress rubber-band selection box.
fn paint_select_box(app: &RosmApp, painter: &egui::Painter) {
    let Some(select_box) = app.select_box else {
        return;
    };
    let rect = select_box.rect();
    painter.rect_filled(
        rect,
        2.0,
        egui::Color32::from_rgba_unmultiplied(91, 157, 255, 28),
    );
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.5, theme::ACCENT),
        egui::StrokeKind::Inside,
    );
}

/// Highlights the object under the pointer in the combined select/move mode.
fn paint_select_hover(
    app: &RosmApp,
    painter: &egui::Painter,
    rect: Rect,
    hover: Option<egui::Pos2>,
) {
    if app.shell.tool != Tool::Select {
        return;
    }
    let Some(pos) = hover else {
        return;
    };
    match SelectCandidate::pick(&app.map, rect, pos, app.data()) {
        Some(SelectCandidate::Node(id)) => {
            if let Some(node) = app.data().node(id) {
                let point = app.map.screen_pos(rect, node.lat, node.lon);
                painter.circle_stroke(
                    point,
                    7.0,
                    egui::Stroke::new(2.0, crate::map::SELECTION_COLOR),
                );
            }
        }
        Some(SelectCandidate::Way(way, _)) => {
            if let Some(way) = app.data().way(way) {
                let points: Vec<egui::Pos2> = way
                    .nodes
                    .iter()
                    .filter_map(|id| app.data().node(*id))
                    .map(|node| app.map.screen_pos(rect, node.lat, node.lon))
                    .collect();
                if points.len() >= 2 {
                    painter.add(egui::Shape::line(
                        points,
                        egui::Stroke::new(
                            5.0,
                            egui::Color32::from_rgba_unmultiplied(255, 210, 90, 80),
                        ),
                    ));
                }
            }
        }
        None => {}
    }
}

/// The rubber band of the Zoom map mode.
fn paint_zoom_box(app: &RosmApp, painter: &egui::Painter) {
    let Some(zoom) = app.zoom_box else {
        return;
    };
    let rect = zoom.rect();
    painter.rect_filled(
        rect,
        2.0,
        egui::Color32::from_rgba_unmultiplied(91, 157, 255, 34),
    );
    painter.rect_stroke(
        rect,
        2.0,
        egui::Stroke::new(1.5, theme::ACCENT),
        egui::StrokeKind::Inside,
    );
}

/// Width of the zoom button stack (buttons plus frame margin).
const ZOOM_CONTROLS_WIDTH: f32 = 36.0;
/// Height of the zoom button stack: three buttons, spacing and frame margin.
const ZOOM_CONTROLS_HEIGHT: f32 = 88.0;
/// Gap between an overlay and the map edge.
const OVERLAY_MARGIN: f32 = 10.0;
/// Gap between the scale ruler and the zoom buttons.
const OVERLAY_GAP: f32 = 8.0;
/// Height of the scale ruler row.
const SCALE_HEIGHT: f32 = 16.0;

/// Where the bottom-right overlays start: the zoom controls' top-left and the
/// scale ruler's top-left. The scale ruler sits left of the buttons, both on
/// the bottom edge of the map.
fn overlay_positions(rect: Rect, scale_width: f32, scale: f32) -> (egui::Pos2, egui::Pos2) {
    let controls = rect.right_bottom()
        + egui::vec2(
            -(ZOOM_CONTROLS_WIDTH + OVERLAY_MARGIN) * scale,
            -(ZOOM_CONTROLS_HEIGHT + OVERLAY_MARGIN) * scale,
        );
    let scale_pos = egui::pos2(
        controls.x - OVERLAY_GAP * scale - scale_width.max(20.0 * scale),
        rect.bottom() - (OVERLAY_MARGIN + SCALE_HEIGHT) * scale,
    );
    (controls, scale_pos)
}

/// The bottom-right corner the zoom controls and the scale ruler occupy. A
/// floating window placed at the bottom of the map stays clear of it.
#[cfg(test)]
pub fn overlay_reserved_rect(rect: Rect) -> Rect {
    overlay_reserved_rect_scaled(rect, 1.0)
}

/// [`overlay_reserved_rect`] at a UI scale.
pub fn overlay_reserved_rect_scaled(rect: Rect, scale: f32) -> Rect {
    let size = egui::vec2(
        260.0,
        ZOOM_CONTROLS_HEIGHT + 2.0 * OVERLAY_MARGIN + SCALE_HEIGHT,
    ) * scale;
    Rect::from_min_max(rect.right_bottom() - size, rect.right_bottom())
}

/// The scale ruler over the map: a line with end ticks and the round distance
/// only (no pixel length, no background).
fn scale_overlay(ui: &mut egui::Ui, metres_per_pixel: f64, scale: f32) {
    let (distance, pixels) =
        crate::ui::status::nice_scale(metres_per_pixel, crate::ui::status::SCALE_BAR_TARGET_PX);
    if distance <= 0.0 {
        return;
    }
    let width = (pixels as f32).max(20.0 * scale);
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(width, SCALE_HEIGHT * scale),
        egui::Sense::hover(),
    );
    let painter = ui.painter();
    let color = ui.visuals().text_color();
    let stroke = egui::Stroke::new(1.0 * scale, color);
    let y = rect.bottom() - 3.0 * scale;
    let left = rect.left();
    let right = left + width;
    painter.line_segment([egui::pos2(left, y), egui::pos2(right, y)], stroke);
    painter.line_segment(
        [egui::pos2(left, y - 4.0 * scale), egui::pos2(left, y)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(right, y - 4.0 * scale), egui::pos2(right, y)],
        stroke,
    );
    painter.text(
        egui::pos2(left, rect.top()),
        egui::Align2::LEFT_TOP,
        crate::ui::status::format_distance(distance),
        egui::FontId::proportional(10.0 * scale),
        color,
    );
}

/// Dashed tile edges over the imagery at the current zoom. Only the visible
/// tile range is walked, and nothing is drawn without a visible imagery layer.
fn paint_tile_bounds(app: &RosmApp, painter: &egui::Painter, rect: Rect) {
    if !app.layers.tile_bounds_visible || app.layers.topmost_imagery().is_none() {
        return;
    }
    let z = crate::layers::tile_zoom(app.map.zoom);
    let stroke = egui::Stroke::new(1.0, theme::ACCENT.gamma_multiply(0.75));
    for (_, tile_rect) in crate::tile_info::tile_grid(&app.map, rect, z) {
        let visible = tile_rect.intersect(rect);
        if visible.width() <= 0.0 || visible.height() <= 0.0 {
            continue;
        }
        crate::app::dashed_polyline(
            painter,
            &[
                visible.left_top(),
                visible.right_top(),
                visible.right_bottom(),
                visible.left_bottom(),
                visible.left_top(),
            ],
            stroke,
            6.0,
            4.0,
        );
    }
}

/// The corner text overlays: tile info under the pointer and the tile-bounds
/// count. Both toggles are persisted; neither draws without imagery.
fn tile_overlays(app: &RosmApp, ctx: &Context, rect: Rect, hover: Option<egui::Pos2>) {
    let scale = app.shell.chrome_scale();
    let mut lines: Vec<String> = Vec::new();
    let mut first_is_heading = false;
    if app.layers.tile_info_visible
        && let Some(info) = crate::tile_info::hover_info(&app.layers, &app.map, rect, hover)
    {
        first_is_heading = true;
        lines.extend(info);
    }
    if app.layers.tile_bounds_visible
        && let Some(label) = crate::tile_info::bounds_label_for(&app.layers, &app.map, rect)
    {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(label);
    }
    if lines.is_empty() {
        return;
    }
    egui::Area::new(egui::Id::unique("tile_info_overlay"))
        .fixed_pos(rect.min + egui::vec2(OVERLAY_MARGIN, OVERLAY_MARGIN) * scale)
        .order(egui::Order::Foreground)
        .fade_in(false)
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::section_bg(true))
                .corner_radius(CornerRadius::same((6.0 * scale).round() as u8))
                .inner_margin(Margin::same((6.0 * scale).round() as i8))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        for (index, line) in lines.iter().enumerate() {
                            if line.is_empty() {
                                ui.add_space(2.0 * scale);
                                continue;
                            }
                            let text = egui::RichText::new(line).size(11.0 * scale);
                            ui.label(if index == 0 && first_is_heading {
                                text.strong()
                            } else {
                                text.monospace()
                            });
                        }
                    });
                });
        });
}

/// Zoom in / out / fit buttons and the scale ruler floating over the
/// bottom-right of the canvas.
fn overlay(app: &mut RosmApp, ctx: &Context, rect: Rect, hover: Option<egui::Pos2>) {
    let tr = app.shell.language;
    let scale = app.shell.chrome_scale();
    tile_overlays(app, ctx, rect, hover);
    let metres = crate::ui::status::metres_per_pixel(app.map.zoom, app.map.center_lat);
    let (_, pixels) = crate::ui::status::nice_scale(metres, crate::ui::status::SCALE_BAR_TARGET_PX);
    let (controls_pos, scale_pos) = overlay_positions(rect, pixels as f32, scale);
    egui::Area::new(egui::Id::unique("canvas_controls"))
        .fixed_pos(controls_pos)
        .order(egui::Order::Foreground)
        .fade_in(false)
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::section_bg(true))
                .corner_radius(CornerRadius::same((8.0 * scale).round() as u8))
                .inner_margin(Margin::same((4.0 * scale).round() as i8))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0 * scale;
                        let size = egui::vec2(28.0, 24.0) * scale;
                        if ui
                            .add_sized(size, Button::new("+"))
                            .on_hover_text(tr.t("Zoom in"))
                            .clicked()
                        {
                            app.zoom_in();
                        }
                        if ui
                            .add_sized(size, Button::new("-"))
                            .on_hover_text(tr.t("Zoom out"))
                            .clicked()
                        {
                            app.zoom_out();
                        }
                        if ui
                            .add_sized(size, Button::new("F"))
                            .on_hover_text(tr.t("Fit map to data (F)"))
                            .clicked()
                        {
                            app.request_fit();
                        }
                    });
                });
        });
    egui::Area::new(egui::Id::unique("canvas_scale"))
        .fixed_pos(scale_pos)
        .order(egui::Order::Foreground)
        .fade_in(false)
        .show(ctx, |ui| {
            scale_overlay(ui, metres, scale);
        });
    improve_controls(app, ctx, rect);
}

/// The frame HUD's translucent background, so map data stays visible under it.
pub const HUD_BG: egui::Color32 = egui::Color32::from_rgba_premultiplied(18, 21, 27, 150);
/// The frame HUD's slightly transparent text.
pub const HUD_TEXT: egui::Color32 = egui::Color32::from_rgba_premultiplied(196, 200, 208, 225);

/// Frame-time HUD at the bottom-left of the map: smoothed frame time and fps,
/// the UI build time, the vertices handed to egui and the adaptive level.
///
/// Off by default (View → Frame HUD or Preferences → Rendering). An active
/// adaptive level no longer forces it on: reduced detail is reported in the
/// status bar instead, so the overlay only appears when the user asked for
/// it. It is painted into the map background painter before the cursor, so
/// the cursor and the foreground context menus always stay above it.
fn frame_hud(app: &RosmApp, painter: &egui::Painter, rect: Rect) {
    if !app.shell.performance.hud {
        return;
    }
    let scale = app.shell.chrome_scale();
    let font = egui::FontId::monospace(11.0 * scale);
    let galleys: Vec<_> = app
        .perf
        .hud_lines()
        .into_iter()
        .map(|line| painter.layout_no_wrap(line, font.clone(), HUD_TEXT))
        .collect();
    let width = galleys
        .iter()
        .map(|galley| galley.size().x)
        .fold(0.0, f32::max);
    let height: f32 = galleys.iter().map(|galley| galley.size().y).sum();
    let margin = OVERLAY_MARGIN * scale;
    let origin = egui::pos2(
        rect.left() + margin,
        rect.bottom() - margin - height - 4.0 * scale,
    );
    painter.rect_filled(
        Rect::from_min_size(
            origin - egui::vec2(7.0, 4.0) * scale,
            egui::vec2(width + 14.0 * scale, height + 8.0 * scale),
        ),
        6.0 * scale,
        HUD_BG,
    );
    let mut y = origin.y;
    for galley in galleys {
        let size = galley.size();
        painter.galley(egui::pos2(origin.x, y), galley, HUD_TEXT);
        y += size.y;
    }
}

/// The improve-geometry actions offered while the Improve tool is active, in
/// JOSM's Tools menu order.
fn improve_actions() -> [Command; 6] {
    [
        Command::AlignInCircle,
        Command::AlignInLine,
        Command::DistributeNodes,
        Command::Orthogonalize,
        Command::Mirror,
        Command::CreateCircle,
    ]
}

/// While the Improve geometry tool (W) is active, a small palette of the
/// improve-way actions next to the existing drag-move and segment-insert
/// behaviour. Every entry goes through [`menu::command_button`], so its label,
/// shortcut and enabled state are exactly the ones the menus use.
fn improve_controls(app: &mut RosmApp, ctx: &Context, rect: Rect) {
    if app.shell.tool != Tool::Improve {
        return;
    }
    let tr = app.shell.language;
    let scale = app.shell.chrome_scale();
    egui::Area::new(egui::Id::unique("canvas_improve_controls"))
        .fixed_pos(rect.left_top() + egui::vec2(OVERLAY_MARGIN, OVERLAY_MARGIN) * scale)
        .order(egui::Order::Foreground)
        .fade_in(false)
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::section_bg(true))
                .corner_radius(CornerRadius::same((8.0 * scale).round() as u8))
                .inner_margin(Margin::same((5.0 * scale).round() as i8))
                .show(ui, |ui| {
                    ui.set_min_width(170.0 * scale);
                    ui.label(egui::RichText::new(tr.t("Improve geometry")).strong());
                    ui.spacing_mut().item_spacing.y = 3.0 * scale;
                    for command in improve_actions() {
                        menu::command_button(app, ui, tr.t(command.title()), command);
                    }
                });
        });
}

/// Sends pointer events to the active plugin map mode.
fn handle_plugin_mode_events(
    app: &mut RosmApp,
    rect: Rect,
    ui: &mut egui::Ui,
    response: &egui::Response,
    hover_pos: Option<egui::Pos2>,
    modifiers: rosm_core::plugin::Modifiers,
) {
    use rosm_core::plugin::MapModeEventKind as Kind;
    let pointer = response.interact_pointer_pos().or(hover_pos);
    if response.double_clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            app.dispatch_plugin_map_mode_event(
                Kind::DoubleClick,
                Some((pos.x, pos.y)),
                rect,
                1,
                modifiers,
            );
        }
        return;
    }
    if ui.input(|input| input.pointer.button_pressed(egui::PointerButton::Primary))
        && let Some(pos) = pointer.filter(|pos| rect.contains(*pos))
    {
        app.dispatch_plugin_map_mode_event(Kind::Press, Some((pos.x, pos.y)), rect, 1, modifiers);
    }
    if response.dragged_by(egui::PointerButton::Primary)
        && let Some(pos) = pointer
    {
        app.dispatch_plugin_map_mode_event(Kind::Drag, Some((pos.x, pos.y)), rect, 1, modifiers);
    }
    if ui.input(|input| input.pointer.button_released(egui::PointerButton::Primary))
        && let Some(pos) = pointer.filter(|pos| rect.contains(*pos))
    {
        app.dispatch_plugin_map_mode_event(Kind::Release, Some((pos.x, pos.y)), rect, 0, modifiers);
    } else if !response.dragged_by(egui::PointerButton::Primary)
        && !ui.input(|input| input.pointer.button_down(egui::PointerButton::Primary))
        && let Some(pos) = hover_pos
    {
        // A headless frame injects a pointer at the canvas centre just so the
        // status bar has a position; it must not overwrite a scripted plugin
        // gesture with a move the user never made. A scripted `cursor-at`
        // pointer is real and still dispatches.
        if app.headless && app.forced_pointer.is_none() {
            return;
        }
        app.dispatch_plugin_map_mode_event(Kind::Move, Some((pos.x, pos.y)), rect, 0, modifiers);
    }
}

/// The painted cursor of an active plugin map mode (ABI v2.3).
///
/// The sprite follows the mode's cursor name and turns to the answer's
/// `cursor_angle` while a preview is active; without a preview or angle it is
/// the default orientation, so the system cursor behaves as before.
fn plugin_map_cursor(app: &RosmApp) -> Option<MapCursor> {
    let active = app.plugin_mode.as_ref()?;
    let base = match active.mode.cursor.as_str() {
        "crosshair" => Base::Crosshair,
        _ => Base::Normal,
    };
    let angle = if app.plugin_preview.is_some() {
        app.plugin_cursor_angle
    } else {
        0.0
    };
    Some(MapCursor::new(base, None).rotated(angle))
}

/// The egui cursor a plugin map mode asks for.
fn plugin_cursor_icon(name: &str) -> egui::CursorIcon {
    match name {
        "default" => egui::CursorIcon::Default,
        "grab" => egui::CursorIcon::Grab,
        "grabbing" => egui::CursorIcon::Grabbing,
        "move" => egui::CursorIcon::Move,
        "pointer" => egui::CursorIcon::PointingHand,
        _ => egui::CursorIcon::Crosshair,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_zoom_controls_and_scale_sit_at_the_bottom_right() {
        let rect = Rect::from_min_size(egui::pos2(40.0, 60.0), egui::vec2(600.0, 400.0));
        let (controls, scale) = overlay_positions(rect, 50.0, 1.0);
        assert!((controls.x + ZOOM_CONTROLS_WIDTH + OVERLAY_MARGIN - rect.right()).abs() < 0.01);
        assert!((controls.y + ZOOM_CONTROLS_HEIGHT + OVERLAY_MARGIN - rect.bottom()).abs() < 0.01);
        assert!(
            scale.x < controls.x,
            "the scale ruler is left of the buttons"
        );
        assert!((scale.y + SCALE_HEIGHT + OVERLAY_MARGIN - rect.bottom()).abs() < 0.01);
        // At the 9 pt default everything in the corner shrinks by the same
        // factor: the overlay stays tucked into the bottom-right.
        let factor = crate::ui::theme::ui_scale(9.0);
        let (small_controls, small_scale) = overlay_positions(rect, 50.0, factor);
        assert!(
            (small_controls.x - rect.right() + (ZOOM_CONTROLS_WIDTH + OVERLAY_MARGIN) * factor)
                .abs()
                < 0.01
        );
        assert!(small_controls.x > controls.x && small_scale.y > scale.y);
        assert_eq!(
            overlay_reserved_rect_scaled(rect, factor).size(),
            overlay_reserved_rect(rect).size() * factor
        );
    }

    #[test]
    fn the_frame_hud_shows_its_values_only_when_enabled() {
        let mut app = select_app();
        app.perf.record_frame(
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(4),
            12_345,
        );
        let rect = select_rect();
        // The HUD is painted into the map painter, then a foreground Area
        // stands in for a context menu: the HUD text must come first in the
        // paint order, so the menu (and the cursor painted later) stay above.
        let mut paint = |hud: bool, level: crate::adaptive::Level| {
            app.perf.set_level(level);
            app.shell.performance.hud = hud;
            let ctx = egui::Context::default();
            ctx.begin_pass(egui::RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            });
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Background,
                egui::Id::unique("hud-test"),
            ));
            frame_hud(&app, &painter, rect);
            // A foreground layer stands in for the context menu: it paints
            // after every background layer shape.
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::unique("context-menu-test"),
            ))
            .text(
                rect.center(),
                egui::Align2::LEFT_TOP,
                "context menu",
                egui::FontId::proportional(12.0),
                egui::Color32::WHITE,
            );
            let mut output = ctx.end_pass();
            output.textures_delta.clear();
            let mut texts = Vec::new();
            let mut fills = Vec::new();
            fn walk(shape: &egui::Shape, out: &mut Vec<String>, fills: &mut Vec<egui::Color32>) {
                match shape {
                    egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                    egui::Shape::Rect(rect) => fills.push(rect.fill),
                    egui::Shape::Vec(shapes) => {
                        for shape in shapes {
                            walk(shape, out, fills);
                        }
                    }
                    _ => {}
                }
            }
            for clipped in &output.shapes {
                walk(&clipped.shape, &mut texts, &mut fills);
            }
            (texts, fills)
        };
        let (off, _) = paint(false, crate::adaptive::Level::Full);
        assert!(
            !off.iter()
                .any(|text| text.contains("ms") || text.contains("fps")),
            "the HUD is off by default: {off:?}"
        );
        // An active adaptive level no longer forces the HUD on.
        let (active, _) = paint(false, crate::adaptive::Level::NoLabels);
        assert!(
            !active.iter().any(|text| text.contains("LOD no labels")),
            "the adaptive level must not re-enable the HUD: {active:?}"
        );
        let (shown, fills) = paint(true, crate::adaptive::Level::NoLabels);
        assert!(
            shown
                .iter()
                .any(|text| text.contains("20.0 ms") && text.contains("50 fps")),
            "{shown:?}"
        );
        assert!(
            shown.iter().any(|text| text.contains("ui 4.0 ms")
                && text.contains("12k vtx")
                && text.contains("LOD no labels")),
            "{shown:?}"
        );
        // The HUD text is before the foreground context menu, and both the
        // HUD background and its text are semi-transparent.
        let hud = shown
            .iter()
            .position(|text| text.contains("50 fps"))
            .expect("the HUD text");
        let menu = shown
            .iter()
            .position(|text| text == "context menu")
            .unwrap_or_else(|| panic!("the context menu text in {shown:?}"));
        assert!(hud < menu, "the HUD must be painted under the menu");
        assert!(HUD_BG.a() < 255 && HUD_TEXT.a() < 255);
        assert!(
            fills.iter().any(|fill| *fill == HUD_BG),
            "the translucent HUD background is painted: {fills:?}"
        );
    }

    #[test]
    fn the_improve_panel_offers_the_geometry_commands_with_menu_enablement() {
        let actions = improve_actions();
        assert!(actions.contains(&Command::AlignInLine));
        assert!(actions.contains(&Command::AlignInCircle));
        assert!(actions.contains(&Command::Orthogonalize));

        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='10.0000' lon='20.0000'/>
              <node id='2' lat='10.0010' lon='20.0020'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
            </osm>"#,
        ));
        for command in actions {
            assert!(
                !menu::command_enabled(&app, command),
                "{command:?} with no selection"
            );
        }
        app.select_primitive(PrimitiveRef::Way(10));
        for command in actions {
            assert!(
                menu::command_enabled(&app, command),
                "{command:?} with a way selected"
            );
        }
    }

    fn select_app() -> RosmApp {
        RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='10.0000' lon='20.0000'/>\
               <node id='2' lat='10.0010' lon='20.0010'/>\
               <way id='10'><nd ref='1'/><nd ref='2'/></way>\
             </osm>",
        ))
    }

    fn select_rect() -> Rect {
        Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0))
    }

    #[test]
    fn the_plugin_cursor_rotates_only_while_a_preview_is_active() {
        let mut app = select_app();
        app.plugin_mode = Some(crate::app::ActivePluginMode {
            plugin_id: "probe".to_owned(),
            mode: rosm_core::plugin::MapMode {
                id: "m".to_owned(),
                name: "M".to_owned(),
                icon: "buildings".to_owned(),
                shortcut: None,
                cursor: "crosshair".to_owned(),
            },
            last_screen: None,
        });
        // No preview: the angle is ignored and the cursor stays unrotated.
        app.plugin_cursor_angle = 12.3;
        assert_eq!(plugin_map_cursor(&app).unwrap().rotation, 0.0);
        // A preview carries the angle to the cursor painter.
        app.plugin_preview = Some(rosm_core::plugin::MapModePreview {
            nodes: vec![(10.0, 20.0)],
            ..Default::default()
        });
        let cursor = plugin_map_cursor(&app).unwrap();
        assert_eq!(cursor.rotation, 12.3);
        assert_eq!(cursor.base, Base::Crosshair);
        // The default 0 restores the upright sprite.
        app.plugin_cursor_angle = 0.0;
        assert_eq!(plugin_map_cursor(&app).unwrap().rotation, 0.0);
    }

    #[test]
    fn a_failed_sprite_paint_requests_the_system_cursor() {
        let mut app = select_app();
        app.shell.tool = Tool::Select;
        let ctx = egui::Context::default();
        let painter = ctx.layer_painter(egui::LayerId::background());
        let cursor = MapCursor::new(Base::Normal, Some(Overlay::Selection));
        // Force the artwork lookup to fail: nothing is painted.
        let painted =
            crate::cursor::paint_with_loader(&painter, cursor, egui::pos2(10.0, 10.0), |_| None);
        assert!(!painted);
        // Hiding the system pointer without a sprite would leave no cursor at
        // all, so the ordinary tool icon is requested instead.
        assert_eq!(cursor_request(&app, painted), Some(egui::CursorIcon::Grab));
        // Only a sprite that really painted hides the system pointer.
        assert_eq!(cursor_request(&app, true), Some(egui::CursorIcon::None));
    }

    #[test]
    fn pressing_a_way_drags_every_node_of_it() {
        let mut app = select_app();
        let rect = select_rect();
        app.map.fit_bounds(rect, 9.999, 19.999, 10.002, 20.002);
        let mid = app.map.screen_pos(rect, 10.0005, 20.0005);
        let candidate =
            SelectCandidate::pick(&app.map, rect, mid, app.data()).expect("the segment is picked");
        assert!(matches!(candidate, SelectCandidate::Way(10, _)));
        let before: Vec<(f64, f64)> = app
            .data()
            .way(10)
            .unwrap()
            .nodes
            .iter()
            .map(|id| {
                let node = app.data().node(*id).unwrap();
                (node.lat, node.lon)
            })
            .collect();
        let undo = app.editor.undo_len();
        let press = SelectPress {
            start: mid,
            candidate: Some(candidate),
            shift: false,
            ctrl: false,
            alt: false,
        };
        begin_select_move(&mut app, rect, candidate, press);
        {
            let drag = app.drag.as_mut().expect("a drag started");
            assert_eq!(drag.nodes, vec![1, 2], "the whole way is the drag target");
            drag.update(mid + egui::vec2(24.0, 0.0));
            let preview = drag.preview(&app.shell.selection);
            assert!(preview.offset(1).length() > 0.0);
            assert!(preview.offset(2).length() > 0.0);
        }
        app.commit_drag(rect);
        assert_eq!(app.editor.undo_len(), undo + 1, "one undoable move");
        let after: Vec<(f64, f64)> = app
            .data()
            .way(10)
            .unwrap()
            .nodes
            .iter()
            .map(|id| {
                let node = app.data().node(*id).unwrap();
                (node.lat, node.lon)
            })
            .collect();
        let delta = (after[0].0 - before[0].0, after[0].1 - before[0].1);
        assert!(
            delta.0.abs() > 1e-12 || delta.1.abs() > 1e-12,
            "the way moved"
        );
        for (moved, original) in after.iter().zip(&before) {
            assert!((moved.0 - original.0 - delta.0).abs() < 1e-12);
            assert!((moved.1 - original.1 - delta.1).abs() < 1e-12);
        }
        // The delta is the pointer's own movement since the press, applied to
        // every node: the first node does not jump onto the cursor.
        let press_geo = app.map.lat_lon_at(rect, mid);
        let cursor_geo = app.map.lat_lon_at(rect, mid + egui::vec2(24.0, 0.0));
        let pointer_delta = (cursor_geo.0 - press_geo.0, cursor_geo.1 - press_geo.1);
        for (moved, original) in after.iter().zip(&before) {
            assert!((moved.0 - original.0 - pointer_delta.0).abs() < 1e-9);
            assert!((moved.1 - original.1 - pointer_delta.1).abs() < 1e-9);
        }
        let first = app.data().node(1).unwrap();
        let jump = ((first.lat - cursor_geo.0).powi(2) + (first.lon - cursor_geo.1).powi(2)).sqrt();
        assert!(
            jump > 1e-5,
            "the first node snapped onto the cursor instead of following the pointer delta"
        );
        assert!(app.editor.undo());
        let restored: Vec<(f64, f64)> = app
            .data()
            .way(10)
            .unwrap()
            .nodes
            .iter()
            .map(|id| {
                let node = app.data().node(*id).unwrap();
                (node.lat, node.lon)
            })
            .collect();
        assert_eq!(restored, before);
    }

    #[test]
    fn pressing_a_node_drags_only_that_node() {
        let mut app = select_app();
        let rect = select_rect();
        app.map.fit_bounds(rect, 9.999, 19.999, 10.002, 20.002);
        let node_pos = app.map.screen_pos(rect, 10.0, 20.0);
        let candidate = SelectCandidate::pick(&app.map, rect, node_pos, app.data())
            .expect("the node is picked");
        assert_eq!(candidate, SelectCandidate::Node(1));
        let press = SelectPress {
            start: node_pos,
            candidate: Some(candidate),
            shift: false,
            ctrl: false,
            alt: false,
        };
        begin_select_move(&mut app, rect, candidate, press);
        let other = (
            app.data().node(2).unwrap().lat,
            app.data().node(2).unwrap().lon,
        );
        {
            let drag = app.drag.as_mut().expect("a drag started");
            assert_eq!(drag.nodes, vec![1]);
            drag.update(node_pos + egui::vec2(20.0, 10.0));
            let preview = drag.preview(&app.shell.selection);
            assert!(preview.offset(1).length() > 0.0);
            assert_eq!(preview.offset(2), egui::Vec2::ZERO);
        }
        app.commit_drag(rect);
        assert!(
            app.data().node(1).unwrap().lat != 10.0 || app.data().node(1).unwrap().lon != 20.0,
            "the grabbed node moved"
        );
        assert_eq!(
            (
                app.data().node(2).unwrap().lat,
                app.data().node(2).unwrap().lon
            ),
            other,
            "the other node of the way stays"
        );
    }

    #[test]
    fn right_drag_pans_and_never_starts_a_rubber_band() {
        // A right-button drag is a pan, whatever else is held.
        assert_eq!(drag_intent(false, true), DragIntent::Pan);
        // Even with the primary button also down, the pan wins and the tool
        // never sees the drag.
        assert_eq!(drag_intent(true, true), DragIntent::Pan);
        // Only a primary drag runs the tool (select box, move, draw).
        assert_eq!(drag_intent(true, false), DragIntent::Tool);
        assert_eq!(drag_intent(false, false), DragIntent::None);
    }

    #[test]
    fn the_preview_circle_stays_finite_at_the_zoom_extremes() {
        let mut app = select_app();
        let rect = select_rect();
        app.map.center_lat = 10.0;
        app.map.center_lon = 20.0;
        let circle = rosm_core::plugin::PreviewCircle {
            center: (10.0, 20.0),
            radius_m: 1.0e7,
        };
        for zoom in [crate::map::MapView::MIN_ZOOM, crate::map::MapView::MAX_ZOOM] {
            app.map.zoom = zoom;
            let (center, radius) = app.plugin_circle_screen(rect, &circle);
            assert!(
                center.x.is_finite() && center.y.is_finite(),
                "{center:?} at zoom {zoom}"
            );
            assert!(
                radius.is_finite() && radius >= 0.0,
                "{radius} at zoom {zoom}"
            );
        }
    }

    #[test]
    fn a_press_on_a_node_that_is_deleted_before_release_moves_nothing() {
        use rosm_core::editor::Primitive;
        let mut app = select_app();
        let rect = select_rect();
        app.map.fit_bounds(rect, 9.999, 19.999, 10.002, 20.002);
        let pos = app.map.screen_pos(rect, 10.0, 20.0);
        let candidate =
            SelectCandidate::pick(&app.map, rect, pos, app.data()).expect("the node is picked");
        assert_eq!(candidate.primitive(), crate::osm::PrimitiveRef::Node(1));
        let press = SelectPress {
            start: pos,
            candidate: Some(candidate),
            shift: false,
            ctrl: false,
            alt: false,
        };
        // The node vanishes between press and release.
        app.editor
            .delete_detaching(&[Primitive::Node(1)], false)
            .unwrap();
        begin_select_move(&mut app, rect, candidate, press);
        if let Some(drag) = app.drag.as_mut() {
            drag.update(pos + egui::vec2(40.0, 0.0));
        }
        let undo = app.editor.undo_len();
        app.commit_drag(rect);
        assert_eq!(app.editor.undo_len(), undo, "a vanished node is not moved");
    }
}
