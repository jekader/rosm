//! The Layers dock model: one row per layer and the actions on it.
//!
//! The dock renders exactly one row per OSM data layer, imagery/GPX layer and
//! (when notes are loaded) the notes overlay. Everything a row can do lives in
//! its right-click menu; the counts and per-type details are shown by the Info
//! window instead of as child lines under the row.

use rosm_core::api::Bounds;

use crate::app::RosmApp;
use crate::layers::Layer;
use crate::osm::DataSet;

/// The kind of map layer a dock row stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerKind {
    Data,
    Imagery,
    Gpx,
    Notes,
}

impl LayerKind {
    /// The inlined icon drawn before the layer name.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Data => "layer/osmdata_small",
            Self::Imagery => "preferences/imagery",
            Self::Gpx => "layer/gpx_small",
            Self::Notes => "dialogs/notes/note_open",
        }
    }

    pub fn label(self, tr: crate::i18n::Language) -> &'static str {
        match self {
            Self::Data => tr.t("Data layer"),
            Self::Imagery => tr.t("Imagery layer"),
            Self::Gpx => tr.t("GPX layer"),
            Self::Notes => tr.t("Notes layer"),
        }
    }
}

/// Which layer a row or a menu action refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerRef {
    /// Index in [`crate::data_layers::DataLayers::items`].
    Data(usize),
    /// Index in [`crate::layers::Layers::items`].
    Extra(usize),
    Notes,
}

impl LayerRef {
    /// `data:0`, `extra:1` or `notes`, for the scripted dock commands.
    pub fn key(self) -> String {
        match self {
            Self::Data(index) => format!("data:{index}"),
            Self::Extra(index) => format!("extra:{index}"),
            Self::Notes => "notes".to_owned(),
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text == "notes" {
            return Some(Self::Notes);
        }
        let (kind, index) = text.split_once(':')?;
        let index: usize = index.parse().ok()?;
        match kind {
            "data" => Some(Self::Data(index)),
            "extra" => Some(Self::Extra(index)),
            _ => None,
        }
    }
}

/// The dock's layer stack, top row first. The row at the top draws on top.
///
/// The entries are [`LayerRef`]s into the separate data and extra-layer lists.
/// A layer that is added joins at the top; removing one shifts the indexes of
/// the layers after it. [`Self::resolved`] repairs a stale stack (a layer added
/// or removed without going through the hooks) so the dock always shows every
/// layer exactly once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayerOrder {
    items: Vec<LayerRef>,
}

impl LayerOrder {
    /// The stack with stale entries dropped and missing layers added at the
    /// top. Does not change the stored order.
    pub fn resolved(&self, data_len: usize, extra_len: usize, notes: bool) -> Vec<LayerRef> {
        let valid = |layer: &LayerRef| match *layer {
            LayerRef::Data(index) => index < data_len,
            LayerRef::Extra(index) => index < extra_len,
            LayerRef::Notes => notes,
        };
        let mut order: Vec<LayerRef> = Vec::with_capacity(data_len + extra_len + usize::from(notes));
        for layer in &self.items {
            if valid(layer) && !order.contains(layer) {
                order.push(*layer);
            }
        }
        let mut missing = Vec::new();
        for index in 0..data_len {
            let layer = LayerRef::Data(index);
            if !order.contains(&layer) {
                missing.push(layer);
            }
        }
        for index in 0..extra_len {
            let layer = LayerRef::Extra(index);
            if !order.contains(&layer) {
                missing.push(layer);
            }
        }
        if notes && !order.contains(&LayerRef::Notes) {
            missing.push(LayerRef::Notes);
        }
        // Each new layer goes on top, so the last missing one ends up first.
        for layer in missing {
            order.insert(0, layer);
        }
        order
    }

    /// The pre-reordering dock order: data layers in index order, then the
    /// extra layers, then notes. Used when an old session has no saved stack.
    pub fn natural(data_len: usize, extra_len: usize, notes: bool) -> Vec<LayerRef> {
        let mut order: Vec<LayerRef> = (0..data_len).map(LayerRef::Data).collect();
        order.extend((0..extra_len).map(LayerRef::Extra));
        if notes {
            order.push(LayerRef::Notes);
        }
        order
    }

    /// Writes the repaired stack back.
    pub fn sync(&mut self, data_len: usize, extra_len: usize, notes: bool) {
        self.items = self.resolved(data_len, extra_len, notes);
    }

    /// Replaces the stack, e.g. after loading a session. Out-of-range entries
    /// are dropped by the next [`Self::sync`].
    pub fn set(&mut self, order: Vec<LayerRef>) {
        self.items = order;
    }

    /// Puts a newly inserted layer at the top and shifts the indexes at or
    /// after its slot.
    pub fn insert(&mut self, layer: LayerRef) {
        match layer {
            LayerRef::Data(index) => shift_up(&mut self.items, RefGroup::Data, index),
            LayerRef::Extra(index) => shift_up(&mut self.items, RefGroup::Extra, index),
            LayerRef::Notes => {}
        }
        self.items.retain(|entry| *entry != layer);
        self.items.insert(0, layer);
    }

    /// Inserts a layer at `position` (0 is the top row), shifting the indexes
    /// of the layers after its slot. A layer that is already in the stack
    /// moves to the new position.
    pub fn insert_at(&mut self, layer: LayerRef, position: usize) {
        let already_present = self.items.contains(&layer);
        self.items.retain(|entry| *entry != layer);
        if !already_present {
            match layer {
                LayerRef::Data(index) => shift_up(&mut self.items, RefGroup::Data, index),
                LayerRef::Extra(index) => shift_up(&mut self.items, RefGroup::Extra, index),
                LayerRef::Notes => {}
            }
        }
        let position = position.min(self.items.len());
        self.items.insert(position, layer);
    }

    /// The first position whose entry matches `predicate` (0 is the top row).
    pub fn position_matching(
        &self,
        mut predicate: impl FnMut(LayerRef) -> bool,
    ) -> Option<usize> {
        self.items.iter().position(|entry| predicate(*entry))
    }

    /// The last position whose entry matches `predicate` (0 is the top row).
    pub fn last_position_matching(
        &self,
        mut predicate: impl FnMut(LayerRef) -> bool,
    ) -> Option<usize> {
        self.items.iter().rposition(|entry| predicate(*entry))
    }

