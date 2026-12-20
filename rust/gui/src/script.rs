//! A tiny scripted-edit language.
//!
//! It drives the same `RosmApp` methods the canvas and inspector use, so a
//! headless screenshot (or a unit test) can reach a real editing state without
//! synthesising pointer events. One command per line; `#` starts a comment.
//!
//! ```text
//! draw-begin
//! draw-node node:-128338          # snap to an existing node
//! draw-at 52.8999 8.4050          # create a node at lat/lon
//! draw-end                       # create the way and select it
//! tag highway residential
//! move-node node:-128339 52.9016 8.4059
//! ```

use crate::app::RosmApp;
use crate::osm::PrimitiveRef;
use crate::tags::{MultiTagEdit, TagEdit, TagField, TagOp};
use crate::ui::Tool;

/// One executed script line and how long it took.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptTiming {
    /// 1-based source line.
    pub line: usize,
    /// The command as written (without the indentation).
    pub command: String,
    pub elapsed: std::time::Duration,
}

/// Runs every command in `script`, stopping at the first error.
pub fn run_script(app: &mut RosmApp, script: &str) -> Result<(), String> {
    run_script_timed(app, script).map(|_| ())
}

/// Runs every command in `script` and reports one timing per executed command.
/// Comments and blank lines are skipped.
pub fn run_script_timed(
    app: &mut RosmApp,
    script: &str,
) -> Result<Vec<ScriptTiming>, String> {
    let mut timings = Vec::new();
    run_script_profiled(app, script, |timing| timings.push(timing.clone()))?;
    Ok(timings)
}

/// Like [`run_script_timed`], but calls `on_step` as each command finishes so
/// a long session still prints its timings when a later command fails.
pub fn run_script_profiled(
    app: &mut RosmApp,
    script: &str,
    mut on_step: impl FnMut(&ScriptTiming),
) -> Result<(), String> {
    for (number, line) in script.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (command, rest) = match line.split_once(char::is_whitespace) {
            Some((command, rest)) => (command, rest.trim()),
            None => (line, ""),
        };
        let start = std::time::Instant::now();
        run_command(app, command, rest)
            .map_err(|error| format!("script line {}: {error}", number + 1))?;
        on_step(&ScriptTiming {
            line: number + 1,
            command: line.to_owned(),
            elapsed: start.elapsed(),
        });
    }
    Ok(())
}

