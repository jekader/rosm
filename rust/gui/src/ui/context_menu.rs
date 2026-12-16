//! The map's right-click menu.
//!
//! Over a primitive the menu first selects what was clicked (unless it is
//! already part of the selection) and then lists the actions that apply to the
//! selected objects. Over empty map it offers the clipboard, selection,
//! viewport and download actions. Every entry runs through the same command
//! registry as the menu bar, so shortcuts, labels and enabled states stay in
//! sync with the menus.

use egui::{Frame, Id, Key, Order, Rect};
use rosm_core::api::Bounds;

use super::menu;
use super::shortcuts::Command;
use crate::app::RosmApp;
use crate::osm::{self, PrimitiveRef};

/// What the map menu was opened on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapContextTarget {
    Primitive(PrimitiveRef),
    Empty { lat: f64, lon: f64 },
}

/// An open map context menu: where it is and what it points at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapContextMenu {
    pub pos: egui::Pos2,
    pub target: MapContextTarget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ContextAction {
    Command(Command),
    ShowTags,
    CreateRelation,
    DownloadHere,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ContextEntry {
    action: ContextAction,
    separator: bool,
}

impl ContextAction {
    fn label(self, tr: crate::i18n::Language) -> &'static str {
        match self {
            Self::Command(Command::ZoomToSelection) => tr.t("Zoom to selection"),
            Self::Command(Command::Inspect) => tr.t("Advanced info"),
            Self::Command(Command::Copy) => tr.t("Copy"),
            Self::Command(Command::CopyCoordinates) => tr.t("Copy coordinates"),
            Self::Command(Command::CopyUrl) => tr.t("Copy server URLs"),
            Self::Command(Command::ObjectHistory) => tr.t("Object history"),
            Self::Command(Command::Delete) => tr.t("Delete selection"),
            Self::Command(Command::SplitWay) => tr.t("Split way"),
            Self::Command(Command::ReverseWay) => tr.t("Reverse ways"),
            Self::Command(Command::CombineWays) => tr.t("Combine ways"),
            Self::Command(Command::MergeNodes) => tr.t("Merge nodes"),
            Self::Command(Command::MergeSelection) => tr.t("Merge selection"),
            Self::Command(Command::JoinNodeToWay) => tr.t("Join node to way"),
            Self::Command(Command::MoveNodeOntoWay) => tr.t("Move node onto way"),
            Self::Command(Command::Paste) => tr.t("Paste"),
            Self::Command(Command::PasteAtSource) => tr.t("Paste at source"),
            Self::Command(Command::SelectAll) => tr.t("Select all"),
            Self::Command(Command::ZoomToLayer) => tr.t("Zoom to layer"),
            Self::Command(Command::Fit) => tr.t("Fit to data"),
            Self::Command(_) => tr.t("Action"),
            Self::ShowTags => tr.t("Show tags"),
            Self::CreateRelation => tr.t("Create relation from selection"),
            Self::DownloadHere => tr.t("Download here"),
        }
    }
}

/// Opens the menu at `pos`, selecting the primitive under the pointer when it
/// is not in the current selection yet.
pub fn open_at(app: &mut RosmApp, rect: Rect, pos: egui::Pos2) {
    let target = match app.map.hit_test(rect, pos, app.data()) {
        Some(primitive) => {
            if !app.shell.selection.contains(primitive) {
                app.select_primitive(primitive);
            }
            MapContextTarget::Primitive(primitive)
        }
        None => {
            let (lat, lon) = app.map.lat_lon_at(rect, pos);
            MapContextTarget::Empty { lat, lon }
        }
    };
    app.shell.context_menu = Some(MapContextMenu { pos, target });
}

/// Turns a scripted request into an open menu once the canvas has a rectangle.
fn place_requested(app: &mut RosmApp, rect: Rect) {
    let Some(target) = app.shell.context_menu_request.take() else {
        return;
    };
    if let MapContextTarget::Primitive(primitive) = target
        && !app.shell.selection.contains(primitive)
    {
        app.select_primitive(primitive);
    }
    let pos = match target {
        MapContextTarget::Primitive(primitive) => {
            osm::selection_bounds(&app.editor.data, &[primitive])
                .map(|(min_lat, min_lon, max_lat, max_lon)| {
                    app.map
                        .screen_pos(rect, (min_lat + max_lat) / 2.0, (min_lon + max_lon) / 2.0)
                })
                .unwrap_or_else(|| rect.center())
        }
        MapContextTarget::Empty { lat, lon } => app.map.screen_pos(rect, lat, lon),
    };
    app.shell.context_menu = Some(MapContextMenu { pos, target });
}