    /// Drops a removed layer and shifts the indexes after its slot down.
    pub fn remove(&mut self, layer: LayerRef) {
        self.items.retain(|entry| *entry != layer);
        match layer {
            LayerRef::Data(index) => shift_down(&mut self.items, RefGroup::Data, index),
            LayerRef::Extra(index) => shift_down(&mut self.items, RefGroup::Extra, index),
            LayerRef::Notes => {}
        }
    }

    pub fn position(&self, layer: LayerRef) -> Option<usize> {
        self.items.iter().position(|entry| *entry == layer)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Moves a layer one row up (toward the top) or down; returns whether the
    /// order changed.
    pub fn move_by(&mut self, layer: LayerRef, delta: isize) -> bool {
        let Some(from) = self.position(layer) else {
            return false;
        };
        let to = from as isize + delta;
        if to < 0 || to as usize >= self.items.len() {
            return false;
        }
        let entry = self.items.remove(from);
        self.items.insert(to as usize, entry);
        true
    }

    /// Moves a layer directly above or below another one.
    pub fn move_next_to(&mut self, layer: LayerRef, target: LayerRef, above: bool) -> bool {
        if layer == target {
            return false;
        }
        let Some(from) = self.position(layer) else {
            return false;
        };
        self.items.remove(from);
        let Some(target_index) = self.position(target) else {
            // The target vanished with the removal: put the layer back.
            self.items.insert(from, layer);
            return false;
        };
        let to = if above { target_index } else { target_index + 1 };
        self.items.insert(to, layer);
        true
    }
}

/// The two index-based layer lists a [`LayerRef`] can point into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefGroup {
    Data,
    Extra,
}

fn shift_up(items: &mut [LayerRef], group: RefGroup, index: usize) {
    for entry in items {
        if let Some((entry_group, entry_index)) = entry_group_index(entry)
            && entry_group == group
            && entry_index >= index
        {
            *entry = group_ref(group, entry_index + 1);
        }
    }
}

fn shift_down(items: &mut [LayerRef], group: RefGroup, index: usize) {
    for entry in items {
        if let Some((entry_group, entry_index)) = entry_group_index(entry)
            && entry_group == group
            && entry_index > index
        {
            *entry = group_ref(group, entry_index - 1);
        }
    }
}

fn entry_group_index(layer: &LayerRef) -> Option<(RefGroup, usize)> {
    match *layer {
        LayerRef::Data(index) => Some((RefGroup::Data, index)),
        LayerRef::Extra(index) => Some((RefGroup::Extra, index)),
        LayerRef::Notes => None,
    }
}

fn group_ref(group: RefGroup, index: usize) -> LayerRef {
    match group {
        RefGroup::Data => LayerRef::Data(index),
        RefGroup::Extra => LayerRef::Extra(index),
    }
}

/// One row of the dock: a layer and the state the row shows.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerRow {
    pub layer: LayerRef,
    pub kind: LayerKind,
    pub name: String,
    /// The tooltip detail: the source path/URL or a short per-type summary.
    pub detail: String,
    pub visible: bool,
    /// Layer transparency, `0.0..=1.0`.
    pub opacity: f32,
    pub active: bool,
    pub dirty: bool,
    /// Whether "Zoom to layer data" has anything to frame.
    pub has_bounds: bool,
    /// Whether "Move up" has a row above it.
    pub can_move_up: bool,
    /// Whether "Move down" has a row below it.
    pub can_move_down: bool,
}

/// One entry of a layer's right-click menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerAction {
    Rename,
    MoveUp,
    MoveDown,
    Duplicate,
    SaveToFile,
    ToggleVisibility,
    ZoomToData,
    Info,
    AdjustOffset,
    Delete,
}

impl LayerAction {
    pub const ALL: [Self; 10] = [
        Self::Rename,
        Self::MoveUp,
        Self::MoveDown,
        Self::Duplicate,
        Self::SaveToFile,
        Self::ToggleVisibility,
        Self::ZoomToData,
        Self::Info,
        Self::AdjustOffset,
        Self::Delete,
    ];

    pub fn label(self, tr: crate::i18n::Language) -> &'static str {
        match self {
            Self::Rename => tr.t("Rename…"),
            Self::MoveUp => tr.t("Move up"),
            Self::MoveDown => tr.t("Move down"),
            Self::Duplicate => tr.t("Duplicate"),
            Self::SaveToFile => tr.t("Save to file…"),
            Self::ToggleVisibility => tr.t("Show or hide"),
            Self::ZoomToData => tr.t("Zoom to layer data"),
            Self::Info => tr.t("Info"),
            Self::AdjustOffset => tr.t("Adjust imagery offset…"),
            Self::Delete => tr.t("Delete layer"),
        }
    }

    /// Entries separated from their neighbours by a menu separator.
    pub fn starts_group(self) -> bool {
        matches!(
            self,
            Self::MoveUp | Self::ToggleVisibility | Self::AdjustOffset | Self::Delete
        )
    }
}

/// The actions a row offers and whether each one applies to its layer type.
pub fn menu_entries(row: &LayerRow) -> Vec<(LayerAction, bool)> {
    let data = row.kind == LayerKind::Data;
    let notes = row.kind == LayerKind::Notes;
    LayerAction::ALL
        .into_iter()
        .map(|action| {
            let enabled = match action {
                LayerAction::Rename => !notes,
                LayerAction::MoveUp => row.can_move_up,
                LayerAction::MoveDown => row.can_move_down,
                LayerAction::Duplicate => data,
                LayerAction::SaveToFile => data || row.kind == LayerKind::Gpx,
                LayerAction::ToggleVisibility | LayerAction::Info => true,
                LayerAction::AdjustOffset => row.kind == LayerKind::Imagery,
                LayerAction::ZoomToData => row.has_bounds,
                LayerAction::Delete => !notes,
            };
            (action, enabled)
        })
        .collect()
}

/// An open row menu: which layer and where it opened. `pos` is filled from the
/// row's rectangle when a script opens it before the dock has rendered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayerMenu {
    pub layer: LayerRef,
    pub pos: Option<egui::Pos2>,
}

/// The rename dialog's layer and the text being edited.
#[derive(Clone, Debug, PartialEq)]
pub struct RenameState {
    pub layer: LayerRef,
    pub text: String,
}

/// The delete confirmation for a layer with unsaved edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfirmDelete {
    pub layer: LayerRef,
}

/// Where a dragged row would land: above or below another row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerDrop {
    pub layer: LayerRef,
    pub above: bool,
}

