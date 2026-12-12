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

/// One row of the dock: a layer and the state the row shows.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerRow {
    pub layer: LayerRef,
    pub kind: LayerKind,
    pub name: String,
    /// The tooltip detail: the source path/URL or a short per-type summary.
    pub detail: String,
    pub visible: bool,
    pub active: bool,
    pub dirty: bool,
    /// Whether "Zoom to layer data" has anything to frame.
    pub has_bounds: bool,
}

/// One entry of a layer's right-click menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerAction {
    Rename,
    Duplicate,
    SaveToFile,
    ToggleVisibility,
    ZoomToData,
    Info,
    Delete,
}

impl LayerAction {
    pub const ALL: [Self; 7] = [
        Self::Rename,
        Self::Duplicate,
        Self::SaveToFile,
        Self::ToggleVisibility,
        Self::ZoomToData,
        Self::Info,
        Self::Delete,
    ];

    pub fn label(self, tr: crate::i18n::Language) -> &'static str {
        match self {
            Self::Rename => tr.t("Rename…"),
            Self::Duplicate => tr.t("Duplicate"),
            Self::SaveToFile => tr.t("Save to file…"),
            Self::ToggleVisibility => tr.t("Show or hide"),
            Self::ZoomToData => tr.t("Zoom to layer data"),
            Self::Info => tr.t("Info"),
            Self::Delete => tr.t("Delete layer"),
        }
    }

    /// Entries separated from their neighbours by a menu separator.
    pub fn starts_group(self) -> bool {
        matches!(self, Self::ToggleVisibility | Self::Delete)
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
                LayerAction::Duplicate => data,
                LayerAction::SaveToFile => data || row.kind == LayerKind::Gpx,
                LayerAction::ToggleVisibility | LayerAction::Info => true,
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

/// Dock state that outlives a frame: the menu, the info window and dialogs.
#[derive(Default)]
pub struct LayerDockState {
    pub menu: Option<LayerMenu>,
    pub info: Option<LayerRef>,
    pub rename: Option<RenameState>,
    pub confirm_delete: Option<ConfirmDelete>,
}

/// Every layer as exactly one row, in dock order: data layers, then imagery and
/// GPX layers, then the notes overlay when notes are loaded.
pub fn rows(app: &RosmApp) -> Vec<LayerRow> {
    let mut rows = Vec::new();
    for index in 0..app.data_layers.len() {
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
        rows.push(LayerRow {
            layer: LayerRef::Data(index),
            kind: LayerKind::Data,
            name: layer.name.clone(),
            detail,
            visible: layer.visible,
            active: index == app.data_layers.active,
            dirty: if index == app.data_layers.active {
                app.dirty
            } else {
                layer.dirty
            },
            has_bounds: layer_has_data(app, LayerRef::Data(index)),
        });
    }
    for (index, layer) in app.layers.items.iter().enumerate() {
        let kind = match layer {
            Layer::Imagery(_) => LayerKind::Imagery,
            Layer::Gpx(_) => LayerKind::Gpx,
        };
        rows.push(LayerRow {
            layer: LayerRef::Extra(index),
            kind,
            name: layer.name().to_owned(),
            detail: layer.detail(),
            visible: layer.visible(),
            active: false,
            dirty: false,
            has_bounds: layer_has_data(app, LayerRef::Extra(index)),
        });
    }
    if !app.services.notes.notes.is_empty() {
        rows.push(LayerRow {
            layer: LayerRef::Notes,
            kind: LayerKind::Notes,
            name: app.shell.t("Notes").to_owned(),
            detail: format!(
                "{} {}",
                app.services.notes.visible_notes().len(),
                app.shell.t("note(s)")
            ),
            visible: app.services.notes.visible,
            active: false,
            dirty: false,
            has_bounds: layer_has_data(app, LayerRef::Notes),
        });
    }
    rows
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

/// Shows or hides a layer (the row checkbox and the menu entry share this).
pub fn set_visibility(app: &mut RosmApp, layer: LayerRef, visible: bool) {
    match layer {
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
        LayerRef::Extra(index) => app.layers.remove(index),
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
        LayerAction::Duplicate => match duplicate(app, layer) {
            Ok(_) => {}
            Err(error) => app.shell.set_status(error),
        },
        LayerAction::SaveToFile => save_to_file(app, layer),
        LayerAction::ToggleVisibility => toggle_visibility(app, layer),
        LayerAction::ZoomToData => zoom_to_data(app, layer),
        LayerAction::Info => app.layer_dock.info = Some(layer),
        LayerAction::Delete => request_delete(app, layer),
    }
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
            active: false,
            dirty: false,
            has_bounds,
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
        assert_eq!(
            rows.iter().map(|row| row.kind).collect::<Vec<_>>(),
            vec![
                LayerKind::Data,
                LayerKind::Imagery,
                LayerKind::Gpx,
                LayerKind::Notes
            ]
        );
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
        // A data layer offers every entry.
        for action in LayerAction::ALL {
            assert!(enabled(LayerKind::Data, true, action), "{action:?}");
        }
        // Imagery has no data to duplicate, save or zoom to.
        assert!(enabled(LayerKind::Imagery, false, LayerAction::Rename));
        assert!(enabled(LayerKind::Imagery, false, LayerAction::ToggleVisibility));
        assert!(enabled(LayerKind::Imagery, false, LayerAction::Info));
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
}