/// Draws the open map menu, if any. Called at the end of the canvas frame so
/// the menu floats over the map and the chrome.
pub fn show(app: &mut RosmApp, ui: &mut egui::Ui, rect: Rect) {
    place_requested(app, rect);
    let Some(menu_state) = app.shell.context_menu else {
        return;
    };
    let ctx = ui.ctx().clone();
    let tr = app.shell.language;
    let scale = app.shell.chrome_scale();
    let margin = egui::Margin::symmetric(
        (6.0 * scale).round() as i8,
        (5.0 * scale).round() as i8,
    );
    let entries = entries(app, menu_state.target);
    let mut close = false;

    let area = egui::Area::new(Id::unique("map_context_menu"))
        .order(Order::Foreground)
        .fixed_pos(menu_state.pos)
        .constrain(true)
        .fade_in(false)
        .show(&ctx, |ui| {
            Frame::new()
                .fill(ui.visuals().window_fill)
                .stroke(ui.visuals().window_stroke)
                .corner_radius(ui.visuals().menu_corner_radius)
                .inner_margin(margin)
                .show(ui, |ui| {
                    ui.set_min_width(224.0 * scale);
                    ui.spacing_mut().item_spacing.y = 3.0 * scale;
                    for entry in entries {
                        if entry.separator {
                            ui.separator();
                        }
                        match entry.action {
                            ContextAction::Command(command) => {
                                if menu::command_button(app, ui, entry.action.label(tr), command) {
                                    close = true;
                                }
                            }
                            ContextAction::ShowTags => {
                                if ui.button(entry.action.label(tr)).clicked() {
                                    app.shell.right_dock_open = true;
                                    app.shell.tags_section_open = true;
                                    app.ensure_tags();
                                    app.shell.set_status(app.shell.t("Opened the tag inspector"));
                                    close = true;
                                }
                            }
                            ContextAction::CreateRelation => {
                                if ui.button(entry.action.label(tr)).clicked() {
                                    app.create_relation_from_selection();
                                    close = true;
                                }
                            }
                            ContextAction::DownloadHere => {
                                if ui.button(entry.action.label(tr)).clicked() {
                                    if let MapContextTarget::Empty { lat, lon } = menu_state.target {
                                        download_here(app, lat, lon);
                                    }
                                    close = true;
                                }
                            }
                        }
                    }
                });
        });

    let clicked_outside = ctx.input(|input| {
        input.pointer.any_click()
            && !input.pointer.secondary_clicked()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|pos| !area.response.rect.contains(pos))
    });
    if close || clicked_outside || ctx.input(|input| input.key_pressed(Key::Escape)) {
        app.shell.context_menu = None;
    }
}

/// Primitive and empty-space entries. Geometry actions only appear when the
/// selection actually contains something they can work on.
fn entries(app: &RosmApp, target: MapContextTarget) -> Vec<ContextEntry> {
    let items = app.shell.selection.items();
    let nodes = items
        .iter()
        .filter(|primitive| matches!(primitive, PrimitiveRef::Node(_)))
        .count();
    let ways = items
        .iter()
        .filter(|primitive| matches!(primitive, PrimitiveRef::Way(_)))
        .count();
    let mut entries = Vec::new();
    match target {
        MapContextTarget::Primitive(_) => {
            push(&mut entries, ContextAction::Command(Command::ZoomToSelection), false);
            push(&mut entries, ContextAction::ShowTags, false);
            push(&mut entries, ContextAction::Command(Command::Inspect), false);
            push(&mut entries, ContextAction::Command(Command::Copy), true);
            if nodes > 0 {
                push(
                    &mut entries,
                    ContextAction::Command(Command::CopyCoordinates),
                    false,
                );
            }
            push(&mut entries, ContextAction::Command(Command::CopyUrl), false);
            push(
                &mut entries,
                ContextAction::Command(Command::ObjectHistory),
                true,
            );
            if ways > 0 {
                push(&mut entries, ContextAction::Command(Command::SplitWay), true);
                push(&mut entries, ContextAction::Command(Command::ReverseWay), false);
            }
            if ways >= 2 {
                push(&mut entries, ContextAction::Command(Command::CombineWays), false);
            }
            if nodes >= 2 {
                push(&mut entries, ContextAction::Command(Command::MergeNodes), true);
            }
            if !items.is_empty() && app.data_layers.len() > 1 {
                push(
                    &mut entries,
                    ContextAction::Command(Command::MergeSelection),
                    false,
                );
            }
            if nodes > 0 && ways > 0 {
                push(
                    &mut entries,
                    ContextAction::Command(Command::JoinNodeToWay),
                    true,
                );
                push(
                    &mut entries,
                    ContextAction::Command(Command::MoveNodeOntoWay),
                    false,
                );
            }
            push(&mut entries, ContextAction::CreateRelation, true);
            push(&mut entries, ContextAction::Command(Command::Delete), true);
        }
        MapContextTarget::Empty { .. } => {
            push(&mut entries, ContextAction::Command(Command::Paste), false);
            push(
                &mut entries,
                ContextAction::Command(Command::PasteAtSource),
                false,
            );
            push(&mut entries, ContextAction::Command(Command::SelectAll), true);
            push(
                &mut entries,
                ContextAction::Command(Command::ZoomToLayer),
                true,
            );
            push(&mut entries, ContextAction::Command(Command::Fit), false);
            push(&mut entries, ContextAction::DownloadHere, true);
        }
    }
    entries
}