/// A row being dragged in the dock. `pointer` is the live pointer position
/// (also the ghost's anchor); a scripted drag leaves it `None` and the dock
/// draws the ghost at the target row instead.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerDrag {
    pub layer: LayerRef,
    pub pointer: Option<egui::Pos2>,
    pub target: Option<LayerDrop>,
    /// Set by a script so no real pointer input is needed.
    pub scripted: bool,
}

/// Dock state that outlives a frame: the menu, the info window and dialogs.
#[derive(Default)]
pub struct LayerDockState {
    pub menu: Option<LayerMenu>,
    pub info: Option<LayerRef>,
    pub rename: Option<RenameState>,
    pub confirm_delete: Option<ConfirmDelete>,
    /// The row being dragged, if any.
    pub drag: Option<LayerDrag>,
    /// The row the dock's keyboard shortcuts apply to (the last row clicked).
    pub keyboard_focus: Option<LayerRef>,
    /// Row rectangles from the last frame, for hit-testing a drag.
    pub row_rects: Vec<(LayerRef, egui::Rect)>,
    /// Widget rectangles (checkbox, buttons) where a press must not start a
    /// row drag.
    pub row_blocked: Vec<egui::Rect>,
}

/// Whether the notes overlay currently has a dock row.
pub fn notes_present(app: &RosmApp) -> bool {
    !app.services.notes.notes.is_empty()
}

/// The dock stack, top row first, with any stale or missing layer repaired.
pub fn order(app: &RosmApp) -> Vec<LayerRef> {
    app.layer_order
        .resolved(app.data_layers.len(), app.layers.items.len(), notes_present(app))
}

/// Every layer as exactly one row, in dock order (top row first).
pub fn rows(app: &RosmApp) -> Vec<LayerRow> {
    let order = order(app);
    let mut rows = Vec::with_capacity(order.len());
    for (position, layer) in order.iter().enumerate() {
        let mut row = match *layer {
            LayerRef::Data(index) => data_row(app, index),
            LayerRef::Extra(index) => extra_row(app, index),
            LayerRef::Notes => notes_row(app),
        };
        row.can_move_up = position > 0;
        row.can_move_down = position + 1 < order.len();
        rows.push(row);
    }
    rows
}

fn data_row(app: &RosmApp, index: usize) -> LayerRow {
    let layer = &app.data_layers.items[index];
    let detail = if index == app.data_layers.active {
        app.source
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| app.shell.t("Unsaved OSM data").to_owned())
    } else {
        layer
            .source
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| app.shell.t("Unsaved OSM data").to_owned())
    };
    LayerRow {
        layer: LayerRef::Data(index),
        kind: LayerKind::Data,
        name: layer.name.clone(),
        detail,
        visible: layer.visible,
        opacity: layer.opacity.clamp(0.0, 1.0),
        active: index == app.data_layers.active,
        dirty: if index == app.data_layers.active {
            app.dirty
        } else {
            layer.dirty
        },
        has_bounds: layer_has_data(app, LayerRef::Data(index)),
        can_move_up: false,
        can_move_down: false,
    }
}

fn extra_row(app: &RosmApp, index: usize) -> LayerRow {
    let layer = &app.layers.items[index];
    let kind = match layer {
        Layer::Imagery(_) => LayerKind::Imagery,
        Layer::Gpx(_) => LayerKind::Gpx,
    };
    LayerRow {
        layer: LayerRef::Extra(index),
        kind,
        name: layer.name().to_owned(),
        detail: layer.detail(),
        visible: layer.visible(),
        opacity: layer.opacity().clamp(0.0, 1.0),
        active: false,
        dirty: false,
        has_bounds: layer_has_data(app, LayerRef::Extra(index)),
        can_move_up: false,
        can_move_down: false,
    }
}

fn notes_row(app: &RosmApp) -> LayerRow {
    LayerRow {
        layer: LayerRef::Notes,
        kind: LayerKind::Notes,
        name: app.shell.t("Notes").to_owned(),
        detail: format!(
            "{} {}",
            app.services.notes.visible_notes().len(),
            app.shell.t("note(s)")
        ),
        visible: app.services.notes.visible,
        opacity: app.services.notes.opacity.clamp(0.0, 1.0),
        active: false,
        dirty: false,
        has_bounds: layer_has_data(app, LayerRef::Notes),
        can_move_up: false,
        can_move_down: false,
    }
}

/// The geographic bounds of a layer's data, when it has any.
pub fn layer_bounds(app: &RosmApp, layer: LayerRef) -> Option<Bounds> {
    match layer {
        LayerRef::Data(index) => data_layer_bounds(app, index),
        LayerRef::Extra(index) => extra_layer_bounds(app, index),
        LayerRef::Notes => notes_bounds(app),
    }
}

/// Whether a layer has anything to frame. This is the cheap check the rows
/// use every frame; [`layer_bounds`] only runs when the user zooms or opens
/// Info.
pub fn layer_has_data(app: &RosmApp, layer: LayerRef) -> bool {
    match layer {
        LayerRef::Data(index) => {
            let Some(entry) = app.data_layers.items.get(index) else {
                return false;
            };
            let data = if index == app.data_layers.active {
                &app.editor.data
            } else {
                match entry.editor() {
                    Some(editor) => &editor.data,
                    None => return false,
                }
            };
            !data.nodes.is_empty() || !entry.extent.is_empty()
        }
        LayerRef::Extra(index) => match app.layers.items.get(index) {
            Some(Layer::Imagery(_)) | None => false,
            Some(Layer::Gpx(gpx)) => gpx_bounds(&gpx.gpx).is_some(),
        },
        LayerRef::Notes => notes_bounds(app).is_some(),
    }
}

fn bounds(min_lat: f64, min_lon: f64, max_lat: f64, max_lon: f64) -> Bounds {
    Bounds {
        min_lat,
        min_lon,
        max_lat,
        max_lon,
    }
}

fn data_bounds(data: &DataSet) -> Option<Bounds> {
    crate::map::data_bounds(data).map(|(min_lat, min_lon, max_lat, max_lon)| {
        bounds(min_lat, min_lon, max_lat, max_lon)
    })
}

