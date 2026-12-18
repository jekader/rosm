//! Toolbar and tool-strip icons.
//!
//! The SVG files are inlined from the bundled JOSM artwork at
//! `rust/gui/resources/images` (GPL-2.0-or-later, the same licence as ROSM;
//! see the repository `LICENSE`).
//! They are parsed by the same small SVG reader the MapCSS icons use, so no
//! extra image dependency or runtime file lookup is needed.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use egui::{Sense, Vec2};

use crate::svg::{self, IconShape};

/// The inline source for an icon name (`download_in_view`, `mapmode/move/move`).
fn source(name: &str) -> Option<&'static str> {
    Some(match name {
        "open" => include_str!("../../resources/images/open.svg"),
        "save" => include_str!("../../resources/images/save.svg"),
        "download" => include_str!("../../resources/images/download.svg"),
        "combineway" => include_str!("../../resources/images/combineway.svg"),
        "closedway" => include_str!("../../resources/images/data/closedway.svg"),
        "wayflip" => include_str!("../../resources/images/wayflip.svg"),
        "mirror" => include_str!("../../resources/images/mirror.svg"),
        "download_in_view" => include_str!("../../resources/images/download_in_view.svg"),
        "upload" => include_str!("../../resources/images/upload.svg"),
        "undo" => include_str!("../../resources/images/undo.svg"),
        "redo" => include_str!("../../resources/images/redo.svg"),
        // JOSM's default toolbar buttons for the search dialog and the
        // preferences.
        "dialogs/search" => include_str!("../../resources/images/dialogs/search.svg"),
        "preference" => include_str!("../../resources/images/preference.svg"),
        // JOSM's MapStatus field icons.
        "statusline/lat" => include_str!("../../resources/images/statusline/lat.svg"),
        "statusline/lon" => include_str!("../../resources/images/statusline/lon.svg"),
        "statusline/heading" => include_str!("../../resources/images/statusline/heading.svg"),
        "statusline/angle" => include_str!("../../resources/images/statusline/angle.svg"),
        "statusline/dist" => include_str!("../../resources/images/statusline/dist.svg"),
        "statusline/name" => include_str!("../../resources/images/statusline/name.svg"),
        "cursor/normal" => include_str!("../../resources/images/cursor/normal.svg"),
        "addnode" => include_str!("../../resources/images/addnode.svg"),
        "way-select" => include_str!("../../resources/images/way-select.svg"),
        "mapmode/node/autonode" => {
            include_str!("../../resources/images/mapmode/node/autonode.svg")
        }
        "mapmode/splitway" => {
            include_str!("../../resources/images/mapmode/splitway.svg")
        }
        "cursor/modifier/rope" => {
            include_str!("../../resources/images/cursor/modifier/rope.svg")
        }
        "mapmode/extrude/extrude" => {
            include_str!("../../resources/images/mapmode/extrude/extrude.svg")
        }
        "mapmode/improvewayaccuracy" => {
            include_str!("../../resources/images/mapmode/improvewayaccuracy.svg")
        }
        "mapmode/parallel" => {
            include_str!("../../resources/images/mapmode/parallel.svg")
        }
        "mapmode/move/move" => {
            include_str!("../../resources/images/mapmode/move/move.svg")
        }
        "mapmode/delete" => include_str!("../../resources/images/mapmode/delete.svg"),
        "mapmode/zoom" => include_str!("../../resources/images/mapmode/zoom.svg"),
        "mapmode/addnote" => include_str!("../../resources/images/mapmode/addnote.svg"),
        "mapmode/playheaddrag" => {
            include_str!("../../resources/images/mapmode/playheaddrag.svg")
        }
        "presets/landmark/building" => {
            include_str!("../../resources/images/presets/landmark/building.svg")
        }
        "layer/osmdata_small" => {
            include_str!("../../resources/images/layer/osmdata_small.svg")
        }
        "layer/gpx_small" => include_str!("../../resources/images/layer/gpx_small.svg"),
        "dialogs/notes/note_open" => {
            include_str!("../../resources/images/dialogs/notes/note_open.svg")
        }
        "preferences/imagery" => {
            include_str!("../../resources/images/preferences/imagery.svg")
        }
        _ => return None,
    })
}