fn run_command(app: &mut RosmApp, command: &str, rest: &str) -> Result<(), String> {
    match command {
        "select" => {
            let primitive = parse_primitive(rest)?;
            if !app.select_primitive(primitive) {
                return Err(format!("{} is not in the data", primitive.label()));
            }
        }
        "select-add" => {
            let primitive = parse_primitive(rest)?;
            if !app.add_to_selection(primitive) {
                return Err(format!("{} is not in the data", primitive.label()));
            }
        }
        "view" => {
            let mut parts = rest.split_whitespace();
            let lat = parts
                .next()
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| "view needs LAT LON ZOOM".to_owned())?;
            let lon = parts
                .next()
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| "view needs LAT LON ZOOM".to_owned())?;
            let zoom = parts
                .next()
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| "view needs LAT LON ZOOM".to_owned())?;
            app.set_view(lat, lon, zoom);
        }
        "clear" => app.clear_selection(),
        "click" => {
            // click LAT LON [TIMES]: queue canvas clicks at a point; they run
            // on the first painted frame, when the map rectangle is known.
            let mut parts = rest.split_whitespace();
            let lat = parse_f64(parts.next(), "latitude")?;
            let lon = parse_f64(parts.next(), "longitude")?;
            let times = match parts.next() {
                Some(text) => text
                    .parse::<usize>()
                    .map_err(|_| "click TIMES is not a number".to_owned())?,
                None => 1,
            };
            for _ in 0..times {
                app.queue_canvas_click(lat, lon);
            }
        }
        "purge" => app.purge_deleted(),
        "paste-source" => app.paste_clipboard_at_source(),
        "jump-dialog" => {
            app.open_jump_dialog();
            if !rest.is_empty() {
                let mut parts = rest.split_whitespace();
                if let Some(lat) = parts.next() {
                    app.shell.jump_lat = lat.to_owned();
                }
                if let Some(lon) = parts.next() {
                    app.shell.jump_lon = lon.to_owned();
                }
            }
        }
        "jump" => {
            let (lat, lon) = parse_lat_lon(rest)?;
            app.shell.jump_lat = lat.to_string();
            app.shell.jump_lon = lon.to_string();
            app.jump_to_position();
        }
        "fullscreen" => app.shell.fullscreen = !app.shell.fullscreen,
        "select-all" => app.select_all(),
        "invert-selection" => app.invert_selection(),
        "select-search" => {
            // select-search EXPRESSION [add]
            let mut parts: Vec<&str> = rest.split_whitespace().collect();
            let additive = parts.last().is_some_and(|part| *part == "add");
            if additive {
                parts.pop();
            }
            let expression = parts.join(" ");
            if expression.is_empty() {
                return Err("select-search needs a search expression".to_owned());
            }
            app.shell.search_query = expression;
            app.open_search();
            if let Some(error) = &app.shell.search_error {
                return Err(format!("search expression is invalid: {error}"));
            }
            app.select_search_results(additive);
        }
        "select-way-node" => {
            // select-way-node way:ID NODE_INDEX (keeps the way selected)
            let mut parts = rest.split_whitespace();
            let primitive = parse_primitive(parts.next().unwrap_or_default())?;
            let PrimitiveRef::Way(way) = primitive else {
                return Err(format!("{} is not a way", primitive.label()));
            };
            let index: usize = parts
                .next()
                .ok_or_else(|| "missing node index".to_owned())?
                .parse()
                .map_err(|_| "node index is not a number".to_owned())?;
            let node = app
                .data()
                .way(way)
                .and_then(|target| target.nodes.get(index).copied())
                .ok_or_else(|| format!("way {way} has no node at index {index}"))?;
            if !crate::osm::is_live(app.data(), PrimitiveRef::Node(node)) {
                return Err(format!("node {node} is not in the data"));
            }
            app.shell
                .selection
                .set_many(vec![PrimitiveRef::Way(way), PrimitiveRef::Node(node)]);
            app.reload_tags();
        }
        "tool" => app.shell.tool = parse_tool(rest)?,
        // Place the pointer for a headless screenshot and pick the tool whose
        // cursor it should show. Without `cursor-at` no map cursor is drawn.
        "cursor-at" => app.forced_pointer = Some(parse_forced_pointer(rest)?),
        "cursor-off" => app.forced_pointer = None,
        "cursor-mode" => {
            app.shell.tool = match rest.trim() {
                "select" => Tool::Select,
                "draw" => Tool::Add,
                other => return Err(format!("cursor-mode needs select or draw, got {other:?}")),
            };
        }
        "cursor-modifiers" => app.forced_modifiers = parse_forced_modifiers(rest)?,
        "draw-begin" => {
            app.draft.cancel();
        }
        "draw-from" => {
            let mut parts = rest.split_whitespace();
            let primitive = parse_primitive(parts.next().unwrap_or_default())?;
            let PrimitiveRef::Way(way) = primitive else {
                return Err(format!("{} is not a way", primitive.label()));
            };
            app.start_way_extension(way, matches!(parts.next(), Some("start")));
        }
        "draw-node" => {
            let id = parse_node(rest)?;
            app.draw_way_add(0.0, 0.0, Some(id));
        }
        "draw-at" => {
            let (lat, lon) = parse_lat_lon(rest)?;
            app.draw_way_add(lat, lon, None);
        }
        "add-node" => {
            let (lat, lon) = parse_lat_lon(rest)?;
            app.draw_node_at(lat, lon);
        }
        "draw-end" => app.finish_way(),
        "follow" => app.follow_line(),
        "select-way-nodes" => {
            let primitive = parse_primitive(rest)?;
            let PrimitiveRef::Way(way) = primitive else {
                return Err(format!("{} is not a way", primitive.label()));
            };
            app.select_way_nodes(way);
        }
        "align-line" => app.align_selected_nodes(true),
        "create-circle" => app.create_circle_from_selection(),
        "orthogonalize" => app.orthogonalize_selected_ways(),
        "align-circle" => app.align_selected_nodes(false),
        "multipolygon" => app.create_multipolygon_from_selection(),
        "join-areas" => app.join_areas_from_selection(),
        "simplify" => {
            if rest.is_empty() {
                app.open_simplify_dialog();
            } else {
                let threshold = parse_f64(Some(rest), "maximum error")?;
                app.simplify_selected_ways(threshold);
            }
        }
        "simplify-apply" => app.apply_simplify_dialog(),
        "distribute" => app.distribute_selection(),
        "mirror" => app.mirror_selection(),
        "rotate" => {
            let degrees = parse_f64(Some(rest), "angle")?;
            app.rotate_selection(degrees);
        }
        "scale" => {
            let factor = parse_f64(Some(rest), "scale factor")?;
            app.scale_selection(factor);
        }
        "draw-cancel" => app.cancel_draw(),
        // The Escape key's command, for screenshots of the post-Esc state.
        "escape" => app.run_command(
            crate::ui::shortcuts::Command::Escape,
            &egui::Context::default(),
        ),
        "lasso" => {
            // lasso LAT LON LAT LON ...
            let mut parts = rest.split_whitespace();
            loop {
                let Some(lat) = parts.next() else { break };
                let lat: f64 = lat
                    .parse()
                    .map_err(|_| "lasso latitude is not a number".to_owned())?;
                let lon = parse_f64(parts.next(), "longitude")?;
                app.lasso_add(lat, lon);
            }
        }
        "lasso-end" => app.lasso_finish(rest.trim() == "add"),
        "lasso-cancel" => app.lasso_cancel(),
        "select-box" => {
            // select-box MINX MINY MAXX MAXY (canvas points; for screenshots)
            let mut parts = rest.split_whitespace();
            let mut number = |what: &str| -> Result<f32, String> {
                parts
                    .next()
                    .ok_or_else(|| format!("select-box needs {what}"))?
                    .parse()
                    .map_err(|_| format!("select-box {what} is not a number"))
            };
            let x1 = number("MINX")?;
            let y1 = number("MINY")?;
            let x2 = number("MAXX")?;
            let y2 = number("MAXY")?;
            let min = egui::pos2(x1, y1);
            let max = egui::pos2(x2, y2);
            let mut select_box = crate::tools::SelectBox::new(min, false, false);
            select_box.update(max);
            app.select_box = Some(select_box);
        }
        "parallel-way" => {
            // parallel-way way:ID DLAT DLON
            let mut parts = rest.split_whitespace();
            let primitive = parse_primitive(parts.next().unwrap_or_default())?;
            let PrimitiveRef::Way(way) = primitive else {
                return Err(format!("{} is not a way", primitive.label()));
            };
            let dlat = parse_f64(parts.next(), "latitude delta")?;
            let dlon = parse_f64(parts.next(), "longitude delta")?;
            app.parallel_way_at(way, dlat, dlon);
        }
        "extrude" => {
            // extrude way:ID SEGMENT DLAT DLON
            let mut parts = rest.split_whitespace();
            let primitive = parse_primitive(parts.next().unwrap_or_default())?;
            let PrimitiveRef::Way(way) = primitive else {
                return Err(format!("{} is not a way", primitive.label()));
            };
            let segment = parts
                .next()
                .ok_or_else(|| "missing segment index".to_owned())?
                .parse()
                .map_err(|_| "segment index is not a number".to_owned())?;
            let dlat = parse_f64(parts.next(), "latitude delta")?;
            let dlon = parse_f64(parts.next(), "longitude delta")?;
            app.extrude_segment_at(way, segment, dlat, dlon);
        }
        // extrude-preview way:ID SEGMENT DX DY [free]
        // extrude-commit  way:ID SEGMENT DX DY [free]
        // A canvas-point drag from the segment midpoint, resolved on the first
        // painted frame; `free` is the Ctrl/Shift case.
        "extrude-preview" | "extrude-commit" => {
            let commit = command == "extrude-commit";
            let mut parts = rest.split_whitespace();
            let primitive = parse_primitive(parts.next().unwrap_or_default())?;
            let PrimitiveRef::Way(way) = primitive else {
                return Err(format!("{} is not a way", primitive.label()));
            };
            let segment = parts
                .next()
                .ok_or_else(|| "missing segment index".to_owned())?
                .parse()
                .map_err(|_| "segment index is not a number".to_owned())?;
            let dx = parse_f64(parts.next(), "x offset")? as f32;
            let dy = parse_f64(parts.next(), "y offset")? as f32;
            let free = matches!(parts.next(), Some("free"));
            app.queue_extrude_drag(way, segment, egui::vec2(dx, dy), free, commit);
        }
        "accuracy" => {
            // accuracy node:ID LAT LON (snaps to a nearby node or segment)
            let mut parts = rest.split_whitespace();
            let primitive = parse_primitive(parts.next().unwrap_or_default())?;
            let PrimitiveRef::Node(node) = primitive else {
                return Err(format!("{} is not a node", primitive.label()));
            };
            let lat = parse_f64(parts.next(), "latitude")?;
            let lon = parse_f64(parts.next(), "longitude")?;
            app.accuracy_move_node(node, lat, lon);
        }
        "insert" => {
            // insert way:ID SEGMENT LAT LON
            let mut parts = rest.split_whitespace();
            let primitive = parse_primitive(parts.next().unwrap_or_default())?;
            let PrimitiveRef::Way(way) = primitive else {
                return Err(format!("{} is not a way", primitive.label()));
            };
            let segment = parts
                .next()
                .ok_or_else(|| "missing segment index".to_owned())?
                .parse()
                .map_err(|_| "segment index is not a number".to_owned())?;
            let lat = parse_f64(parts.next(), "latitude")?;
            let lon = parse_f64(parts.next(), "longitude")?;
            app.insert_node_into_segment(way, segment, lat, lon);
        }
        "tag" => {
            let (key, value) = split_key_value(rest)?;
            let primitive = selected(app)?;
            app.apply_tag_edit(TagEdit {
                primitive,
                ops: vec![TagOp::Set {
                    key: key.to_owned(),
                    value: value.to_owned(),
                }],
            });
        }
        "tag-focus" => {
            // tag-focus key TEXT | tag-focus value KEY TEXT
            let (field, text) = rest
                .split_once(char::is_whitespace)
                .map(|(field, text)| (field, text.trim()))
                .unwrap_or((rest, ""));
            let rows = app.tags.rows.len();
            match field {
                "key" => {
                    app.tags.new_key = text.to_owned();
                    app.pending_tag_focus = Some((rows, TagField::Key));
                }
                "value" => {
                    let (key, value) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
                    app.tags.new_key = key.to_owned();
                    app.tags.new_value = value.trim().to_owned();
                    app.pending_tag_focus = Some((rows, TagField::Value));
                }
                other => return Err(format!("tag-focus field {other:?} is not key or value")),
            }
        }
        "multi-tag" => {
            let (key, value) = split_key_value(rest)?;
            let primitives = app.shell.selection.items().to_vec();
            app.apply_multi_tag_edit(MultiTagEdit {
                primitives,
                key: key.to_owned(),
                value: Some(value.to_owned()),
            });
        }
        "untag" => {
            let primitive = selected(app)?;
            app.apply_tag_edit(TagEdit {
                primitive,
                ops: vec![TagOp::Remove {
                    key: rest.to_owned(),
                }],
            });
        }
        "move-node" => {
            let mut parts = rest.split_whitespace();
            let primitive = parse_primitive(parts.next().unwrap_or_default())?;
            let PrimitiveRef::Node(id) = primitive else {
                return Err(format!("{} is not a node", primitive.label()));
            };
            let lat = parse_f64(parts.next(), "latitude")?;
            let lon = parse_f64(parts.next(), "longitude")?;
            app.move_node_to(id, lat, lon);
        }
        "move-selection" => {
            let mut parts = rest.split_whitespace();
            let dlat = parse_f64(parts.next(), "latitude delta")?;
            let dlon = parse_f64(parts.next(), "longitude delta")?;
            app.move_selection_by(dlat, dlon);
        }
        "set-coords" => {
            let (lat, lon) = parse_lat_lon(rest)?;
            app.set_selection_coordinates(lat, lon);
        }
        "delete" => {
            let primitive = parse_primitive(rest)?;
            app.delete_primitive(primitive);
        }
        "delete-refs" => {
            let primitive = parse_primitive(rest)?;
            app.delete_primitive_with_references(primitive);
        }
        "delete-segment" => {
            // delete-segment way:ID INDEX
            let mut parts = rest.split_whitespace();
            let primitive = parse_primitive(parts.next().unwrap_or_default())?;
            let PrimitiveRef::Way(way) = primitive else {
                return Err(format!("{} is not a way", primitive.label()));
            };
            let segment = parts
                .next()
                .ok_or_else(|| "missing segment index".to_owned())?
                .parse()
                .map_err(|_| "segment index is not a number".to_owned())?;
            app.delete_way_segment(way, segment);
        }
        "split" => app.split_selected_way(),
        "combine" => app.combine_selected_ways(),
        "close-way" => app.close_selected_way(),
        "reverse" => app.reverse_selected_ways(),
        "merge-nodes" => app.merge_selected_nodes(),
        "join-node" => {
            // join-node node:ID way:ID SEGMENT [move]
            let mut parts = rest.split_whitespace();
            let node = parse_node(parts.next().unwrap_or_default())?;
            let primitive = parse_primitive(parts.next().unwrap_or_default())?;
            let PrimitiveRef::Way(way) = primitive else {
                return Err(format!("{} is not a way", primitive.label()));
            };
            let segment = parts
                .next()
                .ok_or_else(|| "missing segment index".to_owned())?
                .parse()
                .map_err(|_| "segment index is not a number".to_owned())?;
            let move_node = matches!(parts.next(), Some("move"));
            app.join_node_to_way_at(node, way, segment, move_node);
        }
        "unglue" => {
            let way = if rest.is_empty() {
                None
            } else {
                let primitive = parse_primitive(rest)?;
                let PrimitiveRef::Way(way) = primitive else {
                    return Err(format!("{} is not a way", primitive.label()));
                };
                Some(way)
            };
            match way {
                Some(way) => app.unglue_node_from_way(way),
                None => app.unglue_selected_node(),
            }
        }
        "unjoin" => {
            let primitive = parse_primitive(rest)?;
            let PrimitiveRef::Way(way) = primitive else {
                return Err(format!("{} is not a way", primitive.label()));
            };
            app.unjoin_nodes_from_way(way);
        }
        "undo" => app.undo(),
        "redo" => app.redo(),
        "history" => app.open_history(),
        "inspect" => app.open_inspect(),
        "history-to" => {
            let position: usize = rest
                .parse()
                .map_err(|_| "history position is not a number".to_owned())?;
            app.go_to_history(position);
        }
        "copy" => app.copy_selection(),
        "paste" => app.paste_clipboard(),
        "duplicate" => app.duplicate_selection(),
        "search" => {
            app.shell.search_query = rest.to_owned();
            app.open_search();
            app.remember_search();
        }
        "search-select" => app.select_search_results(rest.trim() == "add"),
        "relation-edit" => {
            let primitive = parse_primitive(rest)?;
            let PrimitiveRef::Relation(id) = primitive else {
                return Err(format!("{} is not a relation", primitive.label()));
            };
            app.open_relation_editor(id);
        }
        "relation-edit-selected" => {
            let Some(PrimitiveRef::Relation(id)) = app.shell.selection.single() else {
                return Err("select exactly one relation first".to_owned());
            };
            app.open_relation_editor(id);
        }
        "relation-close" => app.shell.relation_editor.close(),
        "preset" => {
            app.shell.preset_query = rest.to_owned();
            app.open_presets();
        }
        "preset-form" => {
            // Open the preset search with QUERY and the form of its first
            // match, for screenshots of a preset's nested form fields.
            app.shell.preset_query = rest.to_owned();
            app.open_presets();
            let item = app
                .presets
                .search(rest)
                .into_iter()
                .next()
                .cloned()
                .ok_or_else(|| format!("no preset matches {rest:?}"))?;
            app.preset_form = Some(crate::ui::presets::PresetForm::new(app, item));
        }
        "preset-xml" => {
            app.load_preset_file(std::path::Path::new(rest.trim()))?;
        }
        "preset-apply" => {
            app.ensure_presets();
            let item = app
                .presets
                .search(rest)
                .into_iter()
                .next()
                .cloned()
                .ok_or_else(|| format!("no preset matches {rest:?}"))?;
            app.apply_preset_item(&item, &std::collections::HashMap::new());
        }
        "gpx" => {
            let index = app.layers.import_gpx(std::path::Path::new(rest.trim()))?;
            crate::layer_dock::place_new_layer(app, crate::layer_dock::LayerRef::Extra(index));
        }
        "gpx-color" => {
            // gpx-color LAYER single|speed|elevation|time
            let mut parts = rest.split_whitespace();
            let index = parse_index(parts.next(), "gpx-color needs LAYER MODE")?;
            let mode = parts
                .next()
                .and_then(crate::gpx::GpxColorMode::from_id)
                .ok_or_else(|| "gpx-color MODE is single, speed, elevation or time".to_owned())?;
            gpx_layer(app, index)?.color_mode = mode;
        }
        "gpx-select-track" => {
            let mut parts = rest.split_whitespace();
            let index = parse_index(parts.next(), "gpx-select-track needs LAYER TRACK")?;
            let track = parse_index(parts.next(), "gpx-select-track needs LAYER TRACK")?;
            gpx_layer(app, index)?.select_track(track);
        }
        "gpx-profile" => {
            // gpx-profile LAYER on|off
            let mut parts = rest.split_whitespace();
            let index = parse_index(parts.next(), "gpx-profile needs LAYER on|off")?;
            let open = !matches!(parts.next(), Some("off" | "false" | "0") | None);
            let layer = gpx_layer(app, index)?;
            layer.profile_open = open;
            layer.refresh_profile();
        }
        "gpx-profile-hover" => {
            // gpx-profile-hover LAYER DISTANCE_METRES
            let mut parts = rest.split_whitespace();
            let index = parse_index(parts.next(), "gpx-profile-hover needs LAYER DISTANCE")?;
            let distance: f64 = parts
                .next()
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| "gpx-profile-hover DISTANCE is not a number".to_owned())?;
            let layer = gpx_layer(app, index)?;
            if layer.profile.hover(distance).is_none() {
                return Err("the selected track has no profile points".to_owned());
            }
        }
        "gpx-profile-zoom" => {
            // gpx-profile-zoom LAYER FACTOR [CENTER_METRES]
            let mut parts = rest.split_whitespace();
            let index = parse_index(parts.next(), "gpx-profile-zoom needs LAYER FACTOR")?;
            let factor: f64 = parts
                .next()
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| "gpx-profile-zoom FACTOR is not a number".to_owned())?;
            let layer = gpx_layer(app, index)?;
            let center = parts
                .next()
                .and_then(|value| value.parse::<f64>().ok())
                .unwrap_or(layer.profile.center);
            layer.profile.zoom_at(center, factor);
        }
        "gpx-split" => {
            // gpx-split LAYER TRACK SEGMENT POINT
            let mut parts = rest.split_whitespace();
            let index = parse_index(parts.next(), "gpx-split needs LAYER TRACK SEGMENT POINT")?;
            let track = parse_index(parts.next(), "gpx-split needs LAYER TRACK SEGMENT POINT")?;
            let segment = parse_index(parts.next(), "gpx-split needs LAYER TRACK SEGMENT POINT")?;
            let point = parse_index(parts.next(), "gpx-split needs LAYER TRACK SEGMENT POINT")?;
            if !gpx_layer(app, index)?.split_track(track, segment, point) {
                return Err("gpx-split: the point is out of range".to_owned());
            }
        }
        "gpx-merge-tracks" => {
            // gpx-merge-tracks LAYER FIRST SECOND
            let mut parts = rest.split_whitespace();
            let index = parse_index(parts.next(), "gpx-merge-tracks needs LAYER FIRST SECOND")?;
            let first = parse_index(parts.next(), "gpx-merge-tracks needs LAYER FIRST SECOND")?;
            let second = parse_index(parts.next(), "gpx-merge-tracks needs LAYER FIRST SECOND")?;
            if !gpx_layer(app, index)?.merge_tracks(first, second) {
                return Err("gpx-merge-tracks: no such tracks".to_owned());
            }
        }
        "gpx-reverse" => {
            // gpx-reverse LAYER TRACK
            let mut parts = rest.split_whitespace();
            let index = parse_index(parts.next(), "gpx-reverse needs LAYER TRACK")?;
            let track = parse_index(parts.next(), "gpx-reverse needs LAYER TRACK")?;
            if !gpx_layer(app, index)?.reverse_track(track) {
                return Err("gpx-reverse: no such track".to_owned());
            }
        }
        "gpx-delete-track" => {
            // gpx-delete-track LAYER TRACK
            let mut parts = rest.split_whitespace();
            let index = parse_index(parts.next(), "gpx-delete-track needs LAYER TRACK")?;
            let track = parse_index(parts.next(), "gpx-delete-track needs LAYER TRACK")?;
            if !gpx_layer(app, index)?.delete_track(track) {
                return Err("gpx-delete-track: no such track".to_owned());
            }
        }
        "gpx-delete-points" => {
            // gpx-delete-points LAYER TRACK SEGMENT START END
            let mut parts = rest.split_whitespace();
            let index =
                parse_index(parts.next(), "gpx-delete-points needs LAYER TRACK SEGMENT START END")?;
            let track =
                parse_index(parts.next(), "gpx-delete-points needs LAYER TRACK SEGMENT START END")?;
            let segment =
                parse_index(parts.next(), "gpx-delete-points needs LAYER TRACK SEGMENT START END")?;
            let start =
                parse_index(parts.next(), "gpx-delete-points needs LAYER TRACK SEGMENT START END")?;
            let end =
                parse_index(parts.next(), "gpx-delete-points needs LAYER TRACK SEGMENT START END")?;
            if gpx_layer(app, index)?.delete_points(track, segment, start..end) == 0 {
                return Err("gpx-delete-points: the range is empty".to_owned());
            }
        }
        "gpx-thin" => {
            // gpx-thin LAYER TRACK METRES
            let mut parts = rest.split_whitespace();
            let index = parse_index(parts.next(), "gpx-thin needs LAYER TRACK METRES")?;
            let track = parse_index(parts.next(), "gpx-thin needs LAYER TRACK METRES")?;
            let metres: f64 = parts
                .next()
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| "gpx-thin METRES is not a number".to_owned())?;
            if gpx_layer(app, index)?.thin_track(track, metres) == 0 {
                return Err("gpx-thin removed nothing".to_owned());
            }
        }
        "gpx-undo" => {
            let index = parse_index(rest.split_whitespace().next(), "gpx-undo needs LAYER")?;
            if !gpx_layer(app, index)?.undo_edit() {
                return Err("gpx-undo: nothing to undo".to_owned());
            }
        }
        "gpx-redo" => {
            let index = parse_index(rest.split_whitespace().next(), "gpx-redo needs LAYER")?;
            if !gpx_layer(app, index)?.redo_edit() {
                return Err("gpx-redo: nothing to redo".to_owned());
            }
        }
        "gpx-merge" => {
            let index = rest
                .trim()
                .parse::<usize>()
                .map_err(|_| "gpx-merge needs a layer index".to_owned())?;
            app.open_gpx_merge_dialog(index);
        }
        "imagery" => {
            let index = app
                .layers
                .add_imagery_with(rest.trim(), std::rc::Rc::new(NoTileFetcher))?;
            crate::layer_dock::place_new_layer(app, crate::layer_dock::LayerRef::Extra(index));
        }
        "imagery-solid" => {
            // imagery-solid [#rrggbb]: a local synthetic tile layer for docs
            // shots, so the tile info and grid render without a network.
            let rgba = parse_hex_rgba(rest.trim()).unwrap_or([90, 130, 170, 255]);
            let index = app.layers.add_imagery_with(
                "https://synthetic.test/{z}/{x}/{y}.png",
                std::rc::Rc::new(SolidTileFetcher::new(rgba)),
            )?;
            if let crate::layers::Layer::Imagery(imagery) = &mut app.layers.items[index] {
                imagery.attribution = "© Synthetic tile source".to_owned();
            }
            crate::layer_dock::place_new_layer(app, crate::layer_dock::LayerRef::Extra(index));
        }
        "tile-info" => match rest.trim() {
            "on" => app.set_tile_info_visible(true),
            "off" => app.set_tile_info_visible(false),
            other => return Err(format!("tile-info needs on or off, got {other:?}")),
        },
        "tile-bounds" => match rest.trim() {
            "on" => app.set_tile_bounds_visible(true),
            "off" => app.set_tile_bounds_visible(false),
            other => return Err(format!("tile-bounds needs on or off, got {other:?}")),
        },
        "tile-cache" => {
            // tile-cache DIR: install an on-disk tile cache for this run.
            let path = rest.trim();
            if path.is_empty() {
                return Err("tile-cache needs a directory".to_owned());
            }
            app.layers.init_tile_cache(std::path::PathBuf::from(path));
        }
        "tile-cache-fill" => {
            // tile-cache-fill N: write N small synthetic tiles into the cache.
            let count: u32 = rest
                .trim()
                .parse()
                .map_err(|_| "tile-cache-fill needs a tile count".to_owned())?;
            let Some(cache) = app.layers.tile_cache.clone() else {
                return Err("tile-cache-fill needs tile-cache DIR first".to_owned());
            };
            for index in 0..count {
                let x = index % 4;
                let y = index / 4;
                let url = format!("https://synthetic.test/12/{x}/{y}.png");
                cache
                    .put(12, x, y, &url, &vec![index as u8; 2048])
                    .map_err(|error| format!("tile-cache-fill: {error}"))?;
            }
            app.layers.refresh_tile_cache_stats();
        }
        "tile-cache-dialog" => {
            app.layers.refresh_tile_cache_stats();
            app.layers.imagery_cache_message = None;
            app.layers.imagery_cache_dialog = true;
        }
        "imagery-offset" => {
            // imagery-offset EAST NORTH (metres) on the topmost imagery layer.
            let mut parts = rest.split_whitespace();
            let east: f64 = parts
                .next()
                .ok_or_else(|| "imagery-offset needs EAST NORTH".to_owned())?
                .parse()
                .map_err(|_| "imagery east offset is not a number".to_owned())?;
            let north: f64 = parts
                .next()
                .ok_or_else(|| "imagery-offset needs EAST NORTH".to_owned())?
                .parse()
                .map_err(|_| "imagery north offset is not a number".to_owned())?;
            let imagery = app
                .layers
                .topmost_imagery_mut()
                .ok_or_else(|| "imagery-offset needs an imagery layer".to_owned())?;
            imagery.set_offset(east, north);
        }
        "imagery-adjust" => match rest.trim() {
            "begin" => {
                app.begin_imagery_adjust(None);
            }
            "commit" => {
                app.commit_imagery_adjust();
            }
            "cancel" => {
                app.cancel_imagery_adjust();
            }
            _ => app.toggle_imagery_adjust(None),
        },
        "imagery-reset" => app.reset_imagery_offset(None),
        "imagery-offset-dialog" => {
            app.layers.imagery_offset_dialog = true;
        }
        "imagery-drag" => {
            // imagery-drag DX DY: a screen drag in the offset mode.
            let values: Vec<f32> = rest
                .split_whitespace()
                .filter_map(|value| value.parse().ok())
                .collect();
            if values.len() != 2 {
                return Err("imagery-drag needs DX DY in pixels".to_owned());
            }
            if !app
                .layers
                .drag_adjust_offset(&app.map, egui::vec2(values[0], values[1]))
            {
                return Err("imagery-drag needs the offset mode and an imagery layer".to_owned());
            }
        }
        "imagery-bookmark" => {
            // imagery-bookmark save | apply KEY | delete KEY
            let (action, key) = rest
                .trim()
                .split_once(char::is_whitespace)
                .map(|(action, key)| (action, key.trim()))
                .unwrap_or((rest.trim(), ""));
            match action {
                "save" => app.save_imagery_offset_bookmark(None),
                "apply" if !key.is_empty() => app.apply_imagery_offset_bookmark(key),
                "delete" if !key.is_empty() => app.delete_imagery_offset_bookmark(key),
                _ => {
                    return Err(
                        "imagery-bookmark needs save, apply KEY or delete KEY".to_owned()
                    );
                }
            }
        }
        "layer-opacity" => {
            // layer-opacity data:0|extra:0|notes 0..100
            let (layer, percent) = rest
                .trim()
                .split_once(char::is_whitespace)
                .ok_or_else(|| "layer-opacity needs a layer and a percentage".to_owned())?;
            let layer = crate::layer_dock::LayerRef::parse(layer)
                .ok_or_else(|| "layer-opacity needs data:N, extra:N or notes".to_owned())?;
            let percent: f32 = percent
                .trim()
                .parse()
                .map_err(|_| "layer-opacity percentage is not a number".to_owned())?;
            crate::layer_dock::set_layer_opacity(app, layer, percent / 100.0);
        }
        "area-fill-opacity" => {
            let value: f32 = rest
                .trim()
                .parse()
                .map_err(|_| "area-fill-opacity needs a number 0..1".to_owned())?;
            app.map.area_fill_opacity = value.clamp(0.0, 1.0);
        }
        "save-layers" => app.open_save_layers_dialog(),
        "open-dialog" => {
            app.shell.open_dialog = true;
            app.shell.path_input = rest.trim().to_owned();
        }
        "file-picker" => {
            // Screenshot hook for the in-app file selector (open, or save
            // when the argument says so).
            if rest.trim() == "save" {
                app.pick_save_file();
            } else {
                app.pick_open_file();
            }
        }
        "layer-add" => {
            app.add_data_layer();
        }
        "layer-open" => {
            app.open_data_layer(std::path::Path::new(rest.trim()))
                .map_err(|error| error.to_string())?;
        }
        "layer-switch" => {
            let index: usize = rest
                .trim()
                .parse()
                .map_err(|_| "layer index is not a number".to_owned())?;
            app.switch_data_layer(index);
        }
        "layer-visible" => {
            // layer-visible INDEX true|false
            let mut parts = rest.split_whitespace();
            let index: usize = parts
                .next()
                .ok_or_else(|| "missing layer index".to_owned())?
                .parse()
                .map_err(|_| "layer index is not a number".to_owned())?;
            let visible = !matches!(parts.next(), Some("false") | Some("off") | Some("0"));
            app.set_data_layer_visible(index, visible);
        }
        "layer-remove" => {
            let index: usize = rest
                .trim()
                .parse()
                .map_err(|_| "layer index is not a number".to_owned())?;
            app.remove_data_layer(index);
        }
        "layer-menu" => {
            // layer-menu data:0 | extra:1 | notes
            let layer = crate::layer_dock::LayerRef::parse(rest)
                .ok_or_else(|| "layer-menu needs data:N, extra:N or notes".to_owned())?;
            app.layer_dock.menu = Some(crate::layer_dock::LayerMenu { layer, pos: None });
        }
        "layer-info" => {
            let layer = crate::layer_dock::LayerRef::parse(rest)
                .ok_or_else(|| "layer-info needs data:N, extra:N or notes".to_owned())?;
            app.layer_dock.info = Some(layer);
        }
        "layer-move" => {
            // layer-move data:0 up|down
            let (layer, direction) = rest
                .trim()
                .split_once(char::is_whitespace)
                .ok_or_else(|| "layer-move needs a layer and up or down".to_owned())?;
            let layer = crate::layer_dock::LayerRef::parse(layer)
                .ok_or_else(|| "layer-move needs data:N, extra:N or notes".to_owned())?;
            let delta = match direction.trim() {
                "up" => -1,
                "down" => 1,
                other => return Err(format!("layer-move direction {other:?} is not up or down")),
            };
            if !crate::layer_dock::move_layer(app, layer, delta) {
                return Err("the layer is already at that end".to_owned());
            }
        }
        "layer-drag" => {
            // layer-drag data:2 above data:0   (a scripted drag for screenshots)
            let mut parts = rest.split_whitespace();
            let layer = parts
                .next()
                .and_then(crate::layer_dock::LayerRef::parse)
                .ok_or_else(|| "layer-drag needs a dragged layer".to_owned())?;
            let above = match parts.next() {
                Some("above") => true,
                Some("below") => false,
                _ => return Err("layer-drag needs above or below".to_owned()),
            };
            let target = parts
                .next()
                .and_then(crate::layer_dock::LayerRef::parse)
                .ok_or_else(|| "layer-drag needs a target layer".to_owned())?;
            app.layer_dock.drag = Some(crate::layer_dock::LayerDrag {
                layer,
                pointer: None,
                target: Some(crate::layer_dock::LayerDrop {
                    layer: target,
                    above,
                }),
                scripted: true,
            });
        }
        "layer-rename" => {
            // layer-rename data:0 New name…
            let (layer, name) = rest
                .trim()
                .split_once(char::is_whitespace)
                .ok_or_else(|| "layer-rename needs a layer and a name".to_owned())?;
            let layer = crate::layer_dock::LayerRef::parse(layer)
                .ok_or_else(|| "layer-rename needs data:N, extra:N or notes".to_owned())?;
            crate::layer_dock::set_layer_name(app, layer, name.trim().to_owned());
        }
        "layer-extent" => {
            // layer-extent MINLAT MINLON MAXLAT MAXLON (the active data layer)
            let values: Vec<f64> = rest
                .split_whitespace()
                .filter_map(|value| value.parse().ok())
                .collect();
            if values.len() != 4 {
                return Err("layer-extent needs MINLAT MINLON MAXLAT MAXLON".to_owned());
            }
            let layer = app
                .data_layers
                .items
                .get_mut(app.data_layers.active)
                .ok_or_else(|| "there is no active data layer".to_owned())?;
            layer.extent.add(rosm_core::model::Bounds {
                min_lat: values[0],
                min_lon: values[1],
                max_lat: values[2],
                max_lon: values[3],
            });
        }
        "counts" => {
            let (nodes, ways, relations) = layer_counts(app.data());
            println!("counts: {nodes} nodes, {ways} ways, {relations} relations");
        }
        "expect-counts" => {
            // expect-counts NODES WAYS RELATIONS (live primitives of the active
            // layer). Useful as a regression check after a round trip.
            let mut parts = rest.split_whitespace();
            let mut expected = [0usize; 3];
            for value in &mut expected {
                *value = parts
                    .next()
                    .ok_or_else(|| "expect-counts needs NODES WAYS RELATIONS".to_owned())?
                    .parse()
                    .map_err(|_| "expected count is not a number".to_owned())?;
            }
            let actual = layer_counts(app.data());
            if actual != (expected[0], expected[1], expected[2]) {
                return Err(format!(
                    "expected {} nodes, {} ways and {} relations, but found {} nodes, {} ways and {} relations",
                    expected[0], expected[1], expected[2], actual.0, actual.1, actual.2
                ));
            }
        }
        "compare-counts" => {
            // compare-counts LAYER_INDEX: the active layer must have the same
            // live node/way/relation counts as the named data layer.
            let index: usize = rest
                .trim()
                .parse()
                .map_err(|_| "compare-counts needs a layer index".to_owned())?;
            let other = if index == app.data_layers.active {
                layer_counts(app.data())
            } else {
                let Some(data) = app
                    .data_layers
                    .items
                    .get(index)
                    .and_then(|layer| layer.editor())
                    .map(|editor| &editor.data)
                else {
                    return Err(format!("layer {index} is not available for comparison"));
                };
                layer_counts(data)
            };
            let active = layer_counts(app.data());
            if active != other {
                return Err(format!(
                    "active layer has {} nodes, {} ways and {} relations, layer {index} has {} nodes, {} ways and {} relations",
                    active.0, active.1, active.2, other.0, other.1, other.2
                ));
            }
        }
        "gpx-remove" => {
            let index: usize = rest
                .trim()
                .parse()
                .map_err(|_| "gpx-remove needs a layer index".to_owned())?;
            if index >= app.layers.items.len() {
                return Err(format!("no overlay layer at index {index}"));
            }
            app.layer_order
                .remove(crate::layer_dock::LayerRef::Extra(index));
            app.layers.remove(index);
        }
        "notes-layer" => {
            let visible = !matches!(rest.trim(), "off" | "false" | "0");
            app.services.notes.visible = visible;
            if visible {
                app.services.notes.open = true;
            }
        }
        "gpx-dialog" => {
            // Screenshot hook: the GPX open selector (the in-app one in a
            // scripted run), the same chooser the + GPX button opens.
            app.pick_gpx_file();
        }
        "imagery-dialog" => {
            app.layers.imagery_dialog = true;
            app.layers.error = None;
        }
        "imagery-menu" => {
            // Screenshot hook: opens the Imagery menu on the rendered frame.
            app.shell.open_imagery_menu = true;
            app.shell.menu_screenshot = true;
        }
        "imagery-picker" => app.open_imagery_picker(),
        "imagery-enable-all" => {
            // Screenshot hook: every catalogue provider enabled, so the
            // picker shows the full list instead of only JOSM's defaults.
            let entries = app.layers.imagery_catalogue.catalogue.entries.clone();
            app.layers.enable_all_catalogue_imagery(&entries);
        }
        "imagery-picker-show-all" => {
            // Screenshot hook: the coverage override in the picker.
            app.layers.imagery_catalogue.picker_show_all = true;
            app.layers.imagery_catalogue.picker_center = None;
            app.refresh_imagery_suggestions();
        }
        "imagery-picker-end" => {
            // Screenshot hook: scroll the provider list to its end.
            app.layers.imagery_catalogue.picker_scroll_end = true;
        }
        "imagery-list-source" => {
            app.layers.imagery_catalogue.source_dialog = true;
        }
        "imagery-catalogue" => {
            // Load a catalogue body from a file instead of the network
            // (screenshots and tests).
            let path = rest.trim();
            if path.is_empty() {
                return Err("imagery-catalogue needs a file path".to_owned());
            }
            let body = std::fs::read_to_string(path)
                .map_err(|error| format!("cannot read {path}: {error}"))?;
            app.layers
                .imagery_catalogue
                .install_body(&body, crate::imagery_catalogue::unix_now())?;
            app.layers.imagery_catalogue.picker_center = None;
        }
        "imagery-cache" => {
            // Load a cache file (JSON body plus timestamp) for the source
            // dialog, again without the network. An empty argument means the
            // cache in the config directory.
            let path = match rest.trim() {
                "" => crate::imagery_catalogue::default_cache_path()
                    .ok_or_else(|| "no config directory for the imagery cache".to_owned())?,
                path => std::path::PathBuf::from(path),
            };
            if !app.layers.imagery_catalogue.load_cache(&path) {
                return Err(format!("{} is not a usable imagery cache", path.display()));
            }
        }
        "imagery-offline" => app.layers.imagery_catalogue.use_fallback(),
        "imagery-cache-write" => {
            // Screenshot hook: write the loaded catalogue to the cache with an
            // age in days, so the source dialog can show a real cache without
            // the network. The caller points XDG_CONFIG_HOME at a scratch dir.
            let days: u64 = match rest.trim() {
                "" => 3,
                text => text
                    .parse()
                    .map_err(|_| "imagery-cache-write takes an age in days".to_owned())?,
            };
            app.layers
                .imagery_catalogue
                .write_cache_with_age(days * 86_400)?;
        }
        "grid" => {
            let visible = !matches!(rest.trim(), "off" | "false" | "0");
            app.set_grid_visible(visible);
        }
        "viewport-follow" => {
            // Screenshot hook for View → Follow the pointer.
            app.shell.viewport_follow = !matches!(rest.trim(), "off" | "false" | "0");
        }
        "view-menu" => {
            // Screenshot hook: opens the View menu on the rendered frame.
            app.shell.open_view_menu = true;
            app.shell.menu_screenshot = true;
        }
        "file-menu" => {
            // Screenshot hook: opens the File menu (and optionally one of its
            // submenus) on the rendered frame.
            app.shell.open_file_menu = true;
            let submenu = rest.trim();
            app.shell.open_file_submenu = if submenu.is_empty() {
                None
            } else {
                Some(submenu.to_owned())
            };
            app.shell.menu_screenshot = true;
        }
        "presets-menu" => {
            // Screenshot hook: opens the Presets menu on the rendered frame,
            // and the submenu of the named child group when one is given.
            app.shell.open_presets_menu = true;
            let submenu = rest.trim();
            app.shell.open_presets_submenu =
                (!submenu.is_empty()).then(|| submenu.to_owned());
            app.shell.menu_screenshot = true;
        }
        "dialogs-panel" => {
            // Screenshot hook for Tab / View → Panels → Dialogs panel.
            match rest.trim() {
                "hide" | "on" | "true" => app.shell.dialogs_hidden = true,
                "show" | "off" | "false" => app.shell.dialogs_hidden = false,
                _ => app.shell.toggle_dialogs(),
            }
        }
        "restart-dialog" => {
            // Screenshot hook: the unsaved-changes restart prompt.
            app.shell.restart_dialog = true;
            app.shell.restart_error = None;
        }
        "export-gpx-dialog" => {
            // Screenshot hook: File → Export GPX… with a path already typed.
            app.open_gpx_export();
            if !rest.trim().is_empty() {
                app.gpx_export.path = rest.trim().to_owned();
            }
        }
        "export-gpx-write" => {
            // Screenshot hook: writes the dialog's source, then keeps the
            // dialog open so the frame shows the path and the status line.
            app.export_gpx()?;
            app.gpx_export.open = true;
        }
        "downloaded-boundaries" => {
            // Screenshot hook for View → Downloaded data boundaries.
            app.map.show_downloaded_boundaries =
                !matches!(rest.trim(), "off" | "false" | "0");
        }
        "object-history-demo" => {
            // Screenshot hook: loads a two-version history for one selected
            // node without touching the network, so the history window and
            // the tag-restore action can be shown.
            use rosm_core::api::gui::{HistoryGeometry, HistoryVersion, PrimitiveKind};
            let primitive = app
                .shell
                .selection
                .single()
                .ok_or_else(|| "object-history-demo needs one selected primitive".to_owned())?;
            let PrimitiveRef::Node(id) = primitive else {
                return Err("object-history-demo supports a node".to_owned());
            };
            let node = app
                .data()
                .node(id)
                .ok_or_else(|| format!("node {id} is not in the data"))?;
            let (lat, lon) = (node.lat, node.lon);
            let current = node.tags.clone();
            let mut older = current.clone();
            older.put("name", "Old name");
            older.put("amenity", "cafe");
            let version = |number, tags| HistoryVersion {
                kind: PrimitiveKind::Node,
                id,
                version: number,
                visible: true,
                timestamp: None,
                user: None,
                uid: None,
                changeset: None,
                tags,
                geometry: HistoryGeometry::Node { lat, lon },
            };
            app.history.open_for(primitive);
            app.history
                .set_versions(vec![version(1, older), version(2, current)]);
            app.history.selected = Some(0);
            app.history.reference = Some(1);
        }
        "history-tick" => {
            for key in rest.split_whitespace() {
                app.history.restore_selected.insert(key.to_owned());
            }
        }
        "history-close" => app.history.close(),
        "hud" => {
            // Screenshot hook for the frame HUD (View → Frame HUD).
            app.shell.performance.hud = !matches!(rest.trim(), "off" | "false" | "0");
        }
        "adaptive" => {
            // Screenshot hook for the adaptive-detail policy.
            app.shell.performance.adaptive = !matches!(rest.trim(), "off" | "false" | "0");
            app.shell.performance = app.shell.performance.sanitized();
            if !app.shell.performance.adaptive {
                app.perf.set_level(crate::adaptive::Level::Full);
            }
            app.map.set_adaptive_level(app.perf.level());
        }
        "hud-level" => {
            // Pins the level the HUD shows; the policy is not run in a
            // headless screenshot, so this is how a level is demonstrated.
            let level = match rest.trim() {
                "full" => crate::adaptive::Level::Full,
                "simplified" | "no-labels" | "labels" => crate::adaptive::Level::Simplified,
                "coarse" | "major" | "no-minor" => crate::adaptive::Level::Coarse,
                other => return Err(format!("unknown adaptive level {other:?}")),
            };
            app.perf.set_level(level);
            app.map.set_adaptive_level(level);
        }
        "grid-spacing" => {
            let spacing: f64 = rest
                .trim()
                .parse()
                .map_err(|_| "grid spacing is not a number".to_owned())?;
            app.set_grid_spacing(spacing);
        }
        "grid-engineering" => {
            let engineering = !matches!(rest.trim(), "off" | "false" | "0");
            app.set_grid_engineering(engineering);
        }
        "grid-spacing-m" => {
            let spacing: f64 = rest
                .trim()
                .parse()
                .map_err(|_| "grid spacing in metres is not a number".to_owned())?;
            app.set_grid_spacing_m(spacing);
        }
        "grid-rotation" => {
            let rotation: f64 = rest
                .trim()
                .parse()
                .map_err(|_| "grid rotation is not a number".to_owned())?;
            app.set_grid_rotation(rotation);
        }
        "grid-align" => {
            app.align_grid_rotation();
        }
        "help" => {
            app.open_help();
            if !rest.trim().is_empty() {
                app.open_help_topic(rest);
            }
        }
        "help-topic" => app.open_help_topic(rest),
        "help-search" => {
            app.shell.help.query = rest.to_owned();
            app.shell.help.scroll_to_top = true;
        }
        "media-demo" => {
            let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
            let mut photo = crate::media::entry_from_file(&fixture.join("photo.jpg"))?;
            photo.position = Some((52.9008, 8.4056));
            let mut photo2 = crate::media::entry_from_file(&fixture.join("photo2.jpg"))?;
            photo2.position = Some((52.9012, 8.4062));
            let mut audio =
                crate::media::entry_from_file(&fixture.join("rec_20261207_143000.wav"))?;
            audio.position = Some((52.9003, 8.4049));
            app.media.entries = vec![photo, photo2, audio];
            app.media.thumbnails = vec![
                crate::media::Thumbnail::Missing,
                crate::media::Thumbnail::Missing,
                crate::media::Thumbnail::Missing,
            ];
            app.media.selected = Some(0);
            app.media.visible = true;
            app.media.open = true;
            app.media.viewer = None;
            app.media.viewer_texture = None;
        }
        "photo-viewer" => {
            let index = if rest.trim().is_empty() {
                0
            } else {
                rest.trim()
                    .parse::<usize>()
                    .map_err(|_| "photo-viewer needs an entry index".to_owned())?
            };
            app.media.open_viewer(index);
        }
        "media-select" => {
            let index = rest
                .trim()
                .parse::<usize>()
                .map_err(|_| "media-select needs an entry index".to_owned())?;
            app.media.selected = Some(index);
        }
        "media" => app.media.open = true,
        "media-correlate" => app.correlate_media(),
        "audio-select" => {
            let index = parse_index(
                rest.split_whitespace().next(),
                "audio-select needs an entry index",
            )?;
            app.media.select_audio(index);
        }
        "audio-window" => app.media.audio_window = true,
        "audio-position" => {
            // audio-position INDEX SECONDS
            let mut parts = rest.split_whitespace();
            let index = parse_index(parts.next(), "audio-position needs INDEX SECONDS")?;
            let seconds = parse_f64(parts.next(), "audio-position seconds")?;
            app.media
                .preview_audio_position(index, seconds, std::time::Instant::now());
        }
        "audio-offset" => {
            // audio-offset INDEX SECONDS
            let mut parts = rest.split_whitespace();
            let index = parse_index(parts.next(), "audio-offset needs INDEX SECONDS")?;
            let offset = parse_f64(parts.next(), "audio-offset seconds")?;
            app.media.set_sync_offset(index, offset);
        }
        "audio-next" => {
            app.media.next_audio(true);
        }
        "audio-prev" => {
            app.media.next_audio(false);
        }
        "audio-map" => {
            // audio-map LAT LON: the PlayHeadDragMode click.
            let mut parts = rest.split_whitespace();
            let lat = parse_f64(parts.next(), "audio-map needs LAT LON")?;
            let lon = parse_f64(parts.next(), "audio-map LAT LON")?;
            app.move_playhead_to(lat, lon);
        }
        "zoom-in" => app.zoom_in(),
        "zoom-out" => app.zoom_out(),
        "zoom" => {
            // Set the JOSM-style zoom level while keeping the centre.
            let level = parse_f64(Some(rest), "zoom level")?;
            app.set_zoom_level(level);
        }
        "pan" => {
            // Pan the map by a screen-space delta, like a drag.
            let mut parts = rest.split_whitespace();
            let dx: f32 = parts
                .next()
                .ok_or_else(|| "pan needs DX DY".to_owned())?
                .parse()
                .map_err(|_| "pan X delta is not a number".to_owned())?;
            let dy: f32 = parts
                .next()
                .ok_or_else(|| "pan needs DX DY".to_owned())?
                .parse()
                .map_err(|_| "pan Y delta is not a number".to_owned())?;
            app.pan_by(dx, dy);
        }
        "save" => app.save()?,
        "save-as" => {
            let path = rest.trim();
            if path.is_empty() {
                return Err("save-as needs a file path".to_owned());
            }
            app.save_as(std::path::Path::new(path))?;
        }
        "selection-list" => app.open_selection_list(),
        "minimap" => app.shell.minimap_open = true,
        "dock" => {
            let open = !matches!(rest.trim(), "off" | "false" | "0");
            app.shell.right_dock_open = open;
        }
        "dock-section" => {
            // dock-section layers|tags|relations|data-browser|changesets|notes|validator on|off
            let mut parts = rest.split_whitespace();
            let section = parts
                .next()
                .ok_or_else(|| "dock-section needs a section name".to_owned())?;
            let open = !matches!(
                parts.next(),
                Some("off") | Some("false") | Some("0") | Some("hide")
            );
            match section {
                "layers" => app.shell.layers_section_open = open,
                "tags" => app.shell.tags_section_open = open,
                "relations" => app.shell.relations_section_open = open,
                "data-browser" | "data" => app.shell.data_browser_section_open = open,
                "changesets" => app.shell.changesets_section_open = open,
                "notes" => app.shell.notes_section_open = open,
                "validator" => app.shell.validator_section_open = open,
                other => return Err(format!("unknown dock section {other:?}")),
            }
        }
        "close-dialog" => {
            if !app.dismiss_top_dialog() {
                app.shell.set_status(app.shell.t("No dialog is open"));
            }
        }
        "zoom-to-selection" => app.fit_selection(),
        "filter" => app.open_filter(),
        "filter-add" => {
            // filter-add EXPRESSION [invert] [hide|disable]
            let mut parts: Vec<&str> = rest.split_whitespace().collect();
            let mode = parts
                .last()
                .and_then(|part| crate::filter::FilterMode::from_key(part))
                .unwrap_or(crate::filter::FilterMode::Hide);
            if parts
                .last()
                .is_some_and(|part| crate::filter::FilterMode::from_key(part).is_some())
            {
                parts.pop();
            }
            let inverted = parts.last().is_some_and(|part| *part == "invert");
            if inverted {
                parts.pop();
            }
            let expression = parts.join(" ");
            if expression.is_empty() {
                return Err("filter-add needs a search expression".to_owned());
            }
            app.filters.new_expression = expression;
            app.filters.new_mode = mode;
            app.filters.new_inverted = inverted;
            app.filters.add().map_err(|error| error.to_string())?;
            app.filters.open = true;
            app.sync_filters();
        }
        "filter-clear" => {
            app.filters.clear();
            app.sync_filters();
        }
        "validate" => app.open_validator(),
        "validator-select" => {
            let index: usize = rest
                .trim()
                .parse()
                .map_err(|_| "validator-select needs a finding index".to_owned())?;
            if index >= app.validator.errors.len() {
                return Err(format!(
                    "validator finding {index} does not exist ({} findings)",
                    app.validator.errors.len()
                ));
            }
            app.select_validation_error(index);
        }
        "validator-find" => {
            // Select the first finding whose test, message or description
            // contains TEXT, like clicking that row in the validator list.
            let needle = rest.trim().to_lowercase();
            if needle.is_empty() {
                return Err("validator-find needs a text to look for".to_owned());
            }
            let index = app
                .validator
                .errors
                .iter()
                .position(|error| finding_matches(error, &needle));
            let Some(index) = index else {
                return Err(format!(
                    "no validator finding contains {needle:?} ({} findings)",
                    app.validator.errors.len()
                ));
            };
            app.select_validation_error(index);
        }
        "validator-fix" => {
            // validator-fix INDEX, or the first fixable finding containing TEXT.
            let text = rest.trim();
            if text.is_empty() {
                return Err("validator-fix needs a finding index or text".to_owned());
            }
            let index = match text.parse::<usize>() {
                Ok(index) => {
                    if index >= app.validator.errors.len() {
                        return Err(format!(
                            "validator finding {index} does not exist ({} findings)",
                            app.validator.errors.len()
                        ));
                    }
                    index
                }
                Err(_) => {
                    let needle = text.to_lowercase();
                    app.validator
                        .errors
                        .iter()
                        .position(|error| {
                            !error.fixes.is_empty() && finding_matches(error, &needle)
                        })
                        .ok_or_else(|| {
                            format!(
                                "no fixable validator finding contains {needle:?} ({} findings)",
                                app.validator.errors.len()
                            )
                        })?
                }
            };
            if app.validator.errors[index].fixes.is_empty() {
                return Err(format!("validator finding {index} has no automatic fix"));
            }
            app.fix_validation_error(index);
        }
        "validator-lacks" => {
            // Fail if any current finding still contains TEXT. Run `validate`
            // first when the data changed after the last run.
            let needle = rest.trim().to_lowercase();
            if needle.is_empty() {
                return Err("validator-lacks needs a text to look for".to_owned());
            }
            let found = app
                .validator
                .errors
                .iter()
                .any(|error| finding_matches(error, &needle));
            if found {
                return Err(format!(
                    "the validator still reports a finding containing {needle:?}"
                ));
            }
        }
        "map-style" => {
            app.shell.style_dialog = true;
            app.shell.style_error = None;
        }
        "style-enable" => app
            .map
            .style
            .set_enabled(rest.trim(), true)
            .map_err(|error| error)?,
        "style-disable" => app
            .map
            .style
            .set_enabled(rest.trim(), false)
            .map_err(|error| error)?,
        "language" => {
            let setting = rest.trim();
            if setting.is_empty() {
                return Err("language needs a code such as de or system".to_owned());
            }
            app.set_language(setting);
        }
        "direction" => {
            let setting = rest.trim().to_ascii_lowercase();
            if !matches!(setting.as_str(), "auto" | "ltr" | "rtl") {
                return Err("direction needs auto, ltr or rtl".to_owned());
            }
            app.shell.preferences.direction = setting;
        }
        "theme" => {
            // Pin the shell theme for a screenshot: dark, light or system.
            let mode = match rest.trim() {
                "dark" => crate::ui::ThemeMode::Dark,
                "light" => crate::ui::ThemeMode::Light,
                "system" => crate::ui::ThemeMode::System,
                other => return Err(format!("unknown theme {other:?} (dark, light or system)")),
            };
            app.shell.theme = mode;
        }
        "preferences" => app.open_preferences(),
        "plugin-enable" | "plugin-disable" => {
            let id = rest.trim();
            if !app.plugins.set_preference(id, command == "plugin-enable") {
                return Err(format!("unknown plugin {id:?}"));
            }
            // The script path is also how the screenshots enable a plugin;
            // the Preferences checkbox deliberately waits for the next start.
            app.plugins.apply_preferences();
            app.refresh_plugin_modes();
        }
        "plugin-apply" => {
            app.plugins.apply_preferences();
            app.refresh_plugin_modes();
        }
        "plugin-setting" => {
            // plugin-setting <plugin-id> <key> <value>: the screenshots use it
            // to switch the Buildings tools shape or big-buildings mode.
            let mut parts = rest.split_whitespace();
            let Some(id) = parts.next() else {
                return Err("plugin-setting needs <plugin-id> <key> <value>".to_owned());
            };
            let Some(key) = parts.next() else {
                return Err("plugin-setting needs <plugin-id> <key> <value>".to_owned());
            };
            let value = parts.collect::<Vec<_>>().join(" ");
            if !app.plugins.set_plugin_setting(id, key, &value) {
                return Err(format!(
                    "plugin-setting: {id:?} refused {key:?} (unknown plugin or over the limit)"
                ));
            }
        }
        "plugin-mode" => {
            let spec = rest.trim();
            let Some((plugin_id, mode_id)) = spec.split_once(':') else {
                return Err("plugin-mode needs <plugin-id>:<mode-id>".to_owned());
            };
            app.refresh_plugin_modes();
            app.activate_plugin_map_mode(plugin_id, mode_id);
            let active = app.plugin_mode.as_ref().is_some_and(|active| {
                active.plugin_id == plugin_id && active.mode.id == mode_id
            });
            if !active {
                return Err(format!("unknown plugin map mode {spec:?}"));
            }
        }
        "plugin-event" => {
            // plugin-event KIND [LAT LON] [alt] [ctrl] [shift], or
            // plugin-event key KEY [alt] [ctrl] [shift]: the event is queued
            // and lands once the canvas rectangle is known, so a scripted
            // hover and click use the same geometry a pointer would.
            use rosm_core::plugin::{MapModeEventKind, Modifiers};
            let mut parts = rest.split_whitespace();
            let kind = match parts.next() {
                Some("press") => MapModeEventKind::Press,
                Some("drag") => MapModeEventKind::Drag,
                Some("release") => MapModeEventKind::Release,
                Some("move") => MapModeEventKind::Move,
                Some("doubleclick") => MapModeEventKind::DoubleClick,
                Some("escape") => MapModeEventKind::Escape,
                Some("key") => MapModeEventKind::Key,
                other => {
                    return Err(format!(
                        "unknown plugin event {other:?} (press, drag, release, move, doubleclick, escape, key)"
                    ));
                }
            };
            let key = if kind == MapModeEventKind::Key {
                Some(
                    parts
                        .next()
                        .ok_or_else(|| "plugin-event key needs a key name".to_owned())?
                        .to_ascii_lowercase(),
                )
            } else {
                None
            };
            let position = if kind == MapModeEventKind::Key {
                None
            } else {
                match (parts.next(), parts.next()) {
                    (Some(lat), Some(lon)) => Some((
                        parse_f64(Some(lat), "latitude")?,
                        parse_f64(Some(lon), "longitude")?,
                    )),
                    _ => None,
                }
            };
            let mut modifiers = Modifiers::default();
            for token in parts {
                match token {
                    "alt" => modifiers.alt = true,
                    "ctrl" => modifiers.ctrl = true,
                    "shift" => modifiers.shift = true,
                    other => {
                        return Err(format!(
                            "unknown plugin event modifier {other:?} (alt, ctrl, shift)"
                        ));
                    }
                }
            }
            if let Some(key) = key {
                app.queue_plugin_key(&key, modifiers, false);
            } else {
                let buttons = if matches!(
                    kind,
                    MapModeEventKind::Press
                        | MapModeEventKind::Drag
                        | MapModeEventKind::DoubleClick
                ) {
                    1
                } else {
                    0
                };
                app.queue_plugin_event(kind, position, buttons, modifiers);
            }
        }
        "validator-management" => app.open_validator_management(),
        "user-list" => {
            app.open_user_list();
            app.shell.user_filter = rest.to_owned();
        }
        "validator-ignore" => {
            let index = rest
                .trim()
                .parse::<usize>()
                .map_err(|_| "validator-ignore needs an error index".to_owned())?;
            app.ignore_validation_error(index);
        }
        "toolbar-preferences" => app.open_toolbar_preferences(),
        "menu-search" => {
            app.open_menu_search();
            app.shell.menu_search_query = rest.to_owned();
        }
        "context-menu" => {
            let text = rest.trim();
            if text.is_empty() {
                return Err("context-menu needs a primitive or `empty [LAT LON]`".to_owned());
            }
            let target = if let Some(coordinates) = text.strip_prefix("empty") {
                let (lat, lon) = if coordinates.trim().is_empty() {
                    (52.9008, 8.4056)
                } else {
                    parse_lat_lon(coordinates)?
                };
                crate::ui::context_menu::MapContextTarget::Empty { lat, lon }
            } else {
                crate::ui::context_menu::MapContextTarget::Primitive(parse_primitive(text)?)
            };
            app.shell.context_menu_request = Some(target);
        }
        "cheatsheet" | "shortcuts-dialog" => {
            app.shell.shortcuts_dialog = true;
            app.shell.shortcut_filter = rest.to_owned();
        }
        "about" => app.shell.about_dialog = true,
        "drop-hint" => {
            app.shell.drop_hint_demo = if rest.is_empty() {
                vec!["map.osm".to_owned(), "track.gpx".to_owned()]
            } else {
                rest.split_whitespace().map(str::to_owned).collect()
            };
        }
        "preferences-advanced-demo" => {
            app.shell.preferences.tab = crate::ui::preferences::PreferencesTab::Advanced;
            app.shell.preferences.open = true;
            app.shell.preferences.config_text = "# ROSM configuration.\n\n[ui]\ntheme = \"dark\"\nright_dock_open = true\nshow_nodes = true\nshow_ways = true\n\n[map]\nprojection = \"mercator\"\n\n[validator]\n\"disabled_0\" = \"Long segments\"\n".to_owned();
            app.shell.preferences.config_loaded = true;
        }
        "preferences-tab" => {
            let tab = crate::ui::preferences::PreferencesTab::from_key(rest)
                .ok_or_else(|| format!("unknown preferences tab {rest:?}"))?;
            app.shell.preferences.tab = tab;
            app.shell.preferences.open = true;
        }
        "preferences-scroll" => {
            // Scroll the tab body by this many points on the next frame, so a
            // screenshot can show an entry that is below the fold.
            let offset: f32 = rest
                .trim()
                .parse()
                .map_err(|_| "preferences-scroll needs a number of points".to_owned())?;
            if !offset.is_finite() || offset < 0.0 {
                return Err("preferences-scroll needs a non-negative number".to_owned());
            }
            app.shell.preferences.scroll = Some(offset);
        }
        "session-dialog" => {
            app.session.dialog = true;
            app.session.error = None;
        }
        "recovery-demo" => {
            use crate::autosave::AutosaveEntry;
            let now = crate::autosave::unix_now();
            app.recovery.dir = Some(std::path::PathBuf::from(
                "/home/mapper/.local/share/rosm/autosave",
            ));
            app.recovery.entries = vec![
                AutosaveEntry {
                    file: "layer-00.osm".to_owned(),
                    timestamp: now.saturating_sub(8 * 60),
                    layer_name: "Hauptstraße survey".to_owned(),
                    source: Some("/home/mapper/data/berlin.osm".to_owned()),
                    active: true,
                },
                AutosaveEntry {
                    file: "layer-01.osm".to_owned(),
                    timestamp: now.saturating_sub(42 * 60),
                    layer_name: "OSM data 2".to_owned(),
                    source: None,
                    active: false,
                },
            ];
            app.recovery.checked = vec![true; app.recovery.entries.len()];
            app.recovery.dialog = true;
            app.recovery.error = None;
            app.recovery.message = Some(
                "ROSM did not close normally. These layers still have unsaved changes."
                    .to_owned(),
            );
        }
        "session-restore-demo" => {
            app.recovery.session = Some(crate::session::Session {
                file: Some("/home/mapper/data/berlin.osm".to_owned()),
                center_lat: 52.52,
                center_lon: 13.405,
                zoom: 1200.0,
                data_layers: vec![
                    "/home/mapper/data/berlin.osm".to_owned(),
                    "/home/mapper/data/notes-survey.osm".to_owned(),
                ],
                active_layer: 0,
                ..crate::session::Session::default()
            });
            app.recovery.session_path = Some(std::path::PathBuf::from(
                "/home/mapper/.config/rosm/session.rosmsession",
            ));
            app.recovery.session_prompt = true;
        }
        "session-path" => app.session.path_input = rest.trim().to_owned(),
        "session-save" => {
            app.save_session(std::path::Path::new(rest.trim()))?;
        }
        "session-load" => {
            app.load_session(std::path::Path::new(rest.trim()))?;
        }
        "download-last-area" => {
            // download-last-area MINLAT MINLON MAXLAT MAXLON
            let values: Vec<f64> = rest
                .split_whitespace()
                .filter_map(|value| value.parse().ok())
                .collect();
            if values.len() != 4 {
                return Err("download-last-area needs MINLAT MINLON MAXLAT MAXLON".to_owned());
            }
            app.services.download.last_bounds = Some(rosm_core::api::Bounds::new(
                (values[0], values[1]),
                (values[2], values[3]),
            ));
        }
        "download-dialog" => app.open_download_dialog(),
        "download-along-dialog" => app.open_download_along_dialog(),
        "merge-selection-dialog" => app.open_merge_selection_dialog(),
        "download-primitive" => {
            if let Some(way) = app.data().ways.keys().next().copied() {
                app.select_primitive(crate::osm::PrimitiveRef::Way(way));
            }
            app.open_download_primitive_dialog();
        }
        "upload-dialog" => app.open_upload_dialog(),
        "upload-selection-dialog" => app.open_upload_selection_dialog(),
        "notes-demo" => {
            use rosm_core::api::{Note, NoteComment};
            let comment = |action: &str, text: &str, user: &str, when: &str| NoteComment {
                action: action.to_owned(),
                text: text.to_owned(),
                user: Some(user.to_owned()),
                timestamp: Some(when.to_owned()),
            };
            app.services.notes.open = true;
            app.services.notes.visible = true;
            app.services.notes.selected = Some(101);
            app.services.notes.me = Some("mapper".to_owned());
            app.services.notes.bounds = Some(rosm_core::api::Bounds::new(
                (52.9000, 8.4048),
                (52.9016, 8.4064),
            ));
            app.services.notes.notes = vec![
                Note {
                    id: 101,
                    lat: 52.9008,
                    lon: 8.4056,
                    status: "open".to_owned(),
                    comments: vec![comment(
                        "opened",
                        "This building has no name",
                        "mapper",
                        "2026-12-01",
                    )],
                },
                Note {
                    id: 102,
                    lat: 52.9004,
                    lon: 8.4060,
                    status: "open".to_owned(),
                    comments: vec![
                        comment("opened", "Highway continues north", "surveyor", "2026-12-02"),
                        comment("commented", "Checked, it ends here", "mapper", "2026-12-03"),
                    ],
                },
                Note {
                    id: 103,
                    lat: 52.9012,
                    lon: 8.4052,
                    status: "closed".to_owned(),
                    comments: vec![comment("closed", "Fixed the tag", "mapper", "2026-12-04")],
                },
            ];
        }
        "note-mode-demo" => {
            app.activate_tool(crate::ui::Tool::AddNote);
            app.start_note_at(52.9008, 8.4056);
            app.services.notes.new_text = "Bench missing here".to_owned();
        }
        "note-new" => app.services.notes.new_text = rest.to_owned(),
        "note-comment" => app.services.notes.comment_text = rest.to_owned(),
        "note-select" => {
            let id: i64 = rest
                .trim()
                .parse()
                .map_err(|_| "note id is not a number".to_owned())?;
            app.select_note(id);
        }
        "note-detail" => {
            // note-detail [ID]: open the detail window, optionally on a note.
            let text = rest.trim();
            if text.is_empty() {
                app.services.notes.detail_open = true;
            } else {
                let id: i64 = text
                    .parse()
                    .map_err(|_| "note id is not a number".to_owned())?;
                app.open_note_detail(id);
            }
        }
        "note-detail-close" => app.services.notes.detail_open = false,
        "note-window" => {
            app.services.notes.open = !matches!(rest.trim(), "off" | "false" | "0");
        }
        "note-filter" => {
            let filter = crate::services::NoteFilter::from_key(rest)
                .ok_or_else(|| format!("unknown note filter {rest:?}"))?;
            app.set_note_filter(filter);
        }
        "note-me" => app.services.notes.me = Some(rest.trim().to_owned()),
        "close-changeset" => app.open_close_changeset_dialog(),
        "close-changeset-demo" => {
            app.open_close_changeset_dialog();
            app.services.close_changeset.id_input = "1234567".to_owned();
            app.services.close_changeset.info = Some(rosm_core::api::Changeset {
                id: 1234567,
                open: true,
                tags: vec![
                    ("comment".to_owned(), "Add building outline".to_owned()),
                    ("source".to_owned(), "survey".to_owned()),
                    ("created_by".to_owned(), "ROSM".to_owned()),
                ],
                user: Some("rosm".to_owned()),
                created_at: Some("2026-12-06 10:00".to_owned()),
                changes_count: Some(3),
                comments_count: Some(0),
                comments: Vec::new(), closed_at: None, bounds: None,
            });
            app.services.close_changeset.results = vec![
                rosm_core::api::Changeset {
                    id: 1234567,
                    open: true,
                    tags: vec![("comment".to_owned(), "Add building outline".to_owned())],
                    user: Some("rosm".to_owned()),
                    created_at: Some("2026-12-06 10:00".to_owned()),
                    changes_count: Some(3),
                    comments_count: Some(0),
                    comments: Vec::new(), closed_at: None, bounds: None,
                },
                rosm_core::api::Changeset {
                    id: 1234568,
                    open: true,
                    tags: vec![("comment".to_owned(), "Fix roundabout".to_owned())],
                    user: Some("rosm".to_owned()),
                    created_at: Some("2026-12-06 11:30".to_owned()),
                    changes_count: Some(7),
                    comments_count: Some(0),
                    comments: Vec::new(), closed_at: None, bounds: None,
                },
            ];
        }
        "changeset-demo" => {
            // A read-only changeset manager state for screenshots: a plausible
            // changeset whose contents are the first way and its nodes.
            app.services.changesets.open = true;
            app.services.changesets.id_input = "1234567".to_owned();
            app.services.changesets.info = Some(rosm_core::api::Changeset {
                id: 1234567,
                open: true,
                tags: vec![
                    ("comment".to_owned(), "Demo changeset".to_owned()),
                    ("source".to_owned(), "survey".to_owned()),
                    ("created_by".to_owned(), "ROSM".to_owned()),
                ],
                user: Some("rosm".to_owned()),
                created_at: Some("2026-12-06 10:00".to_owned()),
                changes_count: Some(3),
                comments_count: Some(2),
                bounds: Some(rosm_core::api::Bounds::new(
                    (52.5142, 13.4531),
                    (52.5179, 13.4612),
                )),
                comments: vec![
                    rosm_core::api::ChangesetComment {
                        date: Some("2026-12-06 10:12".to_owned()),
                        user: Some("reviewer".to_owned()),
                        uid: Some(7),
                        text: "The building outline looks right, thanks.".to_owned(),
                    },
                    rosm_core::api::ChangesetComment {
                        date: Some("2026-12-06 10:20".to_owned()),
                        user: Some("rosm".to_owned()),
                        uid: Some(42),
                        text: "Added the missing address node.".to_owned(),
                    },
                ],
                closed_at: None,
            });
            let mut contents = crate::osm::DataSet::default();
            if let Some(way) = app.data().ways.values().next().cloned() {
                for node in &way.nodes {
                    if let Some(node) = app.data().node(*node) {
                        contents.insert_node(node.clone());
                    }
                }
                contents.insert_way(way);
            }
            app.services.changesets.contents = Some(contents);
        }
        "changeset-query" => {
            // A changeset manager filled with a uid/date/URL search for
            // screenshots.
            app.services.changesets.open = true;
            app.services.changesets.search_user = "rosm".to_owned();
            app.services.changesets.search_uid = "42".to_owned();
            app.services.changesets.search_open_only = true;
            app.services.changesets.search_date_from = "2026-12-01".to_owned();
            app.services.changesets.search_date_to = "2026-12-31".to_owned();
            app.services.changesets.search_url =
                "https://www.openstreetmap.org/changeset/1234567".to_owned();
            app.services.changesets.results = vec![
                rosm_core::api::Changeset {
                    id: 1234567,
                    open: true,
                    tags: vec![("comment".to_owned(), "Add building outline".to_owned())],
                    user: Some("rosm".to_owned()),
                    created_at: Some("2026-12-06 10:00".to_owned()),
                    changes_count: Some(3),
                    comments_count: Some(0),
                    bounds: Some(rosm_core::api::Bounds::new(
                        (52.5142, 13.4531),
                        (52.5179, 13.4612),
                    )),
                    comments: Vec::new(),
                    closed_at: None,
                },
                rosm_core::api::Changeset {
                    id: 1234568,
                    open: true,
                    tags: vec![("comment".to_owned(), "Fix roundabout".to_owned())],
                    user: Some("rosm".to_owned()),
                    created_at: Some("2026-12-06 11:30".to_owned()),
                    changes_count: Some(7),
                    comments_count: Some(0),
                    bounds: Some(rosm_core::api::Bounds::new(
                        (52.5200, 13.4400),
                        (52.5235, 13.4475),
                    )),
                    comments: Vec::new(),
                    closed_at: None,
                },
                rosm_core::api::Changeset {
                    id: 1234569,
                    open: false,
                    tags: vec![("comment".to_owned(), "Survey notes".to_owned())],
                    user: Some("rosm".to_owned()),
                    created_at: Some("2026-12-05 18:00".to_owned()),
                    closed_at: Some("2026-12-05 18:40".to_owned()),
                    changes_count: Some(11),
                    comments_count: Some(1),
                    comments: Vec::new(),
                    bounds: None,
                },
            ];
            app.services.changesets.page_size = 2;
        }
        "conflict-add" => {
            // conflict-add PRIMITIVE SERVER_VERSION [KEY=VALUE ...]
            let mut parts = rest.split_whitespace();
            let primitive = parse_primitive(parts.next().unwrap_or_default())?;
            let version: u32 = parts
                .next()
                .ok_or_else(|| "missing server version".to_owned())?
                .parse()
                .map_err(|_| "server version is not a number".to_owned())?;
            let mut tags = Vec::new();
            for pair in parts {
                let (key, value) = match pair.split_once('=') {
                    Some((key, value)) => (key, value),
                    // Flag tokens: `-key`, `+nd:ID`, `+member:kind:id:role`,
                    // `@lat,lon`.
                    None => (pair, ""),
                };
                tags.push((key.to_owned(), value.to_owned()));
            }
            add_demo_conflict(app, primitive, version, &tags);
        }
        "relation-list" => app.open_relation_list(),
        "relation-new" => app.create_relation_from_selection(),
        "relation-add" => {
            app.shell.relation_editor.new_role = rest.trim().to_owned();
            app.add_selection_to_relation();
        }
        "relation-role" => {
            // relation-role INDEX ROLE
            let mut parts = rest.splitn(2, char::is_whitespace);
            let index: usize = parts
                .next()
                .unwrap_or_default()
                .parse()
                .map_err(|_| "member index is not a number".to_owned())?;
            let role = parts.next().unwrap_or_default().trim();
            app.set_relation_member_role(index, role);
        }
        "relation-move" => {
            let mut parts = rest.split_whitespace();
            let from: usize = parts
                .next()
                .ok_or_else(|| "missing from index".to_owned())?
                .parse()
                .map_err(|_| "from index is not a number".to_owned())?;
            let to: usize = parts
                .next()
                .ok_or_else(|| "missing to index".to_owned())?
                .parse()
                .map_err(|_| "to index is not a number".to_owned())?;
            app.move_relation_member(from, to);
        }
        "relation-type" => {            // relation-type INDEX KIND
            let mut parts = rest.splitn(2, char::is_whitespace);
            let index: usize = parts
                .next()
                .unwrap_or_default()
                .parse()
                .map_err(|_| "member index is not a number".to_owned())?;
            let kind = parts.next().unwrap_or_default().trim();
            app.set_relation_member_type(index, kind);
        }
        "relation-sort" => app.sort_relation_members(),
        "relation-order" => {
            // relation-order type-id-role|role-id|id|reverse
            let ordering = match rest.trim() {
                "type-id-role" | "sort" => crate::relations::MemberOrder::TypeIdRole,
                "role-id" => crate::relations::MemberOrder::RoleId,
                "id" => crate::relations::MemberOrder::Id,
                "reverse" => crate::relations::MemberOrder::Reverse,
                other => return Err(format!("unknown relation ordering {other:?}")),
            };
            app.order_relation_members(ordering);
        }
        "relation-hover" => {
            // relation-hover INDEX|none
            let text = rest.trim();
            if text.is_empty() || text == "none" {
                app.shell.relation_editor.hover_member = None;
            } else {
                let index: usize = text
                    .parse()
                    .map_err(|_| "member index is not a number".to_owned())?;
                let id = app
                    .shell
                    .relation_editor
                    .target
                    .ok_or_else(|| "open a relation first".to_owned())?;
                let member = app
                    .editor
                    .data
                    .relation(id)
                    .and_then(|relation| relation.members.get(index))
                    .ok_or_else(|| format!("relation {id} has no member {index}"))?;
                app.shell.relation_editor.hover_member = Some(match member.kind.as_str() {
                    "node" => PrimitiveRef::Node(member.id),
                    "way" => PrimitiveRef::Way(member.id),
                    _ => PrimitiveRef::Relation(member.id),
                });
            }
        }
        "relation-add-id" => {
            app.shell.relation_editor.add_id = rest.trim().to_owned();
            app.add_relation_member_by_id();
        }
        "relation-filter" => {
            app.shell.relation_editor.member_filter = rest.trim().to_owned();
        }
        "relations-target" => {
            let primitive = parse_primitive(rest)?;
            let PrimitiveRef::Relation(id) = primitive else {
                return Err(format!("{} is not a relation", primitive.label()));
            };
            app.relations_panel.target = Some(id);
        }
        "relations-filter" => {
            app.relations_panel.member_filter = rest.trim().to_owned();
        }
        "relations-add-open" => app.relations_panel.add_open = true,
        "relations-add-filter" => {
            app.relations_panel.add_filter = rest.trim().to_owned();
        }
        "relations-add-target" => {
            let primitive = parse_primitive(rest)?;
            let PrimitiveRef::Relation(id) = primitive else {
                return Err(format!("{} is not a relation", primitive.label()));
            };
            app.relations_panel.add_target = Some(id);
        }
        "relations-add-role" => {
            app.relations_panel.add_role = rest.trim().to_owned();
        }
        "relations-new-open" => app.relations_panel.new_open = true,
        "relations-new-role" => {
            app.relations_panel.new_role = rest.trim().to_owned();
        }
        "relations-remove-open" => app.relations_panel.remove_open = true,
        "relation-remove" => {
            let indices: Result<Vec<usize>, String> = rest
                .split_whitespace()
                .map(|index| {
                    index
                        .parse()
                        .map_err(|_| "member index is not a number".to_owned())
                })
                .collect();
            app.remove_relation_members(&indices?);
        }
        other => return Err(format!("unknown command {other}")),
    }
    Ok(())
}