fn data_layer_bounds(app: &RosmApp, index: usize) -> Option<Bounds> {
    let layer = app.data_layers.items.get(index)?;
    let data = if index == app.data_layers.active {
        &app.editor.data
    } else {
        &layer.editor()?.data
    };
    // The downloaded extent still frames a layer whose data was deleted.
    data_bounds(data).or_else(|| {
        layer
            .extent
            .overall()
            .map(|extent| bounds(extent.min_lat, extent.min_lon, extent.max_lat, extent.max_lon))
    })
}

fn extra_layer_bounds(app: &RosmApp, index: usize) -> Option<Bounds> {
    match app.layers.items.get(index)? {
        Layer::Imagery(_) => None,
        Layer::Gpx(gpx) => gpx_bounds(&gpx.gpx),
    }
}

fn gpx_bounds(gpx: &rosm_core::gpx::Gpx) -> Option<Bounds> {
    let points = gpx
        .tracks
        .iter()
        .flat_map(|track| track.segments.iter().flatten())
        .chain(gpx.routes.iter().flat_map(|route| route.points.iter()))
        .map(|point| (point.lat, point.lon))
        .chain(gpx.waypoints.iter().map(|waypoint| (waypoint.lat, waypoint.lon)));
    bounds_of(points)
}

fn notes_bounds(app: &RosmApp) -> Option<Bounds> {
    // The layer keeps the box it was downloaded for; without a download the
    // visible notes still give it an extent.
    app.services.notes.bounds.or_else(|| {
        bounds_of(
            app.services
                .notes
                .visible_notes()
                .into_iter()
                .map(|note| (note.lat, note.lon)),
        )
    })
}

fn bounds_of(points: impl Iterator<Item = (f64, f64)>) -> Option<Bounds> {
    let mut points = points;
    let (lat, lon) = points.next()?;
    let mut result = bounds(lat, lon, lat, lon);
    for (lat, lon) in points {
        result.min_lat = result.min_lat.min(lat);
        result.min_lon = result.min_lon.min(lon);
        result.max_lat = result.max_lat.max(lat);
        result.max_lon = result.max_lon.max(lon);
    }
    Some(result)
}

/// Node, way and relation counts of one data layer.
pub fn info_counts(app: &RosmApp, index: usize) -> (usize, usize, usize) {
    if index == app.data_layers.active {
        return app.live_counts();
    }
    app.data_layers
        .items
        .get(index)
        .and_then(|layer| layer.editor())
        .map(|editor| crate::osm::live_counts(&editor.data))
        .unwrap_or((0, 0, 0))
}

/// The layer's current name, when it has one.
pub fn layer_name(app: &RosmApp, layer: LayerRef) -> Option<String> {
    match layer {
        LayerRef::Data(index) => app
            .data_layers
            .items
            .get(index)
            .map(|layer| layer.name.clone()),
        LayerRef::Extra(index) => app.layers.items.get(index).map(|layer| layer.name().to_owned()),
        LayerRef::Notes => Some(app.shell.t("Notes").to_owned()),
    }
}

/// Renames a layer. A data layer's name is also the one written to the session
/// and the autosave manifest.
pub fn set_layer_name(app: &mut RosmApp, layer: LayerRef, name: String) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    match layer {
        LayerRef::Data(index) => {
            if let Some(entry) = app.data_layers.items.get_mut(index) {
                entry.name = name.to_owned();
            }
        }
        LayerRef::Extra(index) => match app.layers.items.get_mut(index) {
            Some(Layer::Imagery(imagery)) => imagery.name = name.to_owned(),
            Some(Layer::Gpx(gpx)) => gpx.name = name.to_owned(),
            None => {}
        },
        LayerRef::Notes => {}
    }
}

/// Opens the rename dialog for a layer.
pub fn begin_rename(app: &mut RosmApp, layer: LayerRef) {
    let Some(text) = layer_name(app, layer) else {
        return;
    };
    app.layer_dock.rename = Some(RenameState { layer, text });
}

/// A layer's transparency, `0.0..=1.0`, for the row menu's slider.
pub fn layer_opacity(app: &RosmApp, layer: LayerRef) -> Option<f32> {
    match layer {
        LayerRef::Data(index) => app.data_layers.items.get(index).map(|entry| entry.opacity),
        LayerRef::Extra(index) => app.layers.items.get(index).map(|entry| entry.opacity()),
        LayerRef::Notes => Some(app.services.notes.opacity),
    }
}

/// Sets a layer's transparency. `0.0` hides its painting without changing its
/// visibility state (the row checkbox stays on).
pub fn set_layer_opacity(app: &mut RosmApp, layer: LayerRef, opacity: f32) {
    let opacity = opacity.clamp(0.0, 1.0);
    match layer {
        LayerRef::Data(index) => {
            if let Some(entry) = app.data_layers.items.get_mut(index) {
                entry.opacity = opacity;
            }
        }
        LayerRef::Extra(index) => {
            if let Some(entry) = app.layers.items.get_mut(index) {
                entry.set_opacity(opacity);
            }
        }
        LayerRef::Notes => app.services.notes.opacity = opacity,
    }
}

/// Shows or hides a layer (the row checkbox and the menu entry share this).
pub fn set_visibility(app: &mut RosmApp, layer: LayerRef, visible: bool) {    match layer {
        LayerRef::Data(index) => app.set_data_layer_visible(index, visible),
        LayerRef::Extra(index) => {
            if let Some(entry) = app.layers.items.get_mut(index) {
                entry.set_visible(visible);
            }
        }
        LayerRef::Notes => app.services.notes.visible = visible,
    }
}

/// Flips a layer's visibility.
pub fn toggle_visibility(app: &mut RosmApp, layer: LayerRef) {
    let visible = match layer {
        LayerRef::Data(index) => app
            .data_layers
            .items
            .get(index)
            .is_none_or(|entry| entry.visible),
        LayerRef::Extra(index) => app
            .layers
            .items
            .get(index)
            .is_none_or(|entry| entry.visible()),
        LayerRef::Notes => app.services.notes.visible,
    };
    set_visibility(app, layer, !visible);
}

/// Makes a data layer active; the other layer kinds have no active state.
pub fn activate(app: &mut RosmApp, layer: LayerRef) {
    if let LayerRef::Data(index) = layer {
        app.switch_data_layer(index);
    }
}

/// Frames a layer's bounds on the map.
pub fn zoom_to_data(app: &mut RosmApp, layer: LayerRef) {
    let Some(bounds) = layer_bounds(app, layer) else {
        app.shell
            .set_status(app.shell.t("The layer has no data to zoom to"));
        return;
    };
    let name = layer_name(app, layer).unwrap_or_default();
    app.frame_bounds(bounds);
    app.shell
        .set_status(app.shell.tf("Zoomed to {0}", &[&name]));
}