fn push(entries: &mut Vec<ContextEntry>, action: ContextAction, separator: bool) {
    entries.push(ContextEntry { action, separator });
}

/// Opens the normal download dialog with a small box around the click.
fn download_here(app: &mut RosmApp, lat: f64, lon: f64) {
    const HALF_SPAN: f64 = 0.01;
    let bounds = Bounds::new(
        (lat - HALF_SPAN, lon - HALF_SPAN),
        (lat + HALF_SPAN, lon + HALF_SPAN),
    );
    app.services.download.set_bounds(bounds);
    app.services.download.error = None;
    app.services.download.confirm_large = false;
    app.services.download.needs_fit = true;
    app.services.download.ensure_background();
    app.services.download.open = true;
    app.shell.set_status(app.shell.t("Download from OSM: the box is centred on the map click"));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> RosmApp {
        RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'/>
              <node id='2' lat='52.91' lon='8.41'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
              <relation id='20'><member type='way' ref='10' role='outer'/></relation>
            </osm>"#,
        ))
    }

    fn actions(app: &RosmApp, target: MapContextTarget) -> Vec<ContextAction> {
        entries(app, target).into_iter().map(|entry| entry.action).collect()
    }

    #[test]
    fn a_node_menu_offers_node_and_common_actions() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Node(1));
        let actions = actions(&app, MapContextTarget::Primitive(PrimitiveRef::Node(1)));
        assert!(actions.contains(&ContextAction::Command(Command::CopyCoordinates)));
        assert!(actions.contains(&ContextAction::Command(Command::ZoomToSelection)));
        assert!(actions.contains(&ContextAction::Command(Command::ObjectHistory)));
        assert!(actions.contains(&ContextAction::CreateRelation));
        assert!(!actions.contains(&ContextAction::Command(Command::SplitWay)));
    }

    #[test]
    fn a_way_menu_offers_way_geometry() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Way(10));
        let actions = actions(&app, MapContextTarget::Primitive(PrimitiveRef::Way(10)));
        assert!(actions.contains(&ContextAction::Command(Command::SplitWay)));
        assert!(actions.contains(&ContextAction::Command(Command::ReverseWay)));
        assert!(!actions.contains(&ContextAction::Command(Command::CopyCoordinates)));
        assert!(!actions.contains(&ContextAction::Command(Command::JoinNodeToWay)));
    }

    #[test]
    fn a_mixed_selection_offers_join_node_to_way() {
        let mut app = app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(1), PrimitiveRef::Way(10)]);
        let actions = actions(&app, MapContextTarget::Primitive(PrimitiveRef::Way(10)));
        assert!(actions.contains(&ContextAction::Command(Command::JoinNodeToWay)));
        assert!(actions.contains(&ContextAction::Command(Command::MoveNodeOntoWay)));
    }

    #[test]
    fn empty_space_offers_paste_select_and_download() {
        let app = app();
        let actions = actions(&app, MapContextTarget::Empty { lat: 52.9, lon: 8.4 });
        assert!(actions.contains(&ContextAction::Command(Command::SelectAll)));
        assert!(actions.contains(&ContextAction::Command(Command::Paste)));
        assert!(actions.contains(&ContextAction::Command(Command::ZoomToLayer)));
        assert!(actions.contains(&ContextAction::DownloadHere));
        assert!(!actions.contains(&ContextAction::Command(Command::SplitWay)));
    }

}