/// Fills a conflict item for the screenshot/test state: the server copy is
/// the local primitive with a newer version and optional extra tags. Tokens:
/// `KEY=VALUE` sets a tag, `-KEY` removes one, `+nd:ID` appends a way node,
/// `+member:kind:id:role` appends a relation member and `@lat,lon` moves a node.
fn add_demo_conflict(
    app: &mut RosmApp,
    primitive: PrimitiveRef,
    version: u32,
    tokens: &[(String, String)],
) {
    let mut server = crate::osm::DataSet::default();
    let my_version = match primitive {
        PrimitiveRef::Node(id) => app.data().node(id).map(|node| {
            let my_version = node.meta.version;
            let mut node = node.clone();
            node.meta.version = version;
            for (token, value) in tokens {
                match token.as_str() {
                    _ if token.starts_with('-') => {
                        node.tags.remove(&token[1..]);
                    }
                    _ if token.starts_with('@') => {
                        if let Some((lat, lon)) = token[1..].split_once(',')
                            && let (Ok(lat), Ok(lon)) = (lat.parse(), lon.parse())
                        {
                            node.lat = lat;
                            node.lon = lon;
                        }
                    }
                    _ => node.tags.put(token.clone(), value.clone()),
                }
            }
            server.insert_node(node);
            my_version
        }),
        PrimitiveRef::Way(id) => app.data().way(id).map(|way| {
            let my_version = way.meta.version;
            let mut way = way.clone();
            way.meta.version = version;
            for (token, value) in tokens {
                if let Some(node) = token.strip_prefix("+nd:") {
                    if let Ok(node) = node.parse() {
                        way.nodes.push(node);
                    }
                } else if let Some(key) = token.strip_prefix('-') {
                    way.tags.remove(key);
                } else {
                    way.tags.put(token.clone(), value.clone());
                }
            }
            server.insert_way(way);
            my_version
        }),
        PrimitiveRef::Relation(id) => app.data().relation(id).map(|relation| {
            let my_version = relation.meta.version;
            let mut relation = relation.clone();
            relation.meta.version = version;
            for (token, value) in tokens {
                if let Some(member) = token.strip_prefix("+member:") {
                    let mut parts = member.splitn(3, ':');
                    let kind = parts.next().unwrap_or("node").to_owned();
                    let id = parts.next().unwrap_or_default().parse().unwrap_or(0);
                    let role = parts.next().unwrap_or_default().to_owned();
                    relation.members.push(crate::osm::Member { kind, id, role });
                } else if let Some(key) = token.strip_prefix('-') {
                    relation.tags.remove(key);
                } else {
                    relation.tags.put(token.clone(), value.clone());
                }
            }
            server.insert_relation(relation);
            my_version
        }),
    };
    let Some(my_version) = my_version else {
        return;
    };
    let item = crate::services::ConflictItem::new(primitive, Some(server), version, my_version)
        .with_local(app.data());
    app.services.conflicts.open = true;
    app.services.conflicts.items.push(item);
}