/// Whether deleting this layer loses unsaved edits and needs a confirmation.
pub fn needs_delete_confirmation(app: &RosmApp, layer: LayerRef) -> bool {
    let LayerRef::Data(index) = layer else {
        return false;
    };
    let Some(entry) = app.data_layers.items.get(index) else {
        return false;
    };
    let (nodes, ways, relations) = info_counts(app, index);
    let dirty = if index == app.data_layers.active {
        app.dirty
    } else {
        entry.dirty
    };
    dirty && nodes + ways + relations > 0
}

/// Deletes a layer, or asks first when it has unsaved edits.
pub fn request_delete(app: &mut RosmApp, layer: LayerRef) {
    if needs_delete_confirmation(app, layer) {
        app.layer_dock.confirm_delete = Some(ConfirmDelete { layer });
    } else {
        delete(app, layer);
    }
}

/// Deletes a layer now.
pub fn delete(app: &mut RosmApp, layer: LayerRef) {
    match layer {
        LayerRef::Data(index) => app.remove_data_layer(index),
        LayerRef::Extra(index) => {
            app.layer_order.remove(LayerRef::Extra(index));
            app.layers.remove(index);
        }
        LayerRef::Notes => {}
    }
}

/// Duplicates a data layer (the copy becomes active); other kinds have no
/// duplicate.
pub fn duplicate(app: &mut RosmApp, layer: LayerRef) -> Result<usize, String> {
    match layer {
        LayerRef::Data(index) => app.duplicate_data_layer(index),
        _ => Err("Only data layers can be duplicated".to_owned()),
    }
}

/// Opens the save-file selector for a data layer.
pub fn save_to_file(app: &mut RosmApp, layer: LayerRef) {
    match layer {
        LayerRef::Data(index) => app.pick_save_data_layer_file(index),
        LayerRef::Extra(index) => {
            if matches!(
                app.layers.items.get(index),
                Some(crate::layers::Layer::Gpx(_))
            ) {
                app.pick_save_gpx_file(index);
            }
        }
        LayerRef::Notes => {}
    }
}

/// Runs one menu action on a layer.
pub fn perform(app: &mut RosmApp, layer: LayerRef, action: LayerAction) {
    app.layer_dock.menu = None;
    match action {
        LayerAction::Rename => begin_rename(app, layer),
        LayerAction::MoveUp => {
            move_layer(app, layer, -1);
        }
        LayerAction::MoveDown => {
            move_layer(app, layer, 1);
        }
        LayerAction::Duplicate => match duplicate(app, layer) {
            Ok(_) => {}
            Err(error) => app.shell.set_status(error),
        },
        LayerAction::SaveToFile => save_to_file(app, layer),
        LayerAction::ToggleVisibility => toggle_visibility(app, layer),
        LayerAction::ZoomToData => zoom_to_data(app, layer),
        LayerAction::Info => app.layer_dock.info = Some(layer),
        LayerAction::AdjustOffset => {
            if let LayerRef::Extra(index) = layer {
                app.toggle_imagery_adjust(Some(index));
            }
        }
        LayerAction::Delete => request_delete(app, layer),
    }
}

impl RosmApp {
    /// Repairs the dock stack after layers were added or removed outside the
    /// order hooks.
    pub fn sync_layer_order(&mut self) {
        self.layer_order.sync(
            self.data_layers.len(),
            self.layers.items.len(),
            notes_present(self),
        );
    }
}

/// Places a just-added layer at JOSM's default position in the dock stack:
/// data layers on top (so they stay above background imagery), imagery
/// directly above the first existing imagery row (under the data), GPX
/// directly below the lowest data row, and anything else at the bottom when
/// there is no layer of its kind yet.
pub fn place_new_layer(app: &mut RosmApp, layer: LayerRef) {
    app.sync_layer_order();
    let position = match layer {
        LayerRef::Data(_) => 0,
        LayerRef::Extra(index) => match app.layers.items.get(index) {
            Some(Layer::Imagery(_)) => app
                .layer_order
                .position_matching(|entry| {
                    entry != layer
                        && matches!(
                            entry,
                            LayerRef::Extra(other)
                                if matches!(
                                    app.layers.items.get(other),
                                    Some(Layer::Imagery(_))
                                )
                        )
                })
                .unwrap_or(app.layer_order.len()),
            Some(Layer::Gpx(_)) => app
                .layer_order
                .last_position_matching(|entry| matches!(entry, LayerRef::Data(_)))
                .map(|position| position + 1)
                .unwrap_or(app.layer_order.len()),
            None => return,
        },
        LayerRef::Notes => 0,
    };
    app.layer_order.insert_at(layer, position);
}

/// Moves a layer one row up (`-1`) or down (`+1`). Only the dock order
/// changes: the active layer, its data, filters, extent and dirty state stay
/// with the layer, and no edit history entry is made.
pub fn move_layer(app: &mut RosmApp, layer: LayerRef, delta: isize) -> bool {
    app.sync_layer_order();
    if !app.layer_order.move_by(layer, delta) {
        return false;
    }
    let name = layer_name(app, layer).unwrap_or_default();
    let direction = if delta < 0 { "up" } else { "down" };
    app.shell
        .set_status(app.shell.tf("Moved {0} {1}", &[&name, &direction]));
    true
}

/// Moves a dragged layer above or below another row. Returns whether the
/// order changed.
pub fn move_layer_next_to(
    app: &mut RosmApp,
    layer: LayerRef,
    target: LayerRef,
    above: bool,
) -> bool {
    app.sync_layer_order();
    if !app.layer_order.move_next_to(layer, target, above) {
        return false;
    }
    let name = layer_name(app, layer).unwrap_or_default();
    app.shell
        .set_status(app.shell.tf("Moved {0} in the layer list", &[&name]));
    true
}

