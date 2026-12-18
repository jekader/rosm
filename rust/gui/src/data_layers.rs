//! Multiple OSM data layers per window.
//!
//! Every layer has its own data set and its own undo stack. The active layer's
//! [`Editor`] lives in [`RosmApp::editor`] so all the tools, the tag
//! inspector, the validator and the history dialog keep working on it
//! unchanged; the inactive layers keep their editors here and are swapped in
//! when the user switches. Only metadata (name, source, visibility, dirty
//! flag) is duplicated between the active layer's slot and the app fields, and
//! it is synchronised at every switch.
//!
//! The map viewport is shared by the layers like JOSM's. Each inactive layer
//! keeps its own [`MapView`] purely as a render cache, because the spatial
//! index is built for one data set at a time.

use std::io;
use std::path::{Path, PathBuf};

use rosm_core::Editor;

use crate::app::{RosmApp, read_osm_file};
use crate::map::MapView;
use crate::tools::Selection;

/// Every downloaded area of one layer, as a union of rectangles.
///
/// A layer downloaded twice keeps both areas: the hatch is painted outside
/// the union, so the first area stays unhatched when a second, disjoint or
/// overlapping box is downloaded. Rectangles fully contained in another are
/// dropped, and an area that contains an older one replaces it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DownloadExtent {
    areas: Vec<rosm_core::model::Bounds>,
}

impl DownloadExtent {
    pub fn from_bounds(bounds: Option<rosm_core::model::Bounds>) -> Self {
        let mut extent = Self::default();
        if let Some(bounds) = bounds {
            extent.add(bounds);
        }
        extent
    }

    pub fn from_pairs(pairs: &[(f64, f64, f64, f64)]) -> Self {
        let mut extent = Self::default();
        for (min_lat, min_lon, max_lat, max_lon) in pairs {
            extent.add(rosm_core::model::Bounds {
                min_lat: *min_lat,
                min_lon: *min_lon,
                max_lat: *max_lat,
                max_lon: *max_lon,
            });
        }
        extent
    }

    pub fn to_pairs(&self) -> Vec<(f64, f64, f64, f64)> {
        self.areas
            .iter()
            .map(|bounds| (bounds.min_lat, bounds.min_lon, bounds.max_lat, bounds.max_lon))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.areas.is_empty()
    }

    pub fn areas(&self) -> &[rosm_core::model::Bounds] {
        &self.areas
    }

    /// Adds a downloaded area, keeping the union minimal.
    pub fn add(&mut self, bounds: rosm_core::model::Bounds) {
        if !(bounds.min_lat.is_finite()
            && bounds.min_lon.is_finite()
            && bounds.max_lat.is_finite()
            && bounds.max_lon.is_finite())
            || bounds.min_lat > bounds.max_lat
            || bounds.min_lon > bounds.max_lon
        {
            return;
        }
        if self.areas.iter().any(|area| bounds_contains(area, &bounds)) {
            return;
        }
        self.areas.retain(|area| !bounds_contains(&bounds, area));
        self.areas.push(bounds);
    }

    /// The bounding box of every area, for framing and the layer info.
    pub fn overall(&self) -> Option<rosm_core::model::Bounds> {
        let first = self.areas.first()?;
        let mut bounds = *first;
        for area in &self.areas[1..] {
            bounds.min_lat = bounds.min_lat.min(area.min_lat);
            bounds.min_lon = bounds.min_lon.min(area.min_lon);
            bounds.max_lat = bounds.max_lat.max(area.max_lat);
            bounds.max_lon = bounds.max_lon.max(area.max_lon);
        }
        Some(bounds)
    }

    /// Whether a point lies in one of the downloaded rectangles.
    #[cfg(test)]
    pub fn contains(&self, lat: f64, lon: f64) -> bool {
        self.areas.iter().any(|area| {
            lat >= area.min_lat
                && lat <= area.max_lat
                && lon >= area.min_lon
                && lon <= area.max_lon
        })
    }
}

fn bounds_contains(
    outer: &rosm_core::model::Bounds,
    inner: &rosm_core::model::Bounds,
) -> bool {
    outer.min_lat <= inner.min_lat
        && outer.min_lon <= inner.min_lon
        && outer.max_lat >= inner.max_lat
        && outer.max_lon >= inner.max_lon
}

/// One OSM data layer.
pub struct OsmDataLayer {
    pub name: String,
    pub source: Option<PathBuf>,
    pub visible: bool,
    /// Layer transparency, `0.0..=1.0`; applied to every shape when painted.
    pub opacity: f32,
    pub dirty: bool,
    /// The downloaded areas (file bounds or download boxes), hatched outside
    /// on the canvas. Empty when the layer's extent is unknown.
    pub extent: DownloadExtent,
    /// The layer's editor; `None` for the active layer, whose editor is
    /// [`RosmApp::editor`].
    editor: Option<Editor>,
    /// The projected-geometry cache for painting this layer.
    pub render: MapView,
    /// The editor revision of the last autosave snapshot; a matching revision
    /// means the unchanged layer can be skipped by the next tick.
    pub(crate) autosaved_revision: Option<u64>,
}

impl OsmDataLayer {
    fn new(name: String, source: Option<PathBuf>, editor: Option<Editor>) -> Self {
        Self {
            name,
            source,
            visible: true,
            opacity: 1.0,
            dirty: false,
            extent: DownloadExtent::default(),
            editor,
            render: MapView::default(),
            autosaved_revision: None,
        }
    }

    /// The layer's editor; `None` when it is the active layer.
    pub fn editor(&self) -> Option<&Editor> {
        self.editor.as_ref()
    }

    /// A layer name from a file path: its file name.
    pub fn name_from_source(source: &Path) -> String {
        source
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| source.display().to_string())
    }
}

/// One row of JOSM's `SaveLayersDialog`: a data layer, whether it is checked
/// and where it should be written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveLayerRow {
    /// Index in [`DataLayers::items`].
    pub index: usize,
    pub name: String,
    pub dirty: bool,
    pub active: bool,
    pub include: bool,
    pub path: String,
}

impl SaveLayerRow {
    /// A usable file name when the layer has never been saved.
    fn suggested_path(name: &str) -> String {
        let stem: String = name
            .chars()
            .map(|ch| if ch.is_alphanumeric() || ch == '-' || ch == '_' { ch } else { '_' })
            .collect();
        format!("{stem}.osm")
    }
}