/// Scripted imagery never touches the network: a screenshot stays offline
/// and deterministic, and the failed tiles are remembered like real ones.
struct NoTileFetcher;

impl crate::layers::TileFetcher for NoTileFetcher {
    fn fetch(&self, _url: &str) -> Result<Vec<u8>, String> {
        Err("offline script".to_owned())
    }
}

/// A solid-colour tile as a pre-encoded PNG: the docs shots draw real imagery
/// without a tile server.
struct SolidTileFetcher {
    png: Vec<u8>,
}

impl SolidTileFetcher {
    fn new(rgba: [u8; 4]) -> Self {
        let image = image::RgbaImage::from_pixel(256, 256, image::Rgba(rgba));
        let mut png = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut png),
                image::ImageFormat::Png,
            )
            .expect("a solid PNG encodes");
        Self { png }
    }
}

impl crate::layers::TileFetcher for SolidTileFetcher {
    fn fetch(&self, _url: &str) -> Result<Vec<u8>, String> {
        Ok(self.png.clone())
    }
}

/// `#rgb`, `#rrggbb` or a bare hex triplet, opaque.
fn parse_hex_rgba(text: &str) -> Option<[u8; 4]> {
    let hex = text.trim().trim_start_matches('#');
    let hex: String = if hex.len() == 3 {
        hex.chars().flat_map(|ch| [ch, ch]).collect()
    } else {
        hex.to_owned()
    };
    if hex.len() != 6 {
        return None;
    }
    let value = u32::from_str_radix(&hex, 16).ok()?;
    Some([(value >> 16) as u8, (value >> 8) as u8, value as u8, 255])
}