/// The row a drag at `pointer` would drop onto: the row under the pointer, or
/// the last row when the pointer is below the list. `None` when the pointer is
/// over the dragged row itself.
pub fn drop_target(
    row_rects: &[(LayerRef, egui::Rect)],
    pointer: egui::Pos2,
    dragged: LayerRef,
) -> Option<LayerDrop> {
    let mut target = None;
    for (layer, rect) in row_rects {
        if pointer.y < rect.top() {
            break;
        }
        if pointer.y <= rect.bottom() || rect.contains(pointer) {
            target = Some(*layer);
            break;
        }
        target = Some(*layer);
    }
    let layer = target?;
    if layer == dragged {
        return None;
    }
    let rect = row_rects
        .iter()
        .find(|(entry, _)| *entry == layer)
        .map(|(_, rect)| *rect)?;
    Some(LayerDrop {
        layer,
        above: pointer.y < rect.center().y,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    use crate::layers::{GpxLayer, TileFetcher};

    struct EmptyFetcher;

    impl TileFetcher for EmptyFetcher {
        fn fetch(&self, _url: &str) -> Result<Vec<u8>, String> {
            Err("no tiles in tests".to_owned())
        }
    }

    fn fixture_app() -> RosmApp {
        RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='52.90' lon='8.40'/>
               <node id='2' lat='52.91' lon='8.41'/>
             </osm>",
        ))
    }

    fn row(kind: LayerKind, has_bounds: bool) -> LayerRow {
        LayerRow {
            layer: LayerRef::Data(0),
            kind,
            name: "layer".to_owned(),
            detail: String::new(),
            visible: true,
            opacity: 1.0,
            active: false,
            dirty: false,
            has_bounds,
            can_move_up: false,
            can_move_down: false,
        }
    }

    #[test]
    fn one_row_per_layer_and_no_per_type_entries() {
        let mut app = fixture_app();
        app.layers
            .add_imagery_with("https://tiles.test/{z}/{x}/{y}.png", Rc::new(EmptyFetcher))
            .unwrap();
        app.layers.items.push(Layer::Gpx(GpxLayer::from_gpx("Track", rosm_core::gpx::Gpx::default())));
        app.services.notes.notes.push(rosm_core::api::Note {
            id: 1,
            lat: 52.9,
            lon: 8.4,
            status: "open".to_owned(),
            comments: Vec::new(),
        });

        let rows = rows(&app);
        assert_eq!(rows.len(), 4);
        for kind in [
            LayerKind::Data,
            LayerKind::Imagery,
            LayerKind::Gpx,
            LayerKind::Notes,
        ] {
            assert_eq!(
                rows.iter().filter(|row| row.kind == kind).count(),
                1,
                "{kind:?}"
            );
        }
        // Every layer appears exactly once: no Nodes/Ways child rows.
        for index in 0..app.data_layers.len() {
            assert_eq!(
                rows.iter().filter(|row| row.layer == LayerRef::Data(index)).count(),
                1
            );
        }
        for index in 0..app.layers.items.len() {
            assert_eq!(
                rows.iter().filter(|row| row.layer == LayerRef::Extra(index)).count(),
                1
            );
        }
        assert_eq!(rows.iter().filter(|row| row.layer == LayerRef::Notes).count(), 1);
        assert!(rows.iter().all(|row| matches!(
            row.kind,
            LayerKind::Data | LayerKind::Imagery | LayerKind::Gpx | LayerKind::Notes
        )));
    }

    #[test]
    fn menu_enablement_follows_the_layer_type() {
        let enabled = |kind, has_bounds, action| {
            menu_entries(&row(kind, has_bounds))
                .into_iter()
                .find(|(entry, _)| *entry == action)
                .unwrap()
                .1
        };
        // A lone data layer offers every entry except the two moves and the
        // imagery-only offset action.
        for action in LayerAction::ALL {
            let expected = !matches!(
                action,
                LayerAction::MoveUp | LayerAction::MoveDown | LayerAction::AdjustOffset
            );
            assert_eq!(enabled(LayerKind::Data, true, action), expected, "{action:?}");
        }
        // Imagery has no data to duplicate, save or zoom to.
        assert!(enabled(LayerKind::Imagery, false, LayerAction::Rename));
        assert!(enabled(LayerKind::Imagery, false, LayerAction::ToggleVisibility));
        assert!(enabled(LayerKind::Imagery, false, LayerAction::Info));
        assert!(enabled(LayerKind::Imagery, false, LayerAction::AdjustOffset));
        assert!(enabled(LayerKind::Imagery, false, LayerAction::Delete));
        assert!(!enabled(LayerKind::Imagery, false, LayerAction::Duplicate));
        assert!(!enabled(LayerKind::Imagery, false, LayerAction::SaveToFile));
        assert!(!enabled(LayerKind::Imagery, false, LayerAction::ZoomToData));
        // GPX is also not a data layer, but zoom follows its points and it can
        // be saved back to .gpx/.gpx.gz.
        assert!(enabled(LayerKind::Gpx, true, LayerAction::ZoomToData));
        assert!(!enabled(LayerKind::Gpx, false, LayerAction::ZoomToData));
        assert!(!enabled(LayerKind::Gpx, true, LayerAction::Duplicate));
        assert!(enabled(LayerKind::Gpx, true, LayerAction::SaveToFile));
        // The notes overlay only toggles and shows info.
        assert!(enabled(LayerKind::Notes, true, LayerAction::ToggleVisibility));
        assert!(enabled(LayerKind::Notes, true, LayerAction::Info));
        assert!(!enabled(LayerKind::Notes, true, LayerAction::Rename));
        assert!(!enabled(LayerKind::Notes, true, LayerAction::Delete));
    }

    #[test]
    fn renaming_round_trips_through_the_session() {
        let dir = std::env::temp_dir().join(format!("rosm-layer-dock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("survey.osm");
        std::fs::write(
            &source,
            "<osm version='0.6'><node id='7' lat='1' lon='2'/></osm>",
        )
        .unwrap();
        let session = dir.join("dock.rosmsession");
        let mut app = fixture_app();
        app.open_data_layer(&source).unwrap();
        layer_dock_set(&mut app, LayerRef::Data(1), "Hauptstraße survey");
        app.save_session(&session).unwrap();

        let mut loaded = fixture_app();
        loaded.load_session(&session).unwrap();
        assert_eq!(loaded.data_layers.items[0].name, "Hauptstraße survey");
        assert_eq!(loaded.active_layer_name(), "Hauptstraße survey");
        assert!(
            std::fs::read_to_string(&session)
                .unwrap()
                .contains("layer-name Hauptstraße survey"),
            "the session carries the layer name"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn layer_dock_set(app: &mut RosmApp, layer: LayerRef, name: &str) {
        set_layer_name(app, layer, name.to_owned());
    }

    #[test]
    fn renaming_is_written_to_the_autosave_manifest() {
        let dir = std::env::temp_dir().join(format!("rosm-layer-dock-autosave-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = fixture_app();
        app.backup.dir_override = Some(dir.clone());
        layer_dock_set(&mut app, LayerRef::Data(0), "Renamed layer");
        app.draw_node_at(51.0, 10.0);
        app.autosave_now().unwrap();
        let manifest = crate::autosave::read_manifest(&dir).unwrap();
        assert_eq!(manifest.entries[0].layer_name, "Renamed layer");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicated_layer_is_independent() {
        let mut app = fixture_app();
        let copy = duplicate(&mut app, LayerRef::Data(0)).unwrap();
        assert_eq!(copy, 1);
        assert_eq!(app.data_layers.active, 1);
        assert_eq!(app.active_layer_name(), "OSM data (copy)");
        app.draw_node_at(51.0, 10.0);
        assert_eq!(app.data().nodes.len(), 3);
        assert!(app.editor.can_undo());

        app.switch_data_layer(0);
        assert_eq!(app.data().nodes.len(), 2, "the original is untouched");
        assert!(!app.editor.can_undo(), "the copy has its own history");
        assert_eq!(app.data().node(1).unwrap().lat, 52.90);
    }

    #[test]
    fn saving_a_layer_picks_xml_or_pbf_from_the_extension() {
        let dir = std::env::temp_dir().join(format!("rosm-layer-dock-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = fixture_app();
        for name in ["layer.osm", "layer.xml"] {
            let path = dir.join(name);
            app.save_data_layer_to(0, &path).unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.contains("<osm"), "{name} is not XML: {text}");
        }
        let pbf = dir.join("layer.osm.pbf");
        app.save_data_layer_to(0, &pbf).unwrap();
        let bytes = std::fs::read(&pbf).unwrap();
        assert!(
            bytes.windows(9).any(|window| window == b"OSMHeader"),
            "a .pbf is not a PBF"
        );
        let round_trip = crate::app::read_osm_file(&pbf).unwrap();
        assert!(round_trip.node(1).is_some());
        assert_eq!(app.data_layers.items[0].source.as_deref(), Some(pbf.as_path()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_imagery_layer_joins_under_the_data_row() {
        let mut app = fixture_app();
        app.layers.imagery_url = "https://tiles.test/{z}/{x}/{y}.png".to_owned();
        app.add_imagery_layer();
        assert_eq!(app.layers.error, None);
        assert_eq!(
            order(&app),
            vec![LayerRef::Data(0), LayerRef::Extra(0)],
            "imagery sits below the data row"
        );
        // The paint pass walks the stack bottom row first, so the imagery
        // paints before (under) the data.
        let paint_order: Vec<LayerRef> = order(&app).into_iter().rev().collect();
        assert_eq!(paint_order, vec![LayerRef::Extra(0), LayerRef::Data(0)]);
    }

    #[test]
    fn a_new_data_layer_lands_above_imagery() {
        let mut app = fixture_app();
        app.layers.imagery_url = "https://tiles.test/{z}/{x}/{y}.png".to_owned();
        app.add_imagery_layer();
        assert_eq!(order(&app), vec![LayerRef::Data(0), LayerRef::Extra(0)]);
        app.layer_dock.keyboard_focus = Some(LayerRef::Extra(0));
        app.add_data_layer();
        let order = order(&app);
        let imagery = order.iter().position(|layer| *layer == LayerRef::Extra(0)).unwrap();
        let new_data = order.iter().position(|layer| *layer == LayerRef::Data(1)).unwrap();
        assert!(new_data < imagery, "the new data layer is above the imagery: {order:?}");
    }

    #[test]
    fn without_a_data_layer_a_new_extra_layer_goes_to_the_bottom() {
        let mut app = fixture_app();
        app.layers.items.push(Layer::Gpx(GpxLayer::from_gpx(
            "Track",
            rosm_core::gpx::Gpx::default(),
        )));
        app.remove_data_layer(0);
        assert!(app.data_layers.items.is_empty());
        app.layers
            .add_imagery_with("https://tiles.test/{z}/{x}/{y}.png", Rc::new(EmptyFetcher))
            .unwrap();
        crate::layer_dock::place_new_layer(&mut app, LayerRef::Extra(1));
        assert_eq!(
            order(&app),
            vec![LayerRef::Extra(0), LayerRef::Extra(1)],
            "the imagery is inserted at the bottom, under the GPX"
        );
    }

    #[test]
    fn move_up_and_down_round_trips_and_stops_at_the_ends() {
        let mut app = fixture_app();
        app.add_data_layer();
        app.add_data_layer();
        app.sync_layer_order();
        let before = order(&app);
        assert_eq!(before.len(), 3);
        let rows = rows(&app);
        assert!(!rows[0].can_move_up, "the top row cannot move up");
        assert!(rows[0].can_move_down);
        assert!(rows[2].can_move_up);
        assert!(!rows[2].can_move_down, "the bottom row cannot move down");
        let undo = app.editor.undo_len();
        let dirty = app.dirty;

        assert!(move_layer(&mut app, before[2], -1));
        assert_eq!(order(&app), vec![before[0], before[2], before[1]]);
        assert!(move_layer(&mut app, before[2], 1));
        assert_eq!(order(&app), before, "the round trip restores the order");

        assert!(!move_layer(&mut app, before[0], -1), "already on top");
        assert!(!move_layer(&mut app, before[2], 1), "already at the bottom");
        assert_eq!(app.editor.undo_len(), undo, "moving makes no undo step");
        assert_eq!(app.dirty, dirty, "moving does not dirty a layer");
    }

    #[test]
    fn dragging_a_row_reorders_it_and_marks_the_drop() {
        let mut app = fixture_app();
        app.add_data_layer();
        app.add_data_layer();
        app.sync_layer_order();
        let before = order(&app);
        let row = |index: usize| {
            (
                before[index],
                egui::Rect::from_min_size(
                    egui::pos2(0.0, index as f32 * 20.0),
                    egui::vec2(100.0, 20.0),
                ),
            )
        };
        let rects = vec![row(0), row(1), row(2)];

        // Row 3 dropped on the top half of row 1.
        let drop = drop_target(&rects, egui::pos2(50.0, 5.0), before[2]).unwrap();
        assert_eq!(
            drop,
            LayerDrop {
                layer: before[0],
                above: true
            }
        );
        assert!(move_layer_next_to(&mut app, before[2], drop.layer, drop.above));
        assert_eq!(order(&app), vec![before[2], before[0], before[1]]);

        // Dropping a row on itself offers no target.
        assert_eq!(drop_target(&rects, egui::pos2(50.0, 5.0), before[0]), None);
    }

    #[test]
    fn the_active_row_follows_its_layer_when_dragged() {
        let mut app = fixture_app();
        app.add_data_layer();
        app.add_data_layer();
        app.sync_layer_order();
        let before = order(&app);
        let active = app.data_layers.active;
        assert_eq!(before[0], LayerRef::Data(active), "the new layer is on top");

        // Drag the active top row below the second row.
        let rects: Vec<_> = before
            .iter()
            .enumerate()
            .map(|(index, layer)| {
                (
                    *layer,
                    egui::Rect::from_min_size(
                        egui::pos2(0.0, index as f32 * 20.0),
                        egui::vec2(100.0, 20.0),
                    ),
                )
            })
            .collect();
        let drop = drop_target(&rects, egui::pos2(50.0, 38.0), before[0]).unwrap();
        assert!(move_layer_next_to(&mut app, before[0], drop.layer, drop.above));

        assert_eq!(app.data_layers.active, active, "the same layer stays active");
        let rows = rows(&app);
        let position = rows.iter().position(|row| row.active).unwrap();
        assert_eq!(position, 1, "its dock index followed the row");
        assert_eq!(rows[position].layer, LayerRef::Data(active));
        assert_eq!(rows[0].layer, before[1]);
    }

    #[test]
    fn zoom_to_data_fits_the_layer_bounds() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut app = fixture_app();
        app.last_map_rect = Some(rect);
        zoom_to_data(&mut app, LayerRef::Data(0));
        let mut expected = crate::map::MapView::default();
        expected.fit_bounds(rect, 52.90, 8.40, 52.91, 8.41);
        assert_eq!(app.map.center_lat, expected.center_lat);
        assert_eq!(app.map.center_lon, expected.center_lon);
        assert_eq!(app.map.zoom, expected.zoom);
        for (lat, lon) in [(52.90, 8.40), (52.91, 8.41)] {
            assert!(rect.contains(app.map.screen_pos(rect, lat, lon)));
        }
    }

    #[test]
    fn a_stale_stack_resolves_to_one_row_per_layer() {
        let mut order = LayerOrder::default();
        order.set(vec![
            LayerRef::Data(1),
            LayerRef::Data(1),
            LayerRef::Extra(5),
            LayerRef::Notes,
            LayerRef::Data(0),
        ]);
        // Two data layers, one extra layer, no notes: the duplicate, the
        // out-of-range extra and the absent notes are dropped, and the
        // missing extra layer is added on top.
        assert_eq!(
            order.resolved(2, 1, false),
            vec![LayerRef::Extra(0), LayerRef::Data(1), LayerRef::Data(0)]
        );
        // With notes present its saved place is kept.
        assert_eq!(
            order.resolved(2, 1, true),
            vec![
                LayerRef::Extra(0),
                LayerRef::Data(1),
                LayerRef::Notes,
                LayerRef::Data(0)
            ]
        );
        // An empty stack falls back to every layer, newest kind on top.
        assert_eq!(
            LayerOrder::default().resolved(1, 1, true),
            vec![LayerRef::Notes, LayerRef::Extra(0), LayerRef::Data(0)]
        );
    }

    #[test]
    fn inserting_and_removing_shift_the_indexes_of_later_layers() {
        let mut order = LayerOrder::default();
        order.set(vec![LayerRef::Data(0), LayerRef::Extra(0), LayerRef::Notes]);
        // A new data layer at index 0 shifts the old one to 1 and joins on top.
        order.insert(LayerRef::Data(0));
        assert_eq!(
            order.resolved(2, 1, true),
            vec![
                LayerRef::Data(0),
                LayerRef::Data(1),
                LayerRef::Extra(0),
                LayerRef::Notes
            ]
        );
        // Removing it shifts the old layer back down.
        order.remove(LayerRef::Data(0));
        assert_eq!(
            order.resolved(1, 1, true),
            vec![LayerRef::Data(0), LayerRef::Extra(0), LayerRef::Notes]
        );
    }

    #[test]
    fn moving_next_to_adjoining_rows_and_onto_itself_is_defined() {
        let (a, b, c) = (LayerRef::Data(0), LayerRef::Data(1), LayerRef::Data(2));
        let mut order = LayerOrder::default();
        order.set(vec![a, b, c]);
        // Move the top row below its neighbour, then above it again.
        assert!(order.move_next_to(a, b, false));
        assert_eq!(order.items, vec![b, a, c]);
        assert!(order.move_next_to(a, b, true));
        assert_eq!(order.items, vec![a, b, c]);
        // Moving the bottom row above the middle one.
        assert!(order.move_next_to(c, b, true));
        assert_eq!(order.items, vec![a, c, b]);
        // A row cannot move next to itself, and a missing row is refused.
        assert!(!order.move_next_to(a, a, true));
        assert!(!order.move_next_to(LayerRef::Data(9), a, true));
        // Moving one step past the end changes nothing.
        assert!(!order.move_by(a, -1));
        assert!(!order.move_by(b, 1));
    }

    #[test]
    fn drop_target_out_of_bounds_is_defined() {
        let rects = vec![
            (
                LayerRef::Data(0),
                egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 20.0)),
            ),
            (
                LayerRef::Data(1),
                egui::Rect::from_min_size(egui::pos2(0.0, 20.0), egui::vec2(100.0, 20.0)),
            ),
        ];
        // Above the list: no target.
        assert_eq!(drop_target(&rects, egui::pos2(50.0, -5.0), LayerRef::Data(1)), None);
        // Far below the list: the last row, below it.
        assert_eq!(
            drop_target(&rects, egui::pos2(50.0, 10_000.0), LayerRef::Data(0)),
            Some(LayerDrop {
                layer: LayerRef::Data(1),
                above: false
            })
        );
        // Far to the right of a row still counts by its vertical band.
        assert_eq!(
            drop_target(&rects, egui::pos2(10_000.0, 5.0), LayerRef::Data(1)),
            Some(LayerDrop {
                layer: LayerRef::Data(0),
                above: true
            })
        );
        // An empty list has no target.
        assert_eq!(drop_target(&[], egui::pos2(0.0, 0.0), LayerRef::Data(0)), None);
    }
}