/// The inlined icon a plugin map mode names, when the host knows it.
///
/// The names are the ones `rosm_core::plugin::MAP_MODE_ICONS` allows; an
/// unknown name is a plugin problem and the mode is dropped before it gets
/// here.
pub fn map_mode_icon(name: &str) -> Option<&'static str> {
    match name {
        "buildings" => Some("presets/landmark/building"),
        _ => None,
    }
}

/// Loads and caches an inlined icon. A failed parse is cached too.
pub fn load(name: &str) -> Option<Rc<IconShape>> {
    thread_local! {
        static CACHE: RefCell<HashMap<String, Option<Rc<IconShape>>>> =
            RefCell::new(HashMap::new());
    }
    CACHE.with(|cache| {
        if let Some(hit) = cache.borrow().get(name) {
            return hit.clone();
        }
        let shape = source(name)
            .and_then(svg::parse)
            .map(Rc::new)
            .filter(|shape| !shape.is_empty());
        cache.borrow_mut().insert(name.to_owned(), shape.clone());
        shape
    })
}

/// Draws an icon-only button with a selected/hover background.
pub fn icon_button(
    ui: &mut egui::Ui,
    name: &str,
    selected: bool,
    enabled: bool,
    size: Vec2,
    tooltip: &str,
) -> bool {
    icon_button_ex(ui, name, selected, enabled, size, tooltip, false)
}

/// [`icon_button`] with a small accent dot in the corner, for a button whose
/// state has an unsaved change (the Save button of a dirty document).
pub fn icon_button_with_badge(
    ui: &mut egui::Ui,
    name: &str,
    selected: bool,
    enabled: bool,
    size: Vec2,
    tooltip: &str,
) -> bool {
    icon_button_ex(ui, name, selected, enabled, size, tooltip, true)
}

fn icon_button_ex(
    ui: &mut egui::Ui,
    name: &str,
    selected: bool,
    enabled: bool,
    size: Vec2,
    tooltip: &str,
    badge: bool,
) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    // The corner radius, the glyph and the badge follow the same UI scale the
    // caller applied to `size`.
    let scale = crate::ui::theme::scale(ui.ctx());
    let visuals = ui.style().interact_selectable(&response, selected);
    if selected || (enabled && response.hovered()) {
        ui.painter().rect_filled(rect, 6.0 * scale, visuals.bg_fill);
    }
    match load(name) {
        Some(shape) => svg::paint(
            ui.painter(),
            &shape,
            rect.center(),
            (size.y - 6.0 * scale).max(8.0),
            if enabled { 1.0 } else { 0.3 },
        ),
        None => {
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "?",
                egui::FontId::proportional(12.0 * scale),
                visuals.text_color(),
            );
        }
    }
    if badge {
        ui.painter().circle_filled(
            rect.right_top() + egui::vec2(-4.0, 4.0) * scale,
            3.0 * scale,
            crate::ui::theme::ACCENT,
        );
    }
    let response = response.on_hover_text(tooltip);
    if enabled && response.clicked() {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_inlined_icon_parses() {
        for name in [
            "open",
            "save",
            "download",
            "combineway",
            "closedway",
            "wayflip",
            "mirror",
            "download_in_view",
            "upload",
            "undo",
            "redo",
            "cursor/normal",
            "addnode",
            "way-select",
            "mapmode/node/autonode",
            "mapmode/splitway",
            "cursor/modifier/rope",
            "mapmode/extrude/extrude",
            "mapmode/improvewayaccuracy",
            "mapmode/parallel",
            "mapmode/move/move",
            "mapmode/delete",
            "mapmode/addnote",
            "mapmode/playheaddrag",
        ] {
            let shape = load(name).unwrap_or_else(|| panic!("{name} parses"));
            assert!(!shape.is_empty(), "{name} draws something");
        }
    }

    #[test]
    fn every_layer_kind_has_a_drawable_icon() {
        for kind in [
            crate::layer_dock::LayerKind::Data,
            crate::layer_dock::LayerKind::Imagery,
            crate::layer_dock::LayerKind::Gpx,
            crate::layer_dock::LayerKind::Notes,
        ] {
            let name = kind.icon();
            let shape = load(name).unwrap_or_else(|| panic!("{name} parses"));
            assert!(!shape.is_empty(), "{name} draws something");
        }
    }
}