/// Whether a validator finding's test, message or description contains
/// `needle` (already lower-cased).
fn finding_matches(
    error: &rosm_core::validation::ValidationError,
    needle: &str,
) -> bool {
    error.test.to_lowercase().contains(needle)
        || error.message.to_lowercase().contains(needle)
        || error
            .description
            .as_deref()
            .is_some_and(|text| text.to_lowercase().contains(needle))
}

/// Live node/way/relation counts of one data set.
fn layer_counts(data: &crate::osm::DataSet) -> (usize, usize, usize) {
    (
        data.nodes.values().filter(|node| !node.deleted).count(),
        data.ways.values().filter(|way| !way.deleted).count(),
        data.relations
            .values()
            .filter(|relation| !relation.deleted)
            .count(),
    )
}

fn selected(app: &RosmApp) -> Result<PrimitiveRef, String> {
    app.shell
        .selection
        .single()
        .ok_or_else(|| "select exactly one primitive first".to_owned())
}

fn split_key_value(text: &str) -> Result<(&str, &str), String> {
    let (key, value) = text
        .split_once(char::is_whitespace)
        .ok_or_else(|| format!("expected KEY VALUE, got {text:?}"))?;
    let key = key.trim();
    let value = value.trim();
    if key.is_empty() {
        return Err("the tag key is empty".to_owned());
    }
    Ok((key, value))
}