/// The OSM data layers of one window and which one is active.
pub struct DataLayers {
    pub items: Vec<OsmDataLayer>,
    pub active: usize,
    next_number: usize,
}

impl Default for DataLayers {
    fn default() -> Self {
        Self {
            items: vec![OsmDataLayer::new("OSM data".to_owned(), None, None)],
            active: 0,
            next_number: 1,
        }
    }
}

impl DataLayers {
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Drops every data layer and leaves one empty placeholder for the active
    /// layer. Used when a stored session replaces the current documents.
    pub fn reset(&mut self) {
        self.items.clear();
        self.items.push(OsmDataLayer::new("OSM data".to_owned(), None, None));
        self.active = 0;
        self.next_number = 1;
    }

    /// The active layer's entry, when the window still has one.
    pub fn active_layer(&self) -> Option<&OsmDataLayer> {
        self.items.get(self.active)
    }

    /// The name for a new unnamed layer.
    fn next_name(&mut self) -> String {
        self.next_number += 1;
        if self.next_number == 2 {
            "OSM data 2".to_owned()
        } else {
            format!("OSM data {}", self.next_number)
        }
    }
}

impl RosmApp {
    /// Fills the Save layers dialog with every data layer and its current
    /// source path.
    pub fn open_save_layers_dialog(&mut self) {
        let active = self.data_layers.active;
        let active_dirty = self.dirty;
        let rows: Vec<SaveLayerRow> = self
            .data_layers
            .items
            .iter()
            .enumerate()
            .map(|(index, layer)| {
                let source = if index == active {
                    self.source.clone()
                } else {
                    layer.source.clone()
                };
                let dirty = if index == active { active_dirty } else { layer.dirty };
                SaveLayerRow {
                    index,
                    name: layer.name.clone(),
                    dirty,
                    active: index == active,
                    include: true,
                    path: source
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| SaveLayerRow::suggested_path(&layer.name)),
                }
            })
            .collect();
        self.shell.save_layers = rows;
        self.shell.save_layers_error = None;
        self.shell.save_layers_dialog = true;
        self.shell.set_status(self.shell.t("Save layers: choose the files to write"));
    }

    /// Writes every checked data layer and clears its dirty flag. All paths
    /// are validated before the first file is written.
    pub fn save_layers(&mut self) -> Result<usize, String> {
        let rows = self.shell.save_layers.clone();
        let mut jobs: Vec<(usize, std::path::PathBuf)> = Vec::new();
        for row in rows.iter().filter(|row| row.include) {
            let path = row.path.trim();
            if path.is_empty() {
                return Err(format!("Choose a file for {}", row.name));
            }
            jobs.push((row.index, PathBuf::from(path)));
        }
        if jobs.is_empty() {
            return Err("No layer is selected".to_owned());
        }
        for (index, path) in &jobs {
            let data = if *index == self.data_layers.active {
                &self.editor.data
            } else {
                match self.data_layers.items.get(*index).and_then(|layer| layer.editor()) {
                    Some(editor) => &editor.data,
                    None => return Err(format!("Layer {} is gone", index)),
                }
            };
            crate::app::write_osm_file(path, data)
                .map_err(|error| format!("Could not save {}: {error}", path.display()))?;
        }
        for (index, path) in &jobs {
            if *index == self.data_layers.active {
                self.set_source(path);
                self.dirty = false;
            } else if let Some(layer) = self.data_layers.items.get_mut(*index) {
                layer.source = Some(path.clone());
                layer.name = OsmDataLayer::name_from_source(path);
                layer.dirty = false;
            }
        }
        self.shell.save_layers_dialog = false;
        self.shell.save_layers_error = None;
        self.cleanup_autosave_if_clean();
        self.shell.set_status(self.shell.tf("Saved {0} data layer(s)", &[&jobs.len()]));
        Ok(jobs.len())
    }

    /// How many OSM data layers the window has.
    #[cfg(test)]
    pub fn data_layer_count(&self) -> usize {
        self.data_layers.len()
    }

    /// The active layer's name, for the window title and status bar.
    pub fn active_layer_name(&self) -> String {
        self.data_layers
            .active_layer()
            .map(|layer| layer.name.clone())
            .unwrap_or_else(|| "OSM data".to_owned())
    }

    /// Whether the active layer is shown on the map.
    #[cfg(test)]
    pub fn active_layer_visible(&self) -> bool {
        self.data_layers
            .active_layer()
            .is_none_or(|layer| layer.visible)
    }

    /// Shows or hides one data layer.
    pub fn set_data_layer_visible(&mut self, index: usize, visible: bool) {
        if let Some(layer) = self.data_layers.items.get_mut(index) {
            layer.visible = visible;
        }
        // A layer shown or hidden changes what is under the pointer.
        self.click_cycle.reset();
    }

    /// Writes the active layer's metadata back into its slot and parks its
    /// editor there.
    fn stash_active_layer(&mut self) {
        let active = self.data_layers.active;
        let Some(layer) = self.data_layers.items.get_mut(active) else {
            return;
        };
        layer.source = self.source.clone();
        layer.dirty = self.dirty;
        layer.editor = Some(std::mem::replace(
            &mut self.editor,
            Editor::from_data(crate::osm::DataSet::default()),
        ));
    }

    /// Makes layer `index` active, taking its editor out of the slot.
    fn load_active_layer(&mut self, index: usize, fit: bool) {
        let (editor, source, dirty) = {
            let Some(layer) = self.data_layers.items.get_mut(index) else {
                return;
            };
            let Some(editor) = layer.editor.take() else {
                // Switching to the active layer again: nothing to swap.
                return;
            };
            (editor, layer.source.clone(), layer.dirty)
        };
        // A half-drawn plugin gesture belongs to the layer it started on.
        self.abandon_plugin_gesture();
        self.data_layers.active = index;
        self.editor = editor;
        self.source = source;
        self.dirty = dirty;
        self.sync_path_inputs();
        self.invalidate_caches();
        self.shell.selection.clear();
        self.click_cycle.reset();
        self.draft.cancel();
        self.drag = None;
        self.extrude = None;
        self.accuracy = None;
        self.parallel = None;
        self.transform = None;
        self.tags.reload(None, None);
        if fit {
            self.request_fit();
        }
    }

    /// Switches to another data layer; the tools keep editing the active one.
    pub fn switch_data_layer(&mut self, index: usize) {
        if index >= self.data_layers.len() || index == self.data_layers.active {
            return;
        }
        self.stash_active_layer();
        self.load_active_layer(index, false);
        let name = self.active_layer_name();
        self.shell.set_status(self.shell.tf("Active layer: {0}", &[&name]));
    }

    /// Adds an empty data layer and makes it active.
    pub fn add_data_layer(&mut self) -> usize {
        self.stash_active_layer();
        let name = self.data_layers.next_name();
        self.data_layers.items.push(OsmDataLayer::new(
            name,
            None,
            Some(Editor::from_data(crate::osm::DataSet::default())),
        ));
        let index = self.data_layers.items.len() - 1;
        self.load_active_layer(index, true);
        crate::layer_dock::place_new_layer(self, crate::layer_dock::LayerRef::Data(index));
        self.shell.set_status(self.shell.tf("Added {0}", &[&self.active_layer_name()]));
        index
    }

    /// Adds a data layer holding `data` and makes it active without moving the
    /// viewport: a download into a new layer looks exactly like JOSM's, where
    /// the result can lie far from the old view.
    pub fn add_data_layer_from_data(&mut self, name: String, data: crate::osm::DataSet) -> usize {
        self.stash_active_layer();
        self.data_layers
            .items
            .push(OsmDataLayer::new(name, None, Some(Editor::from_data(data))));
        let index = self.data_layers.items.len() - 1;
        self.load_active_layer(index, false);
        self.invalidate_caches();
        crate::layer_dock::place_new_layer(self, crate::layer_dock::LayerRef::Data(index));
        index
    }

    /// Opens an OSM file as a new data layer and makes it active. The current
    /// layers are untouched when the file cannot be read.
    pub fn open_data_layer(&mut self, path: &Path) -> io::Result<usize> {
        let data = read_osm_file(path)?;
        let extent = data.bounds;
        self.stash_active_layer();
        let name = OsmDataLayer::name_from_source(path);
        self.data_layers.items.push(OsmDataLayer::new(
            name,
            Some(path.to_path_buf()),
            Some(Editor::from_data(data)),
        ));
        let index = self.data_layers.items.len() - 1;
        self.data_layers.items[index].extent = DownloadExtent::from_bounds(extent);
        self.load_active_layer(index, true);
        crate::layer_dock::place_new_layer(self, crate::layer_dock::LayerRef::Data(index));
        self.shell.set_status(self.shell.tf("Opened {0}", &[&path.display()]));
        Ok(index)
    }

    /// Removes one data layer. Removing the active one activates a neighbour;
    /// removing the last leaves no data layer (JOSM allows an empty window).
    /// Unsaved edits are discarded.
    pub fn remove_data_layer(&mut self, index: usize) {
        if index >= self.data_layers.len() {
            return;
        }
        let was_active = index == self.data_layers.active;
        let was_dirty = was_active && self.dirty;
        if was_active {
            self.stash_active_layer();
        }
        self.layer_order
            .remove(crate::layer_dock::LayerRef::Data(index));
        self.data_layers.items.remove(index);
        if index < self.data_layers.active {
            self.data_layers.active -= 1;
        }
        if self.data_layers.items.is_empty() {
            self.data_layers.active = 0;
            // `stash_active_layer` already left a fresh empty editor in place.
            self.source = None;
            self.dirty = false;
            self.shell.selection.clear();
            self.tags.reload(None, None);
            self.invalidate_caches();
            self.shell.set_status(self.shell.t("Removed the last data layer"));
            return;
        }
        if was_active {
            let next = index.min(self.data_layers.items.len() - 1);
            self.data_layers.active = next;
            self.load_active_layer(next, false);
        }
        let name = self.active_layer_name();
        if was_dirty {
            self.shell.set_status(self.shell.tf("Removed a layer with unsaved changes; active layer: {0}", &[&name]));
        } else {
            self.shell.set_status(self.shell.tf("Active layer: {0}", &[&name]));
        }
    }

    /// Merges the selected primitives (and the objects they reference) into
    /// another data layer, JOSM's `MergeSelectionAction`. The source layer
    /// stays unchanged; the target layer gets one undoable merge command.
    pub fn merge_selection_into_layer(&mut self, target: usize) -> Result<String, String> {
        if target >= self.data_layers.len() {
            return Err("No such layer".to_owned());
        }
        if target == self.data_layers.active {
            return Err("Choose a different layer than the active one".to_owned());
        }
        let selected = self.shell.selection.items().to_vec();
        if selected.is_empty() {
            return Err("Select the objects to merge first".to_owned());
        }
        let source = crate::services::upload_subset(&self.editor.data, &selected);
        let count = source.nodes.len() + source.ways.len() + source.relations.len();
        let Some(layer) = self.data_layers.items.get_mut(target) else {
            return Err("No such layer".to_owned());
        };
        let Some(editor) = layer.editor.as_mut() else {
            return Err("The target layer is active; switch layers first".to_owned());
        };
        let report = editor
            .merge_layer(&source)
            .map_err(|error| error.to_string())?;
        layer.dirty = true;
        layer.render.invalidate();
        let name = layer.name.clone();
        self.invalidate_caches();
        let conflicts = report.conflicts.len();
        Ok(format!(
            "Merged {count} object(s) into {name}: {} added, {} updated{}",
            report.added,
            report.updated,
            if conflicts > 0 {
                format!(", {conflicts} conflict(s) kept")
            } else {
                String::new()
            }
        ))
    }

    /// Merges data layer `index` into the active layer as one undoable
    /// command and removes it. Shared primitives follow JOSM's `DataSetMerger`
    /// rules (see `Editor::merge_layer`); conflicting ones keep the active
    /// layer's version.
    pub fn merge_data_layer(&mut self, index: usize) -> Result<(), String> {
        if index >= self.data_layers.len() {
            return Err("No such layer".to_owned());
        }
        if index == self.data_layers.active {
            return Err("The active layer cannot be merged into itself".to_owned());
        }
        let Some(source) = self.data_layers.items[index].editor() else {
            return Err("The layer is active; switch to another layer first".to_owned());
        };
        let source = source.data.clone();
        let report = self
            .editor
            .merge_layer(&source)
            .map_err(|error| error.to_string())?;
        self.remove_data_layer(index);
        self.invalidate_caches();
        let conflicts = report.conflicts.len();
        let kept = if conflicts > 0 {
            self.shell.tf(", {0} conflict(s) kept", &[&conflicts])
        } else {
            String::new()
        };
        self.shell.set_status(self.shell.tf(
            "Merged layer: {0} added, {1} updated{2}",
            &[&report.added, &report.updated, &kept],
        ));
        Ok(())
    }

    /// Duplicates data layer `index` as "<name> (copy)" and makes the copy
    /// active. The copy has its own editor (data and undo history), so editing
    /// it never changes the original.
    pub fn duplicate_data_layer(&mut self, index: usize) -> Result<usize, String> {
        if index >= self.data_layers.len() {
            return Err("No such data layer".to_owned());
        }
        // Park the active editor so every layer slot has one to clone.
        self.stash_active_layer();
        let (editor, extent, visible) = {
            let layer = &self.data_layers.items[index];
            let editor = layer
                .editor()
                .cloned()
                .ok_or_else(|| "The layer has no editor".to_owned())?;
            (editor, layer.extent.clone(), layer.visible)
        };
        let name = format!("{} (copy)", self.data_layers.items[index].name);
        let mut copy = OsmDataLayer::new(name.clone(), None, Some(editor));
        // The copy is a new unsaved document, not a second handle on the file.
        copy.dirty = true;
        copy.extent = extent;
        copy.visible = visible;
        let copy_index = index + 1;
        self.data_layers.items.insert(copy_index, copy);
        self.layer_order
            .insert(crate::layer_dock::LayerRef::Data(copy_index));
        self.load_active_layer(copy_index, false);
        self.shell.set_status(self.shell.tf("Duplicated layer as {0}", &[&name]));
        Ok(copy_index)
    }

    /// Writes one data layer to `path`, choosing XML or PBF from the
    /// extension, and remembers the file as its source. The layer name is left
    /// alone so a rename survives the save.
    pub fn save_data_layer_to(&mut self, index: usize, path: &Path) -> Result<(), String> {
        if index >= self.data_layers.len() {
            return Err("No such data layer".to_owned());
        }
        {
            let data = if index == self.data_layers.active {
                &self.editor.data
            } else {
                self.data_layers
                    .items
                    .get(index)
                    .and_then(|layer| layer.editor())
                    .map(|editor| &editor.data)
                    .ok_or_else(|| "The layer has no editor".to_owned())?
            };
            crate::app::write_osm_file(path, data)
                .map_err(|error| format!("Could not save {}: {error}", path.display()))?;
        }
        if index == self.data_layers.active {
            self.source = Some(path.to_path_buf());
            self.sync_path_inputs();
            self.dirty = false;
        }
        if let Some(layer) = self.data_layers.items.get_mut(index) {
            layer.source = Some(path.to_path_buf());
            layer.dirty = false;
            layer.autosaved_revision = None;
        }
        self.cleanup_autosave_if_clean();
        self.shell
            .set_status(self.shell.tf("Saved {0}", &[&path.display()]));
        Ok(())
    }

    /// Paints every visible dock layer in one interleaved pass, bottom row
    /// first so the top row draws on top. The dock is one stack across data,
    /// imagery, GPX and notes: moving GPX above a data layer draws the track
    /// over the ways and imagery above data hides it.
    ///
    /// One vertex budget is shared by the whole frame: each data layer spends
    /// what the layers below it left, wherever it sits in the stack (imagery,
    /// GPX and notes do not spend OSM vertices).
    pub fn paint_map_layers(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: egui::Rect,
        preview: Option<&crate::tools::MovePreview>,
        hovered: Option<i64>,
    ) {
        let order = crate::layer_dock::order(self);
        let mut budget = crate::budget::FrameBudget::default();
        for layer in order.into_iter().rev() {
            match layer {
                crate::layer_dock::LayerRef::Data(index) => {
                    self.paint_data_layer(painter, rect, index, preview, hovered, &mut budget);
                }
                crate::layer_dock::LayerRef::Extra(index) => {
                    self.paint_extra_layer(ctx, painter, rect, index);
                }
                crate::layer_dock::LayerRef::Notes => self.paint_notes_layer(painter, rect),
            }
        }
    }

    /// Paints one data layer with the frame's shared vertex budget. The
    /// inactive layers use their own cached geometry and no selection; the
    /// active layer paints with the selection, the drag preview and the
    /// hovered node at its own place in the stack.
    fn paint_data_layer(
        &mut self,
        painter: &egui::Painter,
        rect: egui::Rect,
        index: usize,
        preview: Option<&crate::tools::MovePreview>,
        hovered: Option<i64>,
        budget: &mut crate::budget::FrameBudget,
    ) {
        let active = self.data_layers.active;
        let RosmApp {
            map,
            data_layers,
            editor,
            shell,
            ..
        } = self;
        let Some(layer) = data_layers.items.get_mut(index) else {
            return;
        };
        if !layer.visible {
            return;
        }
        let faded = crate::map::faded_painter(painter, layer.opacity);
        let painter = &faded;
        if index == active {
            map.sync_revision(editor.revision());
            map.paint_data_with_budget(
                painter,
                rect,
                &editor.data,
                &shell.selection,
                preview,
                hovered,
                budget,
            );
            return;
        }
        let Some(layer_editor) = layer.editor.as_ref() else {
            return;
        };
        let render = &mut layer.render;
        render.center_lat = map.center_lat;
        render.center_lon = map.center_lon;
        render.zoom = map.zoom;
        render.show_nodes = map.show_nodes;
        render.show_ways = map.show_ways;
        render.sync_revision(layer_editor.revision());
        render.paint_data_with_budget(
            painter,
            rect,
            &layer_editor.data,
            &Selection::default(),
            None,
            None,
            budget,
        );
    }

    /// Paints one imagery or GPX layer. Imagery draws its tiles with the
    /// layer's adjustment and opacity, GPX its track, points and markers.
    fn paint_extra_layer(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: egui::Rect,
        index: usize,
    ) {
        enum Kind {
            Imagery,
            Gpx,
        }
        let kind = match self.layers.items.get(index) {
            Some(crate::layers::Layer::Imagery(_)) => Kind::Imagery,
            Some(crate::layers::Layer::Gpx(_)) => Kind::Gpx,
            None => return,
        };
        match kind {
            Kind::Imagery => {
                self.layers.paint_imagery(ctx, painter, rect, &self.map, index);
            }
            Kind::Gpx => {
                if let Some(crate::layers::Layer::Gpx(gpx)) = self.layers.items.get(index)
                    && gpx.visible
                {
                    let faded = crate::map::faded_painter(painter, gpx.opacity);
                    self.map.paint_gpx(&faded, rect, gpx);
                }
            }
        }
    }

    /// Paints the notes markers when the notes overlay is visible.
    fn paint_notes_layer(&mut self, painter: &egui::Painter, rect: egui::Rect) {
        if !self.services.notes.visible {
            return;
        }
        let notes: Vec<_> = self
            .services
            .notes
            .visible_notes()
            .into_iter()
            .cloned()
            .collect();
        let faded = crate::map::faded_painter(painter, self.services.notes.opacity);
        self.map
            .paint_notes(&faded, rect, &notes, self.services.notes.selected);
    }

    /// The data under a screen position in the topmost visible data layer of
    /// the dock, with the layer index. `None` when no data layer has a hit.
    pub fn topmost_data_hit(
        &self,
        rect: egui::Rect,
        pos: egui::Pos2,
    ) -> Option<(usize, crate::osm::PrimitiveRef)> {
        self.topmost_data_candidates(rect, pos)
            .and_then(|(index, candidates)| candidates.first().map(|hit| (index, hit.primitive())))
    }

    /// The cycle candidates of the topmost visible data layer under a point.
    /// The dock's top row is tested first, so its objects win over the same
    /// position in a lower layer.
    pub fn topmost_data_candidates(
        &self,
        rect: egui::Rect,
        pos: egui::Pos2,
    ) -> Option<(usize, Vec<crate::tools::SelectCandidate>)> {
        for layer in crate::layer_dock::order(self) {
            let crate::layer_dock::LayerRef::Data(index) = layer else {
                continue;
            };
            let Some(entry) = self.data_layers.items.get(index) else {
                continue;
            };
            if !entry.visible {
                continue;
            }
            let data = if index == self.data_layers.active {
                &self.editor.data
            } else {
                match entry.editor() {
                    Some(editor) => &editor.data,
                    None => continue,
                }
            };
            let hits = self.map.hit_candidates(rect, pos, data);
            if !hits.is_empty() {
                return Some((index, crate::tools::order_hits(hits)));
            }
        }
        None
    }

    /// Shades the canvas outside every visible layer's downloaded extent,
    /// JOSM-style, so the user sees what was actually downloaded. Layers with
    /// no known extent (a plain file without bounds) are not hatched, and the
    /// hatch is painted under the data.
    pub fn paint_downloaded_extents(&self, painter: &egui::Painter, rect: egui::Rect) {
        if !self.map.show_downloaded_boundaries {
            return;
        }
        let hatch = egui::Stroke::new(
            1.0,
            egui::Color32::from_rgba_unmultiplied(190, 190, 190, 40),
        );
        for layer in &self.data_layers.items {
            if !layer.visible || layer.extent.is_empty() {
                continue;
            }
            let areas: Vec<egui::Rect> = layer
                .extent
                .areas()
                .iter()
                .map(|extent| {
                    let first = self.map.screen_pos(rect, extent.min_lat, extent.min_lon);
                    let second = self.map.screen_pos(rect, extent.max_lat, extent.max_lon);
                    egui::Rect::from_two_pos(first, second)
                })
                .collect();
            // Only the hatch outside the union: JOSM draws no rectangle
            // outlines around the downloaded areas.
            for band in crate::map::outside_union_bands(rect, &areas) {
                crate::map::paint_hatch(painter, band, 8.0, hatch);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::PrimitiveRef;

    fn fixture_data() -> crate::osm::DataSet {
        rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='52.90' lon='8.40'><tag k='name' v='A'/></node>
               <node id='2' lat='52.91' lon='8.41'/>
               <way id='10'><nd ref='1'/><nd ref='2'/></way>
             </osm>",
        )
    }

    fn fixture_app() -> RosmApp {
        RosmApp::new(fixture_data())
    }

    /// A 2x2 opaque PNG for the imagery fetcher.
    fn tile_png() -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([240, 240, 240, 255]));
        let mut bytes = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    struct FixedFetcher(Vec<u8>);

    impl crate::layers::TileFetcher for FixedFetcher {
        fn fetch(&self, _url: &str) -> Result<Vec<u8>, String> {
            Ok(self.0.clone())
        }
    }

    /// Every painted colour, in paint order, with whether the shape is a
    /// textured image (an imagery tile).
    fn painted_colors(shape: &egui::Shape, out: &mut Vec<(bool, egui::Color32)>) {
        match shape {
            egui::Shape::Circle(circle) => out.push((false, circle.fill)),
            egui::Shape::Rect(rect) => out.push((false, rect.fill)),
            egui::Shape::Text(text) => out.push((false, text.fallback_color)),
            egui::Shape::Mesh(mesh) => {
                let textured = mesh.texture_id != egui::TextureId::default();
                let color = mesh
                    .vertices
                    .first()
                    .map(|vertex| vertex.color)
                    .unwrap_or(egui::Color32::WHITE);
                out.push((textured, color));
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    painted_colors(shape, out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn a_half_opaque_data_layer_blends_over_imagery() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='52.89' lon='8.39'/>
               <node id='2' lat='52.89' lon='8.41'/>
               <node id='3' lat='52.91' lon='8.41'/>
               <node id='4' lat='52.91' lon='8.39'/>
               <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/>
                 <nd ref='1'/><tag k='building' v='yes'/></way>
             </osm>",
        ));
        app.map.center_lat = 52.9;
        app.map.center_lon = 8.4;
        app.map.zoom = 4000.0;
        // This test isolates the layer opacity from the area fill setting.
        app.map.area_fill_opacity = 1.0;
        app.layers
            .add_imagery_with(
                "https://tiles.test/{z}/{x}/{y}.png",
                std::rc::Rc::new(FixedFetcher(tile_png())),
            )
            .unwrap();
        crate::layer_dock::place_new_layer(&mut app, crate::layer_dock::LayerRef::Extra(0));
        crate::layer_dock::set_layer_opacity(&mut app, crate::layer_dock::LayerRef::Data(0), 0.5);
        assert!(app.data_layers.items[0].visible, "opacity is not visibility");

        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
        let ctx = egui::Context::default();
        let mut colors = Vec::new();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let painter = ui.painter();
            app.paint_map_layers(ui.ctx(), painter, rect, None, None);
        });
        output.textures_delta.clear();
        for clipped in &output.shapes {
            painted_colors(&clipped.shape, &mut colors);
        }
        let tile = colors
            .iter()
            .position(|(textured, _)| *textured)
            .expect("the imagery tile painted");
        // The data layer's node circle is faded to half alpha and painted
        // after the imagery, so the rasteriser blends it over the tile.
        let faded = colors
            .iter()
            .enumerate()
            .skip(tile + 1)
            .find(|(_, (textured, color))| !textured && color.a() == 128)
            .map(|(index, _)| index)
            .unwrap_or_else(|| panic!("a half-transparent data shape paints over the imagery: {colors:?}"));
        assert!(faded > tile);

        // 100% reproduces today's paint: the faded painter is the identity and
        // the data shapes are fully opaque again.
        let painter = egui::Painter::new(
            egui::Context::default(),
            egui::LayerId::background(),
            rect,
        );
        assert_eq!(crate::map::faded_painter(&painter, 1.0).opacity(), 1.0);
        crate::layer_dock::set_layer_opacity(&mut app, crate::layer_dock::LayerRef::Data(0), 1.0);
        let mut colors = Vec::new();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let painter = ui.painter();
            app.paint_map_layers(ui.ctx(), painter, rect, None, None);
        });
        output.textures_delta.clear();
        for clipped in &output.shapes {
            painted_colors(&clipped.shape, &mut colors);
        }
        assert!(
            colors
                .iter()
                .skip(tile)
                .any(|(textured, color)| !textured && color.a() == 255),
            "an opaque layer paints full-alpha shapes"
        );
    }

    #[test]
    fn zero_opacity_hides_the_paint_but_not_the_layer() {
        let mut app = fixture_app();
        crate::layer_dock::set_layer_opacity(&mut app, crate::layer_dock::LayerRef::Data(0), 0.0);
        assert_eq!(app.data_layers.items[0].opacity, 0.0);
        assert!(app.data_layers.items[0].visible);
        let row = crate::layer_dock::rows(&app)
            .into_iter()
            .find(|row| row.layer == crate::layer_dock::LayerRef::Data(0))
            .unwrap();
        assert!(row.visible);
        assert_eq!(row.opacity, 0.0);

        let painter = egui::Painter::new(
            egui::Context::default(),
            egui::LayerId::background(),
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0)),
        );
        let faded = crate::map::faded_painter(&painter, 0.0);
        assert_eq!(faded.opacity(), 0.0);
    }

    /// Paints the interleaved stack once and returns the shapes' colours in
    /// paint order.
    fn painted_stack(app: &mut RosmApp, rect: egui::Rect) -> Vec<(bool, egui::Color32)> {
        let ctx = egui::Context::default();
        let mut colors = Vec::new();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let painter = ui.painter();
            app.paint_map_layers(ui.ctx(), painter, rect, None, None);
        });
        output.textures_delta.clear();
        for clipped in &output.shapes {
            painted_colors(&clipped.shape, &mut colors);
        }
        colors
    }

    #[test]
    fn the_area_fill_opacity_lets_imagery_show_through() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='52.89' lon='8.39'/>
               <node id='2' lat='52.89' lon='8.41'/>
               <node id='3' lat='52.91' lon='8.41'/>
               <node id='4' lat='52.91' lon='8.39'/>
               <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/>
                 <nd ref='1'/><tag k='building' v='yes'/></way>
             </osm>",
        ));
        app.map.center_lat = 52.9;
        app.map.center_lon = 8.4;
        app.map.zoom = 4000.0;
        app.layers
            .add_imagery_with(
                "https://tiles.test/{z}/{x}/{y}.png",
                std::rc::Rc::new(FixedFetcher(tile_png())),
            )
            .unwrap();
        crate::layer_dock::place_new_layer(&mut app, crate::layer_dock::LayerRef::Extra(0));
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
        // The first untextured mesh after the imagery is the building fill.
        let fill_alpha = |app: &mut RosmApp| -> u8 {
            let colors = painted_stack(app, rect);
            let tile = colors.iter().position(|(textured, _)| *textured).unwrap();
            colors
                .iter()
                .skip(tile + 1)
                .find(|(textured, _)| !textured)
                .map(|(_, color)| color.a())
                .expect("the building fill paints over the imagery")
        };
        app.map.area_fill_opacity = 1.0;
        let opaque = fill_alpha(&mut app);
        app.map.area_fill_opacity = 0.6;
        let faded = fill_alpha(&mut app);
        assert!(opaque > faded, "the default lets imagery show through");
        let expected = f32::from(opaque) * 0.6;
        assert!(
            (f32::from(faded) - expected).abs() <= 1.5,
            "fill alpha {faded} is not 0.6 x {opaque}"
        );
        // 0 hides the fill entirely while the layer stays paintable.
        app.map.area_fill_opacity = 0.0;
        assert_eq!(fill_alpha(&mut app), 0);
    }

    #[test]
    fn a_new_layer_starts_empty_and_active() {
        let mut app = fixture_app();        assert_eq!(app.data_layer_count(), 1);
        let index = app.add_data_layer();
        assert_eq!(index, 1);
        assert_eq!(app.data_layers.active, 1);
        assert_eq!(app.data_layer_count(), 2);
        assert!(app.data().node(1).is_none(), "the new layer is empty");
        assert_eq!(app.data_layers.items[0].editor().unwrap().data.way(10).unwrap().nodes, vec![1, 2]);
    }

    #[test]
    fn each_layer_keeps_its_own_data_and_undo_stack() {
        let mut app = fixture_app();
        app.select_primitive(PrimitiveRef::Node(1));
        app.move_node_to(1, 50.0, 9.0);
        assert!(app.editor.can_undo());

        app.add_data_layer();
        assert!(!app.editor.can_undo(), "the new layer has a fresh history");
        app.draw_node_at(51.0, 10.0);
        assert!(app.editor.can_undo());

        app.switch_data_layer(0);
        assert_eq!(app.data().node(1).unwrap().lat, 50.0);
        assert!(app.editor.can_undo());
        app.undo();
        assert_eq!(app.data().node(1).unwrap().lat, 52.90);

        app.switch_data_layer(1);
        assert!(app.data().node(1).is_none(), "the second layer kept its own data");
        assert_eq!(app.data().nodes.len(), 1);
    }

    #[test]
    fn switching_syncs_the_source_and_dirty_flag() {
        let mut app = fixture_app();
        app.add_data_layer();
        app.draw_node_at(51.0, 10.0);
        assert!(app.dirty);
        app.switch_data_layer(0);
        assert!(!app.dirty, "the first layer has no edits");
        assert!(app.source.is_none());
        app.switch_data_layer(1);
        assert!(app.dirty, "the second layer's edits come back");
    }

    #[test]
    fn visibility_is_per_layer() {
        let mut app = fixture_app();
        app.add_data_layer();
        app.set_data_layer_visible(0, false);
        assert!(!app.data_layers.items[0].visible);
        assert!(app.data_layers.items[1].visible);
        app.switch_data_layer(0);
        assert!(!app.active_layer_visible());
    }

    #[test]
    fn removing_the_active_layer_activates_a_neighbour() {
        let mut app = fixture_app();
        app.add_data_layer();
        app.add_data_layer();
        assert_eq!(app.data_layers.active, 2);
        app.remove_data_layer(2);
        assert_eq!(app.data_layer_count(), 2);
        assert_eq!(app.data_layers.active, 1);

        // Removing a layer before the active one shifts its index.
        app.remove_data_layer(0);
        assert_eq!(app.data_layer_count(), 1);
        assert_eq!(app.data_layers.active, 0);

        // Removing the last layer leaves an empty window, like JOSM.
        app.remove_data_layer(0);
        assert_eq!(app.data_layer_count(), 0);
        assert!(app.data().nodes.is_empty());
        assert!(app.source.is_none());
        assert!(!app.dirty);

        // Adding a layer again starts a fresh one.
        let index = app.add_data_layer();
        assert_eq!(index, 0);
        assert_eq!(app.data_layer_count(), 1);
        assert!(app.data().nodes.is_empty());
    }

    #[test]
    fn merging_a_layer_combines_the_data_as_one_undo_step() {
        let mut app = fixture_app();
        app.add_data_layer();
        app.draw_node_at(51.0, 10.0);
        app.switch_data_layer(0);
        let undo_before = app.editor.undo_len();
        app.merge_data_layer(1).unwrap();
        assert_eq!(app.data_layer_count(), 1);
        assert_eq!(app.data_layers.active, 0);
        assert_eq!(app.editor.undo_len(), undo_before + 1);
        assert_eq!(app.data().nodes.len(), 3);
        assert!(app.data().way(10).is_some());
        assert!(app.shell.status.starts_with("Merged layer:"));
        assert!(app.editor.undo());
        assert_eq!(app.data().nodes.len(), 2);
    }

    #[test]
    fn merging_the_selection_copies_the_objects_into_the_target_layer() {
        let mut app = fixture_app();
        app.add_data_layer();
        app.switch_data_layer(0);
        app.select_primitive(PrimitiveRef::Node(1));
        let message = app.merge_selection_into_layer(1).unwrap();
        assert!(message.contains("into OSM data 2"), "{message}");
        assert_eq!(app.data_layers.active, 0, "the source layer stays active");
        assert!(app.data().node(1).is_some(), "the source keeps its object");
        let target = app.data_layers.items[1].editor().unwrap();
        assert!(target.data.node(1).is_some());
        assert!(target.data.way(10).is_none(), "only the selection is copied");
        assert!(app.data_layers.items[1].dirty);
    }

    #[test]
    fn merging_a_selection_needs_a_selected_target() {
        let mut app = fixture_app();
        assert!(app.merge_selection_into_layer(0).is_err());
        app.add_data_layer();
        app.switch_data_layer(0);
        assert!(
            app.merge_selection_into_layer(1).is_err(),
            "nothing selected"
        );
        app.select_primitive(PrimitiveRef::Way(10));
        app.merge_selection_into_layer(1).unwrap();
        let target = app.data_layers.items[1].editor().unwrap();
        assert!(target.data.way(10).is_some());
        assert!(
            target.data.node(1).is_some() && target.data.node(2).is_some(),
            "the way's nodes come along"
        );
    }

    #[test]
    fn merging_the_active_layer_is_refused() {
        let mut app = fixture_app();
        assert!(app.merge_data_layer(0).is_err());
        assert_eq!(app.data_layer_count(), 1);
    }

    #[test]
    fn opening_a_file_adds_a_layer() {
        let path = std::env::temp_dir().join("rosm-gui-data-layer-test.osm");
        std::fs::write(
            &path,
            "<osm version='0.6'><node id='7' lat='1' lon='2'/></osm>",
        )
        .unwrap();
        let mut app = fixture_app();
        let index = app.open_data_layer(&path).unwrap();
        assert_eq!(index, 1);
        assert_eq!(app.data_layer_count(), 2);
        assert_eq!(app.data().node(7).unwrap().lat, 1.0);
        assert_eq!(app.source.as_deref(), Some(path.as_path()));
        assert_eq!(app.active_layer_name(), "rosm-gui-data-layer-test.osm");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn save_layers_writes_every_checked_layer_and_rejects_empty_paths() {
        let base = std::env::temp_dir();
        let first = base.join(format!("rosm-gui-save-layer-{}-a.osm", std::process::id()));
        let second = base.join(format!("rosm-gui-save-layer-{}-b.osm", std::process::id()));
        std::fs::write(
            &first,
            "<osm version='0.6'><node id='7' lat='1' lon='2'/></osm>",
        )
        .unwrap();
        let mut app = fixture_app();
        app.open_data_layer(&first).unwrap();
        app.add_data_layer();
        app.open_save_layers_dialog();
        assert!(app.shell.save_layers_dialog);
        assert_eq!(app.shell.save_layers.len(), 3);
        assert!(app.shell.save_layers.iter().all(|row| row.include));

        app.shell.save_layers[0].path = first.display().to_string();
        app.shell.save_layers[1].path = second.display().to_string();
        app.shell.save_layers[2].include = false;
        assert_eq!(app.save_layers().unwrap(), 2);
        assert!(!app.shell.save_layers_dialog);
        assert!(!app.dirty);
        let written = crate::app::read_osm_file(&second).unwrap();
        assert!(written.node(7).is_some());
        assert_eq!(app.data_layers.items[1].source.as_deref(), Some(second.as_path()));

        app.open_save_layers_dialog();
        app.shell.save_layers[0].path.clear();
        assert!(app.save_layers().is_err());
        app.shell.save_layers.iter_mut().for_each(|row| row.include = false);
        assert!(app.save_layers().is_err());

        let _ = std::fs::remove_file(first);
        let _ = std::fs::remove_file(second);
    }

    #[test]
    fn a_missing_file_keeps_the_current_layers() {
        let mut app = fixture_app();
        let error = app
            .open_data_layer(Path::new("/definitely/not/here.osm"))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(app.data_layer_count(), 1);
        assert_eq!(app.data_layers.active, 0);
        assert!(app.data().node(1).is_some());
    }

    #[test]
    fn only_a_layer_with_an_extent_is_hatched() {
        let mut app = fixture_app();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let paint = |app: &mut RosmApp| {
            let ctx = egui::Context::default();
            let mut output = ctx.run_pass(Default::default(), |ctx| {
                let painter = ctx.layer_painter(egui::LayerId::background());
                app.paint_downloaded_extents(&painter, rect);
            });
            output.textures_delta.clear();
            output
                .shapes
                .into_iter()
                .map(|clipped| clipped.shape)
                .collect::<Vec<_>>()
        };
        // No extent (a plain file without a source): nothing is shaded.
        assert!(app.data_layers.items[0].extent.is_empty());
        assert!(paint(&mut app).is_empty());
        app.data_layers.items[0]
            .extent
            .add(rosm_core::model::Bounds {
                min_lat: 52.8,
                min_lon: 8.3,
                max_lat: 53.0,
                max_lon: 8.5,
            });
        let shapes = paint(&mut app);
        assert!(!shapes.is_empty(), "the outside bands are hatched");
        // Only hatch lines: the extent rectangles have no visible outline.
        assert!(
            shapes
                .iter()
                .all(|shape| matches!(shape, egui::Shape::LineSegment { .. })),
            "expected hatch lines only, got {:?}",
            shapes.iter().map(std::mem::discriminant).collect::<Vec<_>>()
        );
        // View → Downloaded data boundaries off: the same extent draws nothing.
        let hatched = shapes.len();
        app.map.show_downloaded_boundaries = false;
        assert!(paint(&mut app).is_empty(), "the toggle hides the hatch");
        app.map.show_downloaded_boundaries = true;
        assert_eq!(
            paint(&mut app).len(),
            hatched,
            "the toggle shows exactly the same hatch again"
        );
    }

    #[test]
    fn a_click_picks_the_topmost_data_layer() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut app = fixture_app();
        app.fit_if_needed(rect);
        let pos = app.map.screen_pos(rect, 52.90, 8.40);
        assert_eq!(
            app.topmost_data_hit(rect, pos).map(|(_, primitive)| primitive),
            Some(PrimitiveRef::Node(1))
        );

        // The same node position in a second layer; its node id is different.
        app.add_data_layer_from_data(
            "Second".to_owned(),
            rosm_core::xml::parse_str(
                "<osm version='0.6'><node id='99' lat='52.90' lon='8.40'/></osm>",
            ),
        );
        app.sync_layer_order();
        assert_eq!(
            app.topmost_data_hit(rect, pos).map(|(_, primitive)| primitive),
            Some(PrimitiveRef::Node(99)),
            "the new layer is on top"
        );
        app.canvas_click(rect, pos, false, false);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Node(99)));
        assert_eq!(app.data_layers.active, 1);

        // Put the first layer back on top: the click now picks its node and
        // makes it active.
        assert!(crate::layer_dock::move_layer(
            &mut app,
            crate::layer_dock::LayerRef::Data(1),
            1
        ));
        assert_eq!(
            crate::layer_dock::order(&app)[0],
            crate::layer_dock::LayerRef::Data(0),
            "the first layer is back on top"
        );
        assert_eq!(app.data_layers.active, 1, "moving keeps the layer active");
        assert_eq!(
            app.topmost_data_hit(rect, pos).map(|(_, primitive)| primitive),
            Some(PrimitiveRef::Node(1))
        );
        app.canvas_click(rect, pos, false, false);
        assert_eq!(app.data_layers.active, 0);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Node(1)));
    }

    #[test]
    fn a_download_extent_is_the_union_of_its_areas() {
        let area = |min_lat, min_lon, max_lat, max_lon| rosm_core::model::Bounds {
            min_lat,
            min_lon,
            max_lat,
            max_lon,
        };
        // One rectangle.
        let mut extent = DownloadExtent::default();
        extent.add(area(0.0, 0.0, 1.0, 1.0));
        assert_eq!(extent.areas().len(), 1);
        assert_eq!(extent.overall(), Some(area(0.0, 0.0, 1.0, 1.0)));
        assert!(extent.contains(0.5, 0.5));
        assert!(!extent.contains(1.5, 1.5));

        // Two disjoint rectangles: both stay, the gap is not downloaded.
        extent.add(area(2.0, 2.0, 3.0, 3.0));
        assert_eq!(extent.areas().len(), 2);
        assert_eq!(extent.overall(), Some(area(0.0, 0.0, 3.0, 3.0)));
        assert!(extent.contains(2.5, 2.5));
        assert!(!extent.contains(1.5, 1.5));

        // Two overlapping rectangles: both stay, the overlap is downloaded.
        extent.add(area(0.5, 0.5, 1.5, 1.5));
        assert_eq!(extent.areas().len(), 3);
        assert!(extent.contains(1.2, 1.2));

        // A rectangle containing another replaces the smaller one.
        let mut extent = DownloadExtent::default();
        extent.add(area(0.0, 0.0, 1.0, 1.0));
        extent.add(area(-1.0, -1.0, 2.0, 2.0));
        assert_eq!(extent.areas(), &[area(-1.0, -1.0, 2.0, 2.0)]);
        // Adding the smaller one back is ignored.
        extent.add(area(0.0, 0.0, 1.0, 1.0));
        assert_eq!(extent.areas().len(), 1);

        // A download covering the whole old extent leaves only the new one.
        let mut extent = DownloadExtent::default();
        extent.add(area(0.0, 0.0, 1.0, 1.0));
        extent.add(area(2.0, 2.0, 3.0, 3.0));
        extent.add(area(-1.0, -1.0, 4.0, 4.0));
        assert_eq!(extent.areas(), &[area(-1.0, -1.0, 4.0, 4.0)]);
    }
}