fn parse_primitive(text: &str) -> Result<PrimitiveRef, String> {
    PrimitiveRef::parse(text)
        .ok_or_else(|| format!("expected node:ID, way:ID or relation:ID, got {text:?}"))
}

fn parse_node(text: &str) -> Result<i64, String> {
    match parse_primitive(text)? {
        PrimitiveRef::Node(id) => Ok(id),
        primitive => Err(format!("{} is not a node", primitive.label())),
    }
}

/// A non-negative index argument.
fn parse_index(text: Option<&str>, what: &str) -> Result<usize, String> {
    text.and_then(|value| value.parse().ok())
        .ok_or_else(|| what.to_owned())
}

/// The GPX layer at `index`, or an error naming the problem.
fn gpx_layer(app: &mut RosmApp, index: usize) -> Result<&mut crate::layers::GpxLayer, String> {
    match app.layers.items.get_mut(index) {
        Some(crate::layers::Layer::Gpx(layer)) => Ok(layer),
        _ => Err(format!("no GPX layer at index {index}")),
    }
}

fn parse_lat_lon(text: &str) -> Result<(f64, f64), String> {
    let mut parts = text.split_whitespace();
    let lat = parse_f64(parts.next(), "latitude")?;
    let lon = parse_f64(parts.next(), "longitude")?;
    Ok((lat, lon))
}

fn parse_f64(text: Option<&str>, what: &str) -> Result<f64, String> {
    text.ok_or_else(|| format!("missing {what}"))?
        .parse()
        .map_err(|_| format!("{what} is not a number"))
}

fn parse_tool(text: &str) -> Result<Tool, String> {
    match text {
        "select" | "move" => Ok(Tool::Select),
        "add" | "draw-node" | "draw-way" | "node" | "way" => Ok(Tool::Add),
        "improve" | "accuracy" => Ok(Tool::Improve),
        "insert" => Ok(Tool::Insert),
        "split" => Ok(Tool::Split),
        "lasso" => Ok(Tool::Lasso),
        "extrude" => Ok(Tool::Extrude),
        "parallel" => Ok(Tool::Parallel),
        "delete" => Ok(Tool::Delete),
        "playhead" | "play-head" => Ok(Tool::PlayHead),
        other => Err(format!("unknown tool {other}")),
    }
}

/// `cursor-at X Y` in screen points, or `cursor-at node:ID|way:ID` to place
/// the pointer on a primitive once the map is laid out.
fn parse_forced_pointer(text: &str) -> Result<crate::cursor::ForcedPointer, String> {
    let mut parts = text.split_whitespace();
    let first = parts
        .next()
        .ok_or_else(|| "cursor-at needs X Y or node:ID/way:ID".to_owned())?;
    if first.contains(':') {
        return Ok(crate::cursor::ForcedPointer::Primitive(
            parse_primitive(first)?,
        ));
    }
    let x: f32 = first
        .parse()
        .map_err(|_| format!("cursor-at X is not a number: {first:?}"))?;
    let y: f32 = parts
        .next()
        .ok_or_else(|| "cursor-at needs X and Y".to_owned())?
        .parse()
        .map_err(|_| "cursor-at Y is not a number".to_owned())?;
    Ok(crate::cursor::ForcedPointer::Screen(egui::pos2(x, y)))
}

/// `cursor-modifiers [shift] [ctrl] [alt]`, or `none`/empty to read the real
/// modifiers again.
fn parse_forced_modifiers(text: &str) -> Result<Option<(bool, bool, bool)>, String> {
    let mut shift = false;
    let mut ctrl = false;
    let mut alt = false;
    let mut any = false;
    for part in text.split_whitespace() {
        match part {
            "none" => return Ok(None),
            "shift" => shift = true,
            "ctrl" | "control" => ctrl = true,
            "alt" => alt = true,
            other => return Err(format!("unknown cursor modifier {other:?}")),
        }
        any = true;
    }
    Ok(any.then_some((shift, ctrl, alt)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> String {
        r#"<osm version='0.6'>
          <node id='1' lat='52.90' lon='8.40'/>
          <node id='2' lat='52.91' lon='8.41'/>
          <way id='10'><nd ref='1'/><nd ref='2'/></way>
        </osm>"#
            .to_owned()
    }

    fn app() -> RosmApp {
        RosmApp::new(rosm_core::xml::parse_str(&fixture()))
    }

    #[test]
    fn click_script_command_queues_canvas_clicks() {
        use crate::osm::PrimitiveRef;
        let mut app = app();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        app.fit_if_needed(rect);
        run_script(&mut app, "click 52.90 8.40 2\n").unwrap();
        assert_eq!(app.pending_canvas_clicks.len(), 2);
        app.run_pending_canvas_clicks(rect);
        assert!(app.pending_canvas_clicks.is_empty());
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Way(10)));
    }

    #[test]
    fn cursor_script_commands_place_the_pointer_and_modifiers() {
        use crate::cursor::ForcedPointer;
        let mut app = app();
        run_script(
            &mut app,
            "cursor-mode select\ncursor-at 12 34\ncursor-modifiers shift ctrl\n",
        )
        .unwrap();
        assert_eq!(app.shell.tool, Tool::Select);
        assert_eq!(
            app.forced_pointer,
            Some(ForcedPointer::Screen(egui::pos2(12.0, 34.0)))
        );
        assert_eq!(app.forced_modifiers, Some((true, true, false)));

        run_script(
            &mut app,
            "cursor-mode draw\ncursor-at way:10\ncursor-modifiers none\ncursor-off\n",
        )
        .unwrap();
        assert_eq!(app.shell.tool, Tool::Add);
        assert_eq!(app.forced_modifiers, None);
        assert_eq!(app.forced_pointer, None);

        // A primitive target is kept until the map rectangle is known.
        run_script(&mut app, "cursor-at node:1\n").unwrap();
        assert_eq!(
            app.forced_pointer,
            Some(ForcedPointer::Primitive(PrimitiveRef::Node(1)))
        );
        assert!(run_script(&mut app, "cursor-mode bogus\n").is_err());
        assert!(run_script(&mut app, "cursor-modifiers hyper\n").is_err());
    }

    #[test]
    fn language_script_command_switches_the_catalog() {
        let mut app = app();
        run_script(&mut app, "language de\npreferences\n").unwrap();
        assert_eq!(app.shell.language.code(), "de");
        assert_eq!(app.shell.language.t("Preferences"), "Einstellungen");
        assert!(app.shell.preferences.open);
        assert!(run_script(&mut app, "language\n").is_err());
        // A screenshot can scroll the tab body to an entry below the fold.
        run_script(&mut app, "preferences-scroll 120\n").unwrap();
        assert_eq!(app.shell.preferences.scroll, Some(120.0));
        assert!(run_script(&mut app, "preferences-scroll -1\n").is_err());
        assert!(run_script(&mut app, "preferences-scroll sideways\n").is_err());
    }

    #[test]
    fn plugin_script_commands_change_the_registry() {
        let mut app = app();
        run_script(
            &mut app,
            "plugin-enable fixme-checker\nplugin-enable oneway-arrows\nplugin-disable oneway-arrows\nplugin-apply\n",
        )
        .unwrap();
        assert!(app.plugins.is_active("fixme-checker"));
        assert!(!app.plugins.is_active("oneway-arrows"));

        let error = run_script(&mut app, "plugin-enable no-such-plugin\n").unwrap_err();
        assert!(error.contains("unknown plugin"), "{error}");
    }

    #[test]
    fn plugin_map_mode_script_commands_toggle_and_edit() {
        let mut app = app();
        let guest = include_str!("../../rosm-core/tests/plugins/example.wat");
        let plugin =
            rosm_core::plugin::wasm::WasmPlugin::from_bytes(guest.as_bytes(), Default::default())
                .expect("loads");
        app.plugins = rosm_core::plugin::Registry::with_builtins_and(vec![Box::new(plugin)]);
        run_script(
            &mut app,
            "plugin-enable example\nplugin-mode example:buildings\nplugin-event press\n",
        )
        .unwrap();
        assert_eq!(
            app.plugin_mode.as_ref().map(|active| active.mode.id.as_str()),
            Some("buildings")
        );
        // Scripted events land once the canvas rectangle is known.
        app.run_pending_plugin_events(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 600.0),
        ));
        assert!(
            app.data()
                .ways
                .values()
                .any(|way| way.tags.get("building") == Some("yes"))
        );
        let error = run_script(&mut app, "plugin-mode example:missing\n").unwrap_err();
        assert!(error.contains("unknown plugin map mode"), "{error}");
    }

    #[test]
    fn draws_tags_and_moves_through_the_app() {
        let mut app = app();
        run_script(
            &mut app,
            r#"
            # draw a new way, then tag it
            draw-begin
            draw-at 52.92 8.42
            draw-at 52.93 8.43
            draw-end
            tag highway residential
            tag name Demo road
            move-node node:1 52.95 8.45
            "#,
        )
        .unwrap();

        let PrimitiveRef::Way(id) = app.shell.selection.single().unwrap() else {
            panic!("the new way is selected");
        };
        let way = app.data().way(id).unwrap();
        assert_eq!(way.tags.get("highway"), Some("residential"));
        assert_eq!(way.tags.get("name"), Some("Demo road"));
        assert_eq!(app.data().node(1).unwrap().lat, 52.95);

        app.undo(); // the move
        assert_eq!(app.data().node(1).unwrap().lat, 52.90);
    }

    #[test]
    fn delete_then_undo_restores_the_primitive() {
        let mut app = app();
        run_script(&mut app, "delete way:10\nundo\n").unwrap();
        assert!(!app.data().way(10).unwrap().deleted);
    }

    #[test]
    fn errors_name_the_line() {
        let mut app = app();
        let error = run_script(&mut app, "select node:1\nbogus\n").unwrap_err();
        assert!(error.starts_with("script line 2:"), "{error}");
        assert!(error.contains("unknown command"), "{error}");
    }

    #[test]
    fn tagging_needs_one_selection() {
        let mut app = app();
        let error = run_script(&mut app, "tag name X\n").unwrap_err();
        assert!(error.contains("select exactly one"), "{error}");
    }

    #[test]
    fn drawing_can_snap_to_an_existing_node() {
        let mut app = app();
        let node = app.editor.add_node(52.95, 8.45).unwrap();
        run_script(
            &mut app,
            &format!("draw-begin\ndraw-node node:{node}\ndraw-at 52.92 8.42\ndraw-end\n"),
        )
        .unwrap();
        assert!(app.data().ways.values().any(|way| way.nodes.len() == 2));
    }

    #[test]
    fn snapping_to_a_missing_node_leaves_the_draft_alone() {
        let mut app = app();
        run_script(&mut app, "draw-begin\ndraw-node node:999\n").unwrap();
        assert!(!app.draft.is_active());
        assert!(app.shell.status.contains("not in the data"));
    }

    #[test]
    fn inserting_a_node_into_a_way_segment() {
        let mut app = app();
        run_script(&mut app, "insert way:10 0 52.905 8.405\n").unwrap();
        assert_eq!(app.data().way(10).unwrap().nodes.len(), 3);
        run_script(&mut app, "undo\n").unwrap();
        assert_eq!(app.data().way(10).unwrap().nodes.len(), 2);
    }

    #[test]
    fn drawing_extends_a_way_from_the_script() {
        let mut app = app();
        run_script(
            &mut app,
            "draw-from way:10\ndraw-at 52.92 8.42\ndraw-at 52.93 8.43\ndraw-end\n",
        )
        .unwrap();
        assert_eq!(app.data().way(10).unwrap().nodes.len(), 4);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Way(10)));
    }

    #[test]
    fn search_script_opens_the_dialog_and_selects() {
        let mut app = app();
        run_script(&mut app, "search type:way\nsearch-select\n").unwrap();
        assert!(app.shell.search_dialog);
        assert_eq!(app.shell.search_results.len(), 1);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Way(10)));
        assert_eq!(app.shell.search_history, vec!["type:way"]);
    }

    #[test]
    fn way_operations_run_from_the_script() {
        let mut app = app();
        run_script(&mut app, "select way:10\nreverse\n").unwrap();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![2, 1]);
        run_script(&mut app, "undo\n").unwrap();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2]);
    }

    #[test]
    fn timed_runs_report_one_entry_per_command() {
        let mut app = app();
        let timings =
            run_script_timed(&mut app, "# a comment\nselect node:1\n\nzoom 12\n").unwrap();
        assert_eq!(timings.len(), 2);
        assert_eq!(timings[0].line, 2);
        assert_eq!(timings[0].command, "select node:1");
        assert_eq!(timings[1].line, 4);
        assert!(timings.iter().all(|timing| timing.elapsed.as_nanos() > 0));
    }

    #[test]
    fn pan_and_zoom_change_the_viewport_without_a_rendered_frame() {
        let mut app = app();
        run_script(&mut app, "view 52.9 8.4 14\npan 100 -50\nzoom 16\n").unwrap();
        assert!((app.map.zoom_level() - 16.0).abs() < 1e-9);
        assert_ne!(app.map.center_lat, 52.9);
        assert_ne!(app.map.center_lon, 8.4);
    }

    #[test]
    fn add_node_selects_the_new_primitive() {
        let mut app = app();
        run_script(&mut app, "add-node 52.95 8.45\n").unwrap();
        let Some(PrimitiveRef::Node(id)) = app.shell.selection.single() else {
            panic!("the new node is selected");
        };
        assert_eq!(app.data().node(id).unwrap().lat, 52.95);
    }

    #[test]
    fn select_way_node_then_split_makes_two_ways() {
        let mut app = app();
        run_script(
            &mut app,
            "draw-begin\ndraw-at 52.92 8.42\ndraw-at 52.93 8.43\ndraw-at 52.94 8.44\ndraw-end\nselect-way-node way:-1 1\nsplit\n",
        )
        .unwrap();
        let live_ways = app
            .data()
            .ways
            .values()
            .filter(|way| !way.deleted)
            .count();
        assert_eq!(live_ways, 3, "way 10 plus the two split chunks");
    }

    #[test]
    fn validator_find_and_lacks_follow_a_tag_fix() {
        let mut app = app();
        run_script(
            &mut app,
            "add-node 52.95 8.45\n\
             tag name Dogfood bench\n\
             tag name:en Wrong translation\n\
             validate\n\
             validator-find Dogfood bench\n\
             tag name:en Dogfood bench\n\
             validate\n\
             validator-lacks Dogfood bench\n",
        )
        .unwrap();
        assert!(app.validator.errors.iter().all(|error| {
            !error.summary().contains("Dogfood bench")
        }));
    }

    #[test]
    fn validator_fix_applies_the_first_matching_fix() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'/>
              <node id='2' lat='52.91' lon='8.41'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way>
              <way id='11'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way>
            </osm>"#,
        ));
        run_script(
            &mut app,
            "validate\nvalidator-fix Duplicated ways\nvalidator-lacks Duplicated ways\n",
        )
        .unwrap();
        assert_eq!(
            app.data()
                .ways
                .values()
                .filter(|way| !way.deleted)
                .count(),
            1
        );
    }

    #[test]
    fn select_search_uses_the_search_expression() {
        let mut app = app();
        run_script(&mut app, "select-search type:way\n").unwrap();
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Way(10)));
        assert!(run_script(&mut app, "select-search (\n").is_err());
    }

    #[test]
    fn close_dialog_dismisses_the_frontmost_window() {
        let mut app = app();
        run_script(&mut app, "help\nclose-dialog\n").unwrap();
        assert!(!app.shell.help.open);
        run_script(&mut app, "cheatsheet\nclose-dialog\n").unwrap();
        assert!(!app.shell.shortcuts_dialog);
        assert!(run_script(&mut app, "close-dialog\n").is_ok());
    }

    #[test]
    fn overlay_dock_and_notes_commands_run() {
        let mut app = app();
        run_script(
            &mut app,
            "help\ndock-section tags off\ndock-section relations off\ndock off\n\
             gpx fixtures/track.gpx\ngpx-remove 0\n\
             notes-demo\nnote-filter open\nnote-detail 102\nnote-detail-close\n\
             notes-layer off\nclose-dialog\n",
        )
        .unwrap();
        assert!(!app.shell.help.open);
        assert!(!app.shell.tags_section_open);
        assert!(!app.shell.relations_section_open);
        assert!(!app.shell.right_dock_open);
        assert!(app.layers.items.is_empty());
        assert!(!app.services.notes.visible);
        assert_eq!(app.services.notes.mode, crate::services::NoteFilter::Open);
        assert!(!app.services.notes.detail_open);
        assert!(run_script(&mut app, "dock-section bogus\n").is_err());
    }

    #[test]
    fn layer_move_and_drag_commands_reorder_the_dock() {
        use crate::layer_dock::{LayerDrop, LayerRef, order};
        let mut app = app();
        run_script(&mut app, "layer-add\nlayer-add\n").unwrap();
        app.sync_layer_order();
        let before = order(&app);
        assert_eq!(before.len(), 3);
        run_script(&mut app, &format!("layer-move {} down\n", before[0].key())).unwrap();
        assert_eq!(order(&app)[0], before[1]);
        assert_eq!(order(&app)[1], before[0]);

        run_script(&mut app, "layer-drag data:0 above data:1\n").unwrap();
        let drag = app.layer_dock.drag.clone().unwrap();
        assert!(drag.scripted);
        assert_eq!(
            drag.target,
            Some(LayerDrop {
                layer: LayerRef::Data(1),
                above: true
            })
        );
        assert!(run_script(&mut app, "layer-move data:9 up\n").is_err());
    }

    #[test]
    fn gpx_depth_commands_edit_and_undo() {
        let mut app = app();
        run_script(
            &mut app,
            "gpx fixtures/gpx-depth.gpx\n\
             gpx-color 0 speed\n\
             gpx-select-track 0 0\n\
             gpx-profile 0 on\n\
             gpx-profile-hover 0 100\n\
             gpx-profile-zoom 0 2 100\n",
        )
        .unwrap();
        fn layer(app: &RosmApp) -> &crate::layers::GpxLayer {
            match app.layers.items.first() {
                Some(crate::layers::Layer::Gpx(layer)) => layer,
                _ => panic!("expected a GPX layer"),
            }
        }
        assert_eq!(layer(&app).color_mode, crate::gpx::GpxColorMode::Speed);
        assert_eq!(layer(&app).selected_track, 0);
        assert!(layer(&app).profile_open);
        assert!(layer(&app).profile.hovered.is_some());
        assert!(layer(&app).profile.zoom > 1.0);

        run_script(&mut app, "gpx-split 0 0 0 5\n").unwrap();
        assert_eq!(layer(&app).gpx.tracks.len(), 3);
        run_script(&mut app, "gpx-merge-tracks 0 0 1\n").unwrap();
        assert_eq!(layer(&app).gpx.tracks.len(), 2);
        run_script(&mut app, "gpx-reverse 0 0\n").unwrap();
        run_script(&mut app, "gpx-thin 0 0 100\n").unwrap();
        run_script(&mut app, "gpx-delete-points 0 0 0 0 2\n").unwrap();
        run_script(&mut app, "gpx-delete-track 0 0\n").unwrap();
        assert_eq!(layer(&app).gpx.tracks.len(), 1);

        // Six edits, six undo steps back to the imported state.
        for _ in 0..6 {
            run_script(&mut app, "gpx-undo 0\n").unwrap();
        }
        assert_eq!(layer(&app).gpx.tracks.len(), 2);
        run_script(&mut app, "gpx-redo 0\n").unwrap();
        assert_eq!(layer(&app).gpx.tracks.len(), 3);

        assert!(run_script(&mut app, "gpx-color 0 bogus\n").is_err());
        assert!(run_script(&mut app, "gpx-reverse 9 0\n").is_err());
        assert!(run_script(&mut app, "gpx-merge-tracks 0 0 0\n").is_err());
    }

    #[test]
    fn save_as_counts_and_layer_compare_round_trip() {
        let dir = std::env::temp_dir().join(format!(
            "rosm-gui-script-roundtrip-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("roundtrip.osm");
        let mut app = app();
        run_script(
            &mut app,
            &format!(
                "save-as {}\nlayer-open {}\ncompare-counts 0\nexpect-counts 2 1 0\nlayer-remove 1\ncounts\n",
                path.display(),
                path.display()
            ),
        )
        .unwrap();
        assert_eq!(app.data_layer_count(), 1);
        assert!(run_script(&mut app, "expect-counts 9 9 9\n").is_err());
    }

    #[test]
    fn tile_overlay_and_cache_script_commands_drive_the_layers() {
        let dir = std::env::temp_dir().join(format!(
            "rosm-gui-script-tile-cache-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = app();
        run_script(
            &mut app,
            &format!(
                "imagery-solid #336699\ntile-info on\ntile-bounds on\n\
                 tile-cache {}\ntile-cache-fill 3\ntile-cache-dialog\n",
                dir.join("cache").display()
            ),
        )
        .unwrap();
        assert!(app.layers.tile_info_visible);
        assert!(app.layers.tile_bounds_visible);
        assert_eq!(app.layers.tile_cache_stats.files, 3);
        assert!(app.layers.imagery_cache_dialog);
        let imagery = app.layers.topmost_imagery().expect("the solid layer is open");
        assert_eq!(imagery.attribution, "© Synthetic tile source");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
