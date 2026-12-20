//! The eframe application: editor state around the OSM data and map viewport.

use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};

use egui_file_dialog::FileDialog;
use rosm_core::Editor;
use rosm_core::api::Bounds;
use rosm_core::api::gui::OsmApi;

use crate::data_layers::DataLayers;
use crate::history::HistoryBrowser;
use crate::layers::Layers;
use crate::media::Media;
use crate::map::{MapView, data_bounds};
use crate::services::Services;
use crate::session::SessionState;
use crate::validator::ValidatorState;
use crate::osm::{self, DataSet, PrimitiveRef};
use crate::tags::{MultiTagEditor, MultiTagEdit, TagEdit, TagEditor, TagField, TagOp, TagSuggestions};
use crate::relations::{Membership, ParentGroup, RelationSummary, RelationsPanelState};
use crate::tools::{
    AccuracyDrag, DrawState, ExtrudeDrag, Lasso, MoveDrag, MovePreview, ParallelDrag,
    TransformDrag, TransformKind, ZoomBox,
};
use crate::ui::shortcuts::{self, Command, KeyBinding};
use crate::ui::{
    Shell, ThemeMode, canvas, cheatsheet, docks, drop_target, gpx_export, menu, preferences,
    presets, relations, remote, restart, services, status, theme, tool_strip, toolbar,
};

/// What a close request does: close immediately or wait for the user's answer
/// in the unsaved-changes dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitDecision {
    CloseNow,
    Ask,
}

/// What a picked path from the file dialog should do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileDialogTarget {
    OpenOsm,
    SaveOsm,
    ImportGpx,
    ImportPreset,
    StyleFile,
    SessionFile,
    MediaFile,
    SaveLayer(usize),
    SaveDataLayer(usize),
    SaveGpxLayer(usize),
    ExportGpx,
    ExportRelationGpx(i64),
    ExportSearch,
}

/// One plugin map mode the user toggled on (ADR-032).
#[derive(Clone, Debug, PartialEq)]
pub struct ActivePluginMode {
    pub plugin_id: String,
    pub mode: rosm_core::plugin::MapMode,
    /// Last screen point handed to the guest, so a motion event is not
    /// repeated for every idle frame.
    pub last_screen: Option<(f32, f32)>,
}

/// One map-mode event a script queued until the canvas rectangle is known.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingPluginEvent {
    pub kind: rosm_core::plugin::MapModeEventKind,
    /// Geographic point when the script named one; the canvas centre otherwise.
    pub position: Option<(f64, f64)>,
    pub buttons: u8,
    pub modifiers: rosm_core::plugin::Modifiers,
    /// The key name of a key event (ABI v2.3), if any.
    pub key: Option<String>,
    /// Whether a key event is an auto-repeat.
    pub repeat: bool,
}

/// One scripted extrude drag, resolved once the canvas rectangle is known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PendingExtrude {
    pub way: i64,
    pub segment: usize,
    /// Pointer offset from the segment midpoint, in canvas points.
    pub offset: egui::Vec2,
    /// Ctrl/Shift held: free angle instead of the perpendicular lock.
    pub free_angle: bool,
    /// Commit at once (finished screenshots) instead of leaving the preview.
    pub commit: bool,
}

/// One viewport state on the AutoScale zoom undo/redo stacks.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ZoomSnapshot {
    center_lat: f64,
    center_lon: f64,
    zoom: f64,
}

/// The whole GUI state. Everything except [`RosmApp::show`] is window-free.
pub struct RosmApp {
    /// The document: OSM data plus the undo/redo history.
    pub editor: Editor,
    pub map: MapView,
    /// Last cursor position over the map, in degrees.
    pub cursor: Option<(f64, f64)>,
    /// The primitive under the pointer, if any, for the status bar.
    pub hovered_primitive: Option<PrimitiveRef>,
    /// File the data came from, shown in the layer list.
    pub source: Option<PathBuf>,
    /// Menus, docks, selection and status message.
    pub shell: Shell,
    /// Draft rows of the tag inspector.
    pub tags: TagEditor,
    /// Recent tags and key/value completion for the inspector.
    pub tag_suggestions: TagSuggestions,
    /// Bounded index of the active layer's tag keys and values.
    pub tag_index: crate::tag_index::TagIndex,
    /// A field the next tag-editor frame should focus (scripted screenshots).
    pub pending_tag_focus: Option<(usize, TagField)>,
    /// Tag table for a multi-primitive selection.
    pub multi_tags: MultiTagEditor,
    /// The Relations dock panel and its add/new/remove dialogs.
    pub relations_panel: RelationsPanelState,
    /// The way being drawn.
    pub draft: DrawState,
    /// The selection polygon being drawn.
    pub lasso: Lasso,
    /// The rectangle dragged by the Zoom map mode.
    pub zoom_box: Option<ZoomBox>,
    /// The rubber-band box dragged on empty canvas in the select/move mode.
    pub select_box: Option<crate::tools::SelectBox>,
    /// The box dragged to download notes, when the notes box mode is on.
    pub notes_box: Option<crate::tools::SelectBox>,
    /// The select-mode press waiting for the drag threshold, if any.
    pub select_press: Option<crate::tools::SelectPress>,
    /// The repeated-click cycle through overlapping objects.
    pub click_cycle: crate::tools::ClickCycle,
    /// Canvas clicks queued by a script, applied once the map rectangle is
    /// known (scripted screenshots have no pointer events of their own).
    pub pending_canvas_clicks: Vec<(f64, f64)>,
    /// Map-mode events queued by a script, applied once the map rectangle is
    /// known so their hover and position use the real canvas.
    pub pending_plugin_events: Vec<PendingPluginEvent>,
    /// A scripted extrude drag resolved against the real canvas rectangle.
    pub pending_extrude: Option<PendingExtrude>,
    /// The node being dragged, if any.
    pub drag: Option<MoveDrag>,
    /// The way segment being extruded, if any.
    pub extrude: Option<ExtrudeDrag>,
    /// The way node being placed precisely, if any.
    pub accuracy: Option<AccuracyDrag>,
    /// The way being offset into a parallel copy, if any.
    pub parallel: Option<ParallelDrag>,
    /// The selection being rotated or scaled, if any.
    pub transform: Option<TransformDrag>,
    /// Copied primitives, ready to paste.
    pub clipboard: rosm_core::Clipboard,
    /// OSM API client: download, upload, changesets and notes.
    pub api: OsmApi,
    /// Download/upload dialogs and the conflict state.
    pub services: Services,
    /// The save/load session dialog.
    pub session: SessionState,
    /// Autosave interval/policy and the background writer.
    pub backup: crate::autosave::AutosaveState,
    /// The startup crash-recovery and session-restore dialogs.
    pub recovery: crate::autosave::RecoveryState,
    /// True when the desktop shell opened a file from the command line; the
    /// stored session is then not offered on top of it.
    pub started_with_file: bool,
    /// Where the OAuth settings are persisted, when the app was started from
    /// the desktop shell (`None` in tests keeps them off the real disk).
    pub settings_path: Option<PathBuf>,
    /// Whether UI changes are written back to the settings file. Scripted and
    /// headless runs (`--script`, `--screenshot`, `--bench-*`) turn this off
    /// so a demo state never clobbers the user's preferences.
    pub persist_ui_settings: bool,
    /// Whether this run may open a system (portal/helper) file chooser. Only
    /// the interactive window enables it after the headless modes returned;
    /// tests and agent transports keep the in-app selector.
    pub allow_system_file_dialog: bool,
    /// The pure-Rust file selector shared by the open/save/GPX dialogs.
    pub file_dialog: FileDialog,
    /// What the next picked path should do.
    pub file_dialog_target: Option<FileDialogTarget>,
    /// The selector was open on the previous frame, to notice its close.
    file_dialog_was_open: bool,
    /// A native chooser just returned; repaint once so the window does not
    /// look frozen after the blocking dialog closes.
    picker_repaint: bool,
    /// The filter list and its cached hide/disable marks.
    pub filters: crate::filter::FilterState,
    /// The validator panel and its last results.
    pub validator: ValidatorState,
    /// The plugin registry (built-in trait modules plus loaded WASM guests).
    pub plugins: rosm_core::plugin::Registry,
    /// Where WASM plugins were loaded from, once the desktop shell scanned it.
    pub plugin_dir: Option<PathBuf>,
    /// Allow-listed module paths with their SHA-256, persisted in the config.
    pub plugin_trust: rosm_core::plugin::trust::TrustStore,
    /// Modules skipped at load, with the path and reason. Shown in Preferences.
    pub plugin_errors: Vec<String>,
    /// Cached plugin overlays: (editor revision, registry revision, context
    /// signature, overlays).
    plugin_overlays: std::cell::RefCell<(u64, u64, String, Vec<rosm_core::plugin::MapOverlay>)>,
    /// Log lines collected from the plugins' ring buffers, newest last.
    pub plugin_log: std::cell::RefCell<Vec<rosm_core::plugin::PluginLogLine>>,
    /// Map modes accepted from running plugins, keyed by plugin id, after the
    /// icon and shortcut checks. Rebuilt by [`Self::refresh_plugin_modes`].
    pub plugin_map_modes: Vec<(String, rosm_core::plugin::MapMode)>,
    /// Map modes refused for an unknown icon or a conflicting shortcut.
    pub plugin_mode_errors: Vec<String>,
    /// The plugin map mode owning the canvas, when one is toggled on.
    pub plugin_mode: Option<ActivePluginMode>,
    /// The temporary overlay the active map mode's last event returned
    /// (ABI v2.2); painted above the data and cleared by an empty answer.
    pub plugin_preview: Option<rosm_core::plugin::MapModePreview>,
    /// Rotation of the mode's cursor sprite in degrees clockwise from screen
    /// up (ABI v2.3); 0 is the default orientation.
    pub plugin_cursor_angle: f32,
    /// Plugin ids already reported as disabled, so the status line is set once.
    reported_disabled_plugins: std::collections::BTreeSet<String>,
    /// The object history browser and reverter.
    pub history: HistoryBrowser,
    /// Photos and audio markers correlated with the GPX track.
    pub media: Media,
    /// The PlayHeadDragMode gesture state.
    pub playhead: crate::media::PlayHeadDrag,
    /// Imagery and GPX layers shown over the OSM data.
    pub layers: Layers,
    /// File → Export GPX…: source, path and the last error.
    pub gpx_export: crate::gpx_export::GpxExportState,
    /// The JOSM-XML preset catalog (the full vendored catalogue once loaded,
    /// the builtin document before that, plus installed files).
    pub presets: rosm_core::preset::PresetCatalog,
    /// Whether `presets` holds the full vendored catalogue.
    pub presets_full: bool,
    /// The form of the preset being configured, if one has fields.
    pub preset_form: Option<crate::ui::presets::PresetForm>,
    /// JOSM's `LAST_VALUES`: the last value entered per preset key, for
    /// `use_last_as_default`.
    pub preset_last_values: std::collections::HashMap<String, String>,
    /// JOSM's static `auto_increment_selected`: the chosen increment step.
    pub preset_auto_increment: i32,
    /// JOSM's `PROP_FILL_DEFAULT` (`taggingpreset.fill-default-for-tagged-primitives`).
    pub preset_fill_default: bool,
    /// JOSM's `SORT_MENU` (`taggingpreset.sortvalues`).
    pub preset_sort_menu: bool,
    /// JOSM's `SEARCH_IN_TAGS` (`taggingpreset.dialog.search-in-tags`).
    pub preset_search_in_tags: bool,
    /// JOSM's `ONLY_APPLICABLE` (`taggingpreset.dialog.only-applicable-to-selection`).
    pub preset_only_applicable: bool,
    /// JOSM's `favoriteIndex` per preset id: the selected preset gets 300 and
    /// every other favorite decays by one on each selection. Session-only,
    /// like JOSM's (it has a TODO to save them).
    pub preset_favorites: std::collections::HashMap<String, i32>,
    /// The OSM data layers and which one the tools edit.
    pub data_layers: DataLayers,
    /// The dock's layer stack, top row first; it decides the draw order.
    pub layer_order: crate::layer_dock::LayerOrder,
    /// The Layers dock's menu, info window and dialogs.
    pub layer_dock: crate::layer_dock::LayerDockState,
    /// The remembered position and size of every floating window kind.
    pub windows: crate::ui::windows::WindowMemory,
    /// The JOSM-style remote-control HTTP endpoint.
    pub remote_control: crate::remote_control::RemoteControl,
    /// A bounding box from remote control or a download, framed on the next
    /// canvas when the map size is not known yet.
    pending_view_bounds: Option<(f64, f64, f64, f64)>,
    /// Zoom undo/redo stacks for JOSM's AutoScale previous/next modes.
    zoom_undo: Vec<ZoomSnapshot>,
    zoom_redo: Vec<ZoomSnapshot>,
    /// Time of the last wheel-zoom event, so one wheel gesture is one entry.
    last_wheel_zoom: Option<f64>,
    /// True while a pan drag has already pushed its undo entry.
    pan_zoom_active: bool,
    /// Bounds of the last downloads, newest last, for AutoScale "download".
    download_sources: Vec<Bounds>,
    /// The source "download" shows next; `usize::MAX` means the newest.
    download_source: usize,
    /// The map canvas rectangle of the last frame, for "download the current view".
    pub last_map_rect: Option<egui::Rect>,
    /// A pointer position forced by a script instead of the real pointer, so a
    /// headless screenshot can show the map cursor (and its hover state).
    pub forced_pointer: Option<crate::cursor::ForcedPointer>,
    /// Modifiers forced by a script for the same reason; `None` reads them
    /// from the real input.
    pub forced_modifiers: Option<(bool, bool, bool)>,
    /// The map-cursor preference plus this run's environment/CLI overrides.
    pub map_cursor: crate::cursor::MapCursorSettings,
    /// The throttled `ROSM_CURSOR_DEBUG` line writer.
    pub cursor_debug: crate::cursor::CursorDebug,
    /// True while running without a window (`--screenshot`, benches): the map
    /// cursor is only painted when a script placed the pointer.
    pub headless: bool,
    /// True when there are edits that have not been saved.
    pub dirty: bool,
    needs_fit: bool,
    /// Live primitive counts, cached per editor revision.
    counts: Cell<(u64, usize, usize, usize)>,
    applied_theme: Option<ThemeMode>,
    applied_font_size: Option<f32>,
    applied_title: Option<String>,
    /// Smoothed frame timing, the adaptive level and the HUD values.
    pub perf: crate::adaptive::FrameState,
}

impl RosmApp {
    pub fn new(data: DataSet) -> Self {
        let mut app = Self {
            editor: Editor::from_data(data),
            map: MapView::default(),
            cursor: None,
            hovered_primitive: None,
            source: None,
            shell: Shell::default(),
            tags: TagEditor::default(),
            tag_suggestions: TagSuggestions::default(),
            tag_index: crate::tag_index::TagIndex::default(),
            pending_tag_focus: None,
            multi_tags: MultiTagEditor::default(),
            relations_panel: RelationsPanelState::default(),
            draft: DrawState::default(),
            lasso: Lasso::default(),
            zoom_box: None,
            select_box: None,
            notes_box: None,
            select_press: None,
            click_cycle: crate::tools::ClickCycle::default(),
            pending_canvas_clicks: Vec::new(),
            pending_plugin_events: Vec::new(),
            pending_extrude: None,
            drag: None,
            extrude: None,
            accuracy: None,
            parallel: None,
            transform: None,
            clipboard: rosm_core::Clipboard::default(),
            api: OsmApi::from_env(),
            services: Services::default(),
            session: SessionState::default(),
            backup: crate::autosave::AutosaveState::default(),
            recovery: crate::autosave::RecoveryState::default(),
            started_with_file: false,
            settings_path: None,
            persist_ui_settings: true,
            allow_system_file_dialog: false,
            file_dialog: FileDialog::new(),
            file_dialog_target: None,
            file_dialog_was_open: false,
            picker_repaint: false,
            filters: crate::filter::FilterState::default(),
            validator: ValidatorState::default(),
            plugins: rosm_core::plugin::Registry::with_builtins(),
            plugin_dir: None,
            plugin_trust: rosm_core::plugin::trust::TrustStore::default(),
            plugin_errors: Vec::new(),
            plugin_overlays: std::cell::RefCell::new((
                u64::MAX,
                u64::MAX,
                String::new(),
                Vec::new(),
            )),
            plugin_log: std::cell::RefCell::new(Vec::new()),
            plugin_map_modes: Vec::new(),
            plugin_mode_errors: Vec::new(),
            plugin_mode: None,
            plugin_preview: None,
            plugin_cursor_angle: 0.0,
            reported_disabled_plugins: std::collections::BTreeSet::new(),
            history: HistoryBrowser::default(),
            media: Media::default(),
            playhead: crate::media::PlayHeadDrag::default(),
            layers: Layers::default(),
            gpx_export: crate::gpx_export::GpxExportState::default(),
            presets: rosm_core::preset::PresetCatalog::parse(
                rosm_core::preset::xml::BUILTIN_PRESETS_XML,
            ),
            presets_full: false,
            preset_form: None,
            preset_last_values: std::collections::HashMap::new(),
            preset_auto_increment: 0,
            preset_fill_default: false,
            preset_sort_menu: true,
            preset_search_in_tags: true,
            preset_only_applicable: true,
            preset_favorites: std::collections::HashMap::new(),
            data_layers: DataLayers::default(),
            layer_order: crate::layer_dock::LayerOrder::default(),
            layer_dock: crate::layer_dock::LayerDockState::default(),
            windows: crate::ui::windows::WindowMemory::default(),
            remote_control: crate::remote_control::RemoteControl::default(),
            pending_view_bounds: None,
            zoom_undo: Vec::new(),
            zoom_redo: Vec::new(),
            last_wheel_zoom: None,
            pan_zoom_active: false,
            download_sources: Vec::new(),
            download_source: usize::MAX,
            last_map_rect: None,
            forced_pointer: None,
            forced_modifiers: None,
            map_cursor: crate::cursor::MapCursorSettings::default(),
            cursor_debug: crate::cursor::CursorDebug::default(),
            headless: false,
            dirty: false,
            needs_fit: true,
            counts: Cell::new((u64::MAX, 0, 0, 0)),
            applied_theme: None,
            applied_font_size: None,
            applied_title: None,
            perf: crate::adaptive::FrameState::default(),
        };
        app.layers.load_installed_imagery();
        // The Server preferences show the API the client actually uses (the
        // environment or the production default at startup).
        app.services.settings.api_url =
            rosm_core::api::api_root_from_base_url(&app.api.config().base_url);
        app
    }

    pub fn data(&self) -> &DataSet {
        &self.editor.data
    }

    /// Scans the default plugin directory (or `ROSM_PLUGINS_DIR`) for WASM
    /// guests and merges them into the registry. Called by the desktop shell
    /// after the saved settings (and so the trust allow-list) are loaded;
    /// tests call [`Self::load_wasm_plugins_from`].
    pub fn load_wasm_plugins(&mut self) {
        if let Some(dir) = rosm_core::plugin::wasm::default_plugins_dir() {
            // The bundled plugins ship in the binary; first run copies them
            // into the (trusted) plugin directory so enabling needs no download.
            let installed = crate::bundled_plugins::install_into(&dir);
            self.load_wasm_plugins_from(&dir);
            if let Err(error) = installed {
                self.plugin_errors.push(format!(
                    "could not install the bundled plugins in {}: {error}",
                    dir.display()
                ));
            }
        }
    }

    /// Loads `.wasm` files from `dir`, skipping bad modules with a reason that
    /// Preferences can display. The built-ins stay registered first.
    ///
    /// A module outside the user plugin directory is listed but not trusted
    /// until its SHA-256 is on [`Self::plugin_trust`]; a stale entry for a path
    /// whose bytes changed is dropped here and the updated store is persisted.
    pub fn load_wasm_plugins_from(&mut self, dir: &Path) {
        let trusted_dir = rosm_core::plugin::wasm::user_plugins_dir();
        let mut policy = rosm_core::plugin::trust::TrustPolicy::sandboxed(
            trusted_dir,
            self.plugin_trust.clone(),
        );
        let report =
            rosm_core::plugin::wasm::load_dir_with_trust(dir, Default::default(), &mut policy);
        // `evaluate` drops a stale entry for a changed module; the in-memory
        // store is authoritative and the next config save writes the removal.
        self.plugin_trust = policy.into_store();
        self.plugin_dir = Some(dir.to_path_buf());
        self.plugins = rosm_core::plugin::Registry::with_builtins_and(report.plugins);
        self.plugin_errors = report
            .errors
            .iter()
            .map(ToString::to_string)
            .chain(
                self.plugins
                    .plugin_problems()
                    .into_iter()
                    .map(|(id, problem)| format!("{id}: {problem}")),
            )
            .collect();
        self.plugin_mode = None;
        *self.plugin_overlays.borrow_mut() = (u64::MAX, u64::MAX, String::new(), Vec::new());
        self.refresh_plugin_modes();
    }

    /// Re-applies the saved `[plugins]` choices after the WASM modules are
    /// registered. The early settings load only had the built-ins; this second
    /// pass starts the persisted guests too (untrusted ones stay off).
    pub fn restore_plugin_choices(&mut self) {
        let Some(path) = self.settings_path.clone() else {
            return;
        };
        if let Ok(saved) = crate::settings::SavedSettings::load(&path) {
            self.plugins.restore_plugin_settings(&saved.plugin_settings);
            self.plugins.apply_saved(&saved.plugins);
        }
        self.refresh_plugin_modes();
    }

    /// Records `path` with exactly `hash` as trusted and rescans the plugin
    /// directory, so the module can be enabled in the same session.
    pub fn trust_plugin(&mut self, path: &Path, hash: &str) {
        if !self.plugin_trust.trust(path, hash) {
            return;
        }
        self.remember_ui_settings();
        self.reload_plugins();
    }

    /// Rescans the plugin directory and applies the enable choices now, without
    /// a restart. Choices already known are kept, and a plugin newly dropped
    /// into the directory takes its saved choice from the config file.
    pub fn reload_plugins(&mut self) {
        let mut preferences = self.plugins.preferences();
        let mut plugin_settings = None;
        if let Some(path) = &self.settings_path
            && let Ok(saved) = crate::settings::SavedSettings::load(path)
        {
            for (id, enabled) in saved.plugins {
                preferences.insert(id, enabled);
            }
            plugin_settings = Some(saved.plugin_settings);
        }
        match self
            .plugin_dir
            .clone()
            .or_else(rosm_core::plugin::wasm::default_plugins_dir)
        {
            Some(dir) => self.load_wasm_plugins_from(&dir),
            None => {
                self.plugins = rosm_core::plugin::Registry::with_builtins();
                *self.plugin_overlays.borrow_mut() = (u64::MAX, u64::MAX, String::new(), Vec::new());
            }
        }
        if let Some(settings) = plugin_settings {
            self.plugins.restore_plugin_settings(&settings);
        }
        self.plugins.apply_saved(&preferences);
        let active = self.plugins.enabled().count();
        let total = self.plugins.all().count();
        self.shell.status = self.shell.tf(
            "Reloaded plugins: {0} registered, {1} running",
            &[&total, &active],
        );
        self.refresh_plugin_modes();
    }

    /// Drops cached views of the document after it changed outside a normal
    /// edit path (a download, an upload or a conflict resolution).
    pub fn invalidate_caches(&mut self) {
        self.map.invalidate();
        self.counts.set((u64::MAX, 0, 0, 0));
        *self.plugin_overlays.borrow_mut() = (u64::MAX, u64::MAX, String::new(), Vec::new());
    }

    /// Live node/way/relation counts, cached per editor revision so the docks
    /// and status bar do not walk a country extract on every frame.
    pub fn live_counts(&self) -> (usize, usize, usize) {
        let revision = self.editor.revision();
        let (cached_revision, nodes, ways, relations) = self.counts.get();
        if cached_revision == revision {
            return (nodes, ways, relations);
        }
        let counts = osm::live_counts(&self.editor.data);
        self.counts.set((revision, counts.0, counts.1, counts.2));
        counts
    }

    /// Reads an OSM file through `rosm-core` and prepares an app for it.
    pub fn open(path: &Path) -> io::Result<Self> {
        let data = read_osm_file(path)?;
        let mut app = Self::new(data);
        app.set_source(path);
        Ok(app)
    }

    /// The startup path: a GPX file (plain, gzip or bzip2) becomes a GPX
    /// layer, everything else opens as OSM data.
    pub fn open_any(path: &Path) -> io::Result<Self> {
        if rosm_core::formats::payload_of_file(path).ok().flatten()
            == Some(rosm_core::formats::Payload::Gpx)
        {
            let mut app = Self::new(DataSet::default());
            let index = app
                .layers
                .import_gpx(path)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            crate::layer_dock::place_new_layer(&mut app, crate::layer_dock::LayerRef::Extra(index));
            return Ok(app);
        }
        Self::open(path)
    }

    pub(crate) fn set_source(&mut self, path: &Path) {
        self.source = Some(path.to_path_buf());
        self.sync_path_inputs();
        let index = self.data_layers.active;
        if let Some(layer) = self.data_layers.items.get_mut(index) {
            layer.source = self.source.clone();
            layer.name = crate::data_layers::OsmDataLayer::name_from_source(path);
        }
    }

    /// Mirrors the active layer's source into the open/save dialog fields.
    pub fn sync_path_inputs(&mut self) {
        let source = self
            .source
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        self.shell.path_input = source.clone();
        self.shell.save_path_input = source;
    }

    /// Opens a file chosen from Open or Open recent: GPX by content becomes a
    /// GPX layer, OSM XML/PBF (any supported compression) a data layer.
    pub fn open_any_file(&mut self, path: &Path) -> Result<(), String> {
        match rosm_core::formats::payload_of_file(path) {
            Ok(Some(rosm_core::formats::Payload::Gpx)) => {
                let index = self.layers.import_gpx(path)?;
                crate::layer_dock::place_new_layer(
                    self,
                    crate::layer_dock::LayerRef::Extra(index),
                );
                Ok(())
            }
            Ok(_) => self
                .open_data_layer(path)
                .map(|_| ())
                .map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        }
    }

    /// Replaces the current document with another OSM file. The current
    /// document is kept untouched when the file cannot be read.
    pub fn open_path(&mut self, path: &Path) -> io::Result<()> {
        let data = read_osm_file(path)?;
        self.editor = Editor::from_data(data);
        self.map.invalidate();
        self.counts.set((u64::MAX, 0, 0, 0));
        self.set_source(path);
        self.shell.selection.clear();
        self.draft.cancel();
        self.drag = None;
        self.extrude = None;
        self.accuracy = None;
        self.parallel = None;
        self.tags.reload(None, None);
        self.dirty = false;
        self.map.show_nodes = true;
        self.map.show_ways = true;
        self.request_fit();
        self.remember_recent_file(path);
        self.shell.set_status(self.shell.tf("Opened {0}", &[&path.display()]));
        Ok(())
    }

    /// Adds a file to the recent list and persists it when a config path is
    /// known (the menu's File → Open recent entries).
    pub fn remember_recent_file(&mut self, path: &Path) {
        self.shell.remember_recent_file(path);
        if let Err(error) = self.persist_settings() {
            eprintln!("warning: could not save the recent files: {error}");
        }
    }

    /// Opens a file or save selector: the desktop's own chooser when one is
    /// installed, else the in-app `egui-file-dialog`.
    fn pick_file(&mut self, kind: crate::file_picker::PickerKind, target: FileDialogTarget) {
        // Only a real user click in the interactive window may open a system
        // dialog. Scripted and headless runs use the in-app selector, which
        // the screenshot drives, and never spawn a native process.
        let interactive =
            self.allow_system_file_dialog && self.persist_ui_settings && !self.headless;
        if !interactive {
            self.open_in_app_file_dialog(kind, target);
            return;
        }
        // A selector cancelled earlier may have left its target behind; the
        // native chooser sets it again only when it really picks a file.
        self.file_dialog_target = None;
        let title = match kind {
            crate::file_picker::PickerKind::Open => self.shell.t("Open file"),
            crate::file_picker::PickerKind::Save => self.shell.t("Save File"),
        };
        let start = self.file_dialog_start_dir(&target);
        let outcome = crate::file_picker::pick(kind, start.as_deref(), title, interactive);
        // The native dialog blocked this thread; ask for one more frame so the
        // window repaints and does not look frozen after it closes.
        self.picker_repaint = true;
        match outcome {
            crate::file_picker::PickOutcome::Picked(path) => {
                self.file_dialog_target = Some(target);
                self.apply_picked_path(path, None);
            }
            // A close, abort or timeout after the dialog was shown is final:
            // opening the in-app selector here would stack a second chooser
            // on top of the action the user just cancelled.
            crate::file_picker::PickOutcome::Cancelled => {}
            crate::file_picker::PickOutcome::Unavailable => {
                // No system chooser could be started (no portal, no helper):
                // say so instead of silently switching.
                self.shell.set_status(
                    self.shell
                        .t("The system file dialog is unavailable; using the in-app selector"),
                );
                self.open_in_app_file_dialog(kind, target);
            }
        }
    }

    /// The pure-Rust selector, used when no native chooser is available (or a
    /// scripted run must stay headless).
    fn open_in_app_file_dialog(
        &mut self,
        kind: crate::file_picker::PickerKind,
        target: FileDialogTarget,
    ) {
        self.prepare_file_dialog(target);
        match kind {
            crate::file_picker::PickerKind::Open => self.file_dialog.pick_file(),
            crate::file_picker::PickerKind::Save => self.file_dialog.save_file(),
        }
    }

    /// Opens the file selector for an OSM XML/PBF file.
    pub fn pick_open_file(&mut self) {
        self.pick_file(crate::file_picker::PickerKind::Open, FileDialogTarget::OpenOsm);
    }

    /// Opens the file selector to choose where the document is saved.
    pub fn pick_save_file(&mut self) {
        self.pick_file(crate::file_picker::PickerKind::Save, FileDialogTarget::SaveOsm);
    }

    /// Opens the file selector for a GPX track.
    pub fn pick_gpx_file(&mut self) {
        self.pick_file(crate::file_picker::PickerKind::Open, FileDialogTarget::ImportGpx);
    }

    /// Imports a GPX file chosen by a selector as a new overlay layer.
    pub fn import_gpx_path(&mut self, path: &Path) {
        match self.layers.import_gpx(path) {
            Ok(index) => {
                crate::layer_dock::place_new_layer(
                    self,
                    crate::layer_dock::LayerRef::Extra(index),
                );
                self.shell
                    .set_status(self.shell.tf("Imported {0}", &[&path.display()]));
            }
            Err(error) => self.shell.set_status(error),
        }
    }

    /// Opens the file selector for a MapCSS stylesheet.
    pub fn pick_style_file(&mut self) {
        self.pick_file(crate::file_picker::PickerKind::Open, FileDialogTarget::StyleFile);
    }

    /// Opens the file selector for a session file.
    pub fn pick_session_file(&mut self) {
        self.pick_file(crate::file_picker::PickerKind::Open, FileDialogTarget::SessionFile);
    }

    /// Opens the file selector for a photo/audio import.
    pub fn pick_media_file(&mut self) {
        self.pick_file(crate::file_picker::PickerKind::Open, FileDialogTarget::MediaFile);
    }

    /// Opens the save selector for one row of the Save layers dialog.
    pub fn pick_save_layer_file(&mut self, index: usize) {
        self.pick_file(crate::file_picker::PickerKind::Save, FileDialogTarget::SaveLayer(index));
    }

    /// Opens the save selector for one layer's "Save to file" menu entry.
    pub fn pick_save_data_layer_file(&mut self, index: usize) {
        self.pick_file(
            crate::file_picker::PickerKind::Save,
            FileDialogTarget::SaveDataLayer(index),
        );
    }

    /// Opens the save selector for a GPX layer's "Save to file" menu entry.
    pub fn pick_save_gpx_file(&mut self, index: usize) {
        self.pick_file(
            crate::file_picker::PickerKind::Save,
            FileDialogTarget::SaveGpxLayer(index),
        );
    }

    /// The directory a selector for `target` starts in: the layer's own file,
    /// the document's folder, else the home directory.
    fn file_dialog_start_dir(&self, target: &FileDialogTarget) -> Option<PathBuf> {
        let layer_dir = match target {
            FileDialogTarget::SaveDataLayer(index) => self
                .data_layers
                .items
                .get(*index)
                .and_then(|layer| layer.source.as_ref())
                .and_then(|path| path.parent())
                .map(Path::to_path_buf),
            FileDialogTarget::SaveGpxLayer(index) => self
                .layers
                .items
                .get(*index)
                .and_then(|layer| match layer {
                    crate::layers::Layer::Gpx(gpx) => gpx.path.as_ref(),
                    _ => None,
                })
                .and_then(|path| path.parent())
                .map(Path::to_path_buf),
            _ => None,
        };
        layer_dir
            .or_else(|| {
                self.source
                    .as_ref()
                    .and_then(|path| path.parent())
                    .map(Path::to_path_buf)
            })
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .filter(|path| path.is_dir())
    }

    pub(crate) fn prepare_file_dialog(&mut self, target: FileDialogTarget) {
        self.apply_file_dialog_labels();
        let directory = self.file_dialog_start_dir(&target);
        self.file_dialog_target = Some(target);
        let default_file_name = match target {
            FileDialogTarget::SaveOsm => self
                .source
                .as_ref()
                .and_then(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "map.osm".to_owned()),
            FileDialogTarget::ImportGpx => "track.gpx".to_owned(),
            FileDialogTarget::ImportPreset => "presets.xml".to_owned(),
            FileDialogTarget::StyleFile => "style.mapcss".to_owned(),
            FileDialogTarget::SessionFile => "session.rosmsession".to_owned(),
            FileDialogTarget::MediaFile => String::new(),
            FileDialogTarget::SaveLayer(_) => "layer.osm".to_owned(),
            FileDialogTarget::SaveDataLayer(index) => self
                .data_layers
                .items
                .get(index)
                .map(|layer| {
                    layer
                        .source
                        .as_ref()
                        .and_then(|path| path.file_name())
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| format!("{}.osm", save_file_stem(&layer.name)))
                })
                .unwrap_or_else(|| "layer.osm".to_owned()),
            FileDialogTarget::SaveGpxLayer(index) => self
                .layers
                .items
                .get(index)
                .map(|layer| match layer {
                    crate::layers::Layer::Gpx(gpx) => gpx
                        .path
                        .as_ref()
                        .and_then(|path| path.file_name())
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| {
                            format!("{}.gpx", save_file_stem(&gpx.name))
                        }),
                    _ => "track.gpx".to_owned(),
                })
                .unwrap_or_else(|| "track.gpx".to_owned()),
            FileDialogTarget::ExportGpx => self
                .gpx_export
                .path
                .trim()
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| "export.gpx".to_owned()),
            FileDialogTarget::ExportRelationGpx(id) => format!("relation-{id}.gpx"),
            FileDialogTarget::ExportSearch => "search-results.tsv".to_owned(),
            FileDialogTarget::OpenOsm => String::new(),
        };
        let config = self.file_dialog.config_mut();
        if let Some(directory) = directory {
            config.initial_directory = directory;
        }
        config.default_file_name = default_file_name;
    }

    /// Localizes the third-party file selector's labels from the catalog.
    ///
    /// `egui-file-dialog` ships English labels only and expects the host to
    /// replace them; icons are kept and only the words come from the catalog.
    fn apply_file_dialog_labels(&mut self) {
        let tr = self.shell.language;
        let labels = self.file_dialog.labels_mut();
        labels.title_select_directory = tr.t("Select Folder").to_owned();
        labels.title_select_file = tr.t("Open file").to_owned();
        labels.title_select_multiple = tr.t("Select Multiple").to_owned();
        labels.title_save_file = tr.t("Save File").to_owned();
        labels.cancel = tr.t("Cancel").to_owned();
        labels.overwrite = tr.t("Overwrite").to_owned();
        labels.reload = tr.t("Reload").to_owned();
        labels.working_directory = tr.t("Go to working directory").to_owned();
        labels.select_all = tr.t("Select all").to_owned();
        labels.show_hidden = tr.t("Show hidden").to_owned();
        labels.show_system_files = tr.t("Show system files").to_owned();
        labels.heading_pinned = tr.t("Pinned").to_owned();
        labels.heading_places = tr.t("Places").to_owned();
        labels.heading_devices = tr.t("Devices").to_owned();
        labels.heading_removable_devices = tr.t("Removable Devices").to_owned();
        labels.home_dir = tr.t("Home").to_owned();
        labels.desktop_dir = tr.t("Desktop").to_owned();
        labels.documents_dir = tr.t("Documents").to_owned();
        labels.downloads_dir = tr.t("Downloads").to_owned();
        labels.audio_dir = tr.t("Audio").to_owned();
        labels.pictures_dir = tr.t("Pictures").to_owned();
        labels.videos_dir = tr.t("Videos").to_owned();
        labels.pin_folder = tr.t("Pin").to_owned();
        labels.unpin_folder = tr.t("Unpin").to_owned();
        labels.rename_pinned_folder = tr.t("Rename").to_owned();
        labels.selected_directory = format!("{}:", tr.t("Selected directory"));
        labels.selected_file = format!("{}:", tr.t("Selected file"));
        labels.selected_items = format!("{}:", tr.t("Selected items"));
        labels.file_name = format!("{}:", tr.t("File name"));
        labels.file_filter_all_files = tr.t("All Files").to_owned();
        labels.save_extension_any = tr.t("Any").to_owned();
        labels.open_button = tr.t("Open").to_owned();
        labels.save_button = tr.t("Save").to_owned();
        labels.cancel_button = tr.t("Cancel").to_owned();
        labels.overwrite_file_modal_text =
            tr.t("already exists. Do you want to overwrite it?").to_owned();
        labels.err_empty_folder_name = tr.t("Name of the folder cannot be empty").to_owned();
        labels.err_empty_file_name = tr.t("The file name cannot be empty").to_owned();
        labels.err_directory_exists =
            tr.t("A directory with the name already exists").to_owned();
        labels.err_file_exists = tr.t("A file with the name already exists").to_owned();
        // egui-file-dialog's default icons are emoji the bundled fonts do not
        // carry, so they painted as empty rectangles. Keep only glyphs the
        // font atlas really has (a plain ASCII/arrow set); the search and
        // path-edit fields drop their icon because their hint text says what
        // they are.
        let config = self.file_dialog.config_mut();
        config.err_icon = "!".to_owned();
        config.warn_icon = "!".to_owned();
        config.default_file_icon = "·".to_owned();
        config.default_folder_icon = ">".to_owned();
        config.pinned_icon = "*".to_owned();
        config.device_icon = "#".to_owned();
        config.removable_device_icon = "#".to_owned();
        config.parent_directory_icon = "↑".to_owned();
        config.back_icon = "←".to_owned();
        config.forward_icon = "→".to_owned();
        config.menu_icon = "=".to_owned();
        config.search_icon = String::new();
        config.path_edit_icon = String::new();
    }

    /// Draws the file selector and applies the picked path to its action.
    pub fn poll_file_dialog(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.picker_repaint) {
            ctx.request_repaint();
        }
        if std::mem::take(&mut self.shell.restart_pending) {
            self.restart_now(ctx);
        }
        self.file_dialog.update(ctx);
        if self.shell.restart_after_save
            && matches!(
                self.file_dialog.state(),
                egui_file_dialog::DialogState::Cancelled
            )
        {
            self.shell.restart_after_save = false;
            self.shell.set_status(self.shell.t("Restart cancelled"));
        }
        if let Some(path) = self.file_dialog.take_picked() {
            self.apply_picked_path(path, Some(ctx));
        }
        self.settle_file_dialog(ctx);
    }

    /// After the selector closes, drop its pending target and any keyboard
    /// focus a field inside it kept: an invisible focused widget would swallow
    /// the next keystrokes and make the window look unresponsive.
    fn settle_file_dialog(&mut self, ctx: &egui::Context) {
        let open = self.file_dialog.state() == &egui_file_dialog::DialogState::Open;
        if self.file_dialog_was_open && !open {
            self.file_dialog_target = None;
            ctx.memory_mut(|memory| {
                if let Some(id) = memory.focused() {
                    memory.surrender_focus(id);
                }
            });
            ctx.request_repaint();
        }
        self.file_dialog_was_open = open;
    }

    /// Applies a path picked by either selector to the pending
    /// [`FileDialogTarget`]. `ctx` is absent for the native chooser, which runs
    /// outside a shell frame; a restart it triggers is deferred to the next
    /// [`Self::poll_file_dialog`].
    fn apply_picked_path(&mut self, path: PathBuf, ctx: Option<&egui::Context>) {
        match self.file_dialog_target.take() {
            Some(FileDialogTarget::OpenOsm) => {
                self.shell.path_input = path.display().to_string();
                match self.open_any_file(&path) {
                    Ok(_) => self.shell.open_dialog = false,
                    Err(error) => self.shell.set_status(self.shell.tf("Could not open {0}: {1}", &[&path.display(), &error])),
                }
            }
            Some(FileDialogTarget::SaveOsm) => {
                match self.save_as(&path) {
                    Ok(()) => {
                        if std::mem::take(&mut self.shell.restart_after_save) {
                            match ctx {
                                Some(ctx) => self.restart_now(ctx),
                                None => self.shell.restart_pending = true,
                            }
                        }
                    }
                    Err(error) => {
                        self.shell.restart_after_save = false;
                        self.shell.set_status(error);
                    }
                }
            }
            Some(FileDialogTarget::ImportGpx) => {
                self.import_gpx_path(&path);
            }
            Some(FileDialogTarget::ImportPreset) => {
                if let Err(error) = self.load_preset_file(&path) {
                    self.shell.preferences.error = Some(error);
                    self.shell.preferences.message = None;
                }
            }
            Some(FileDialogTarget::StyleFile) => {
                self.shell.style_path_input = path.display().to_string();
                self.shell.style_error = None;
            }
            Some(FileDialogTarget::SessionFile) => {
                self.session.path_input = path.display().to_string();
                self.session.error = None;
            }
            Some(FileDialogTarget::MediaFile) => {
                self.media.path_input = path.display().to_string();
            }
            Some(FileDialogTarget::SaveLayer(index)) => {
                if let Some(row) = self.shell.save_layers.get_mut(index) {
                    row.path = path.display().to_string();
                }
                self.shell.save_layers_error = None;
            }
            Some(FileDialogTarget::SaveDataLayer(index)) => {
                if let Err(error) = self.save_data_layer_to(index, &path) {
                    self.shell.set_status(error);
                }
            }
            Some(FileDialogTarget::SaveGpxLayer(index)) => {
                match self.layers.save_gpx_layer_to(index, &path) {
                    Ok(()) => self
                        .shell
                        .set_status(self.shell.tf("Saved {0}", &[&path.display()])),
                    Err(error) => self.shell.set_status(error),
                }
            }
            Some(FileDialogTarget::ExportGpx) => {
                self.gpx_export.path = path.display().to_string();
                self.gpx_export.error = None;
            }
            Some(FileDialogTarget::ExportRelationGpx(id)) => {
                if let Err(error) = self.export_relation_gpx(id, &path) {
                    self.shell.set_status(error);
                }
            }
            Some(FileDialogTarget::ExportSearch) => {
                if let Err(error) = self.export_search_results(&path) {
                    self.shell.set_status(error);
                }
            }
            None => {}
        }
    }

    /// Writes the document to its source file through the core XML writer.
    pub fn save(&mut self) -> Result<(), String> {
        let Some(path) = self.source.clone() else {
            self.pick_save_file();
            self.shell.set_status(self.shell.t("Choose where to save the OSM file"));
            return Ok(());
        };
        self.save_as(&path)
    }

    /// Writes the document to `path` and makes it the new source.
    pub fn save_as(&mut self, path: &Path) -> Result<(), String> {
        write_osm_file(path, &self.editor.data).map_err(|error| {
            let message = format!("Could not save {}: {error}", path.display());
            self.shell.set_status(message.clone());
            message
        })?;
        self.set_source(path);
        self.dirty = false;
        self.shell.save_dialog = false;
        self.cleanup_autosave_if_clean();
        self.shell.set_status(self.shell.tf("Saved {0}", &[&path.display()]));
        Ok(())
    }

    /// Edit → Purge (Ctrl+Alt+P): removes deleted primitives for good as one
    /// undoable command, JOSM's `PurgeAction`.
    pub fn purge_deleted(&mut self) {
        match self.editor.purge() {
            Ok(0) => self.shell.set_status(self.shell.t("Nothing to purge")),
            Ok(count) => {
                self.dirty = true;
                self.invalidate_caches();
                self.shell.set_status(self.shell.tf("Purged {0} deleted object(s)", &[&count]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Selects a primitive if it exists; returns whether it did.
    pub fn select_primitive(&mut self, primitive: PrimitiveRef) -> bool {
        if !osm::is_live(&self.editor.data, primitive) {
            return false;
        }
        self.click_cycle.reset();
        self.shell.selection.set(primitive);
        self.ensure_tags();
        self.shell.set_status(self.shell.tf("Selected {0}", &[&primitive.label()]));
        true
    }

    /// Adds a primitive to the selection (shift-click); returns whether it exists.
    pub fn add_to_selection(&mut self, primitive: PrimitiveRef) -> bool {
        if !osm::is_live(&self.editor.data, primitive) {
            return false;
        }
        self.click_cycle.reset();
        self.shell.selection.click(Some(primitive), true);
        self.ensure_tags();
        self.shell.set_status(self.shell.tf("Toggled {0}", &[&primitive.label()]));
        true
    }

    pub fn clear_selection(&mut self) {
        self.click_cycle.reset();
        self.shell.selection.clear();
        self.reload_tags();
        self.shell.set_status(self.shell.t("Selection cleared"));
    }

    /// Selects every live primitive (JOSM `SelectAllAction`, Ctrl+A).
    pub fn select_all(&mut self) {
        self.click_cycle.reset();
        self.shell.selection.select_all(&self.editor.data);
        self.ensure_tags();
        let count = self.shell.selection.len();
        self.shell.set_status(self.shell.tf("Selected all {0} primitive(s)", &[&count]));
    }

    /// Selects exactly the live primitives that were not selected (JOSM
    /// `InvertSelectionAction`).
    pub fn invert_selection(&mut self) {
        self.click_cycle.reset();
        self.shell.selection.invert(&self.editor.data);
        self.ensure_tags();
        let count = self.shell.selection.len();
        self.shell.set_status(self.shell.tf("Inverted selection: {0} primitive(s) selected", &[&count]));
    }

    /// Selects the way nodes and relation members shared by the whole
    /// selection (JOSM `SelectSharedChildObjectsAction`).
    pub fn select_shared_child_objects(&mut self) {
        self.click_cycle.reset();
        let before = self.shell.selection.len();
        self.shell
            .selection
            .select_shared_children(&self.editor.data);
        let count = self.shell.selection.len();
        self.ensure_tags();
        if count == 0 {
            self.shell.set_status(self.shell.t("The selection shares no child objects"));
        } else {
            self.shell.set_status(self.shell.tf("Selected {0} shared child object(s) (from {1} selected)", &[&count, &before]));
        }
    }

    /// Selects the smallest closed way or multipolygon containing a point
    /// (JOSM `SelectByInternalPointAction`, double-click in the Select tool).
    /// Shift adds the smallest area; Ctrl removes every surrounding area.
    pub fn select_by_internal_point(
        &mut self,
        lat: f64,
        lon: f64,
        add: bool,
        remove: bool,
    ) {
        self.click_cycle.reset();
        let surrounding = self
            .map
            .surrounding_objects(&self.editor.data, lat, lon);
        if surrounding.is_empty() {
            self.shell.set_status(self.shell.t("No closed way or multipolygon contains this point"));
            return;
        }
        if remove {
            let before = self.shell.selection.len();
            for primitive in &surrounding {
                self.shell.selection.remove(*primitive);
            }
            let removed = before.saturating_sub(self.shell.selection.len());
            self.ensure_tags();
            self.shell.set_status(self.shell.tf("Removed {0} surrounding area(s) from the selection", &[&removed]));
            return;
        }
        let smallest = surrounding[0];
        if add {
            let contains = self.shell.selection.contains(smallest);
            if !contains {
                let mut items = self.shell.selection.items().to_vec();
                items.push(smallest);
                self.shell.selection.set_many(items);
            }
            self.ensure_tags();
            self.shell.set_status(self.shell.tf("Added {0} by internal point", &[&smallest.label()]));
        } else {
            self.shell.selection.set(smallest);
            self.ensure_tags();
            self.shell.set_status(self.shell.tf("Selected {0} by internal point", &[&smallest.label()]));
        }
    }

    /// Applies [`select_by_internal_point`](Self::select_by_internal_point) to
    /// a screen position.
    pub fn select_by_internal_point_at(
        &mut self,
        rect: egui::Rect,
        pos: egui::Pos2,
        add: bool,
        remove: bool,
    ) {
        let (lat, lon) = self.map.lat_lon_at(rect, pos);
        self.select_by_internal_point(lat, lon, add, remove);
    }

    /// Extends the selected ways along unambiguous continuations (JOSM
    /// `SelectNonBranchingWaySequencesAction`, Shift+W). A selection command,
    /// so it does not add an undo entry.
    pub fn extend_non_branching_way_sequences(&mut self) {
        let before = self.shell.selection.len();
        self.shell
            .selection
            .extend_non_branching_way_sequences(&self.editor.data);
        let added = self.shell.selection.len().saturating_sub(before);
        self.ensure_tags();
        if added == 0 {
            self.shell.set_status(self.shell.t("No non-branching way to add to the selection"));
        } else {
            self.shell.set_status(self.shell.tf("Added {0} way(s) to the non-branching sequence", &[&added]));
        }
    }

    // ------------------------------------------------------------------
    // Search
    // ------------------------------------------------------------------

    /// Opens the JOSM-style search dialog (Ctrl+F).
    pub fn open_search(&mut self) {
        self.shell.search_dialog = true;
        self.refresh_search();
        self.shell.set_status(self.shell.t("Search with JOSM syntax, e.g. highway=residential type:way"));
    }

    /// Re-runs the current query against the data set and the selection.
    pub fn refresh_search(&mut self) {
        if self.shell.search_query.trim().is_empty() {
            self.shell.search_results.clear();
            self.shell.search_error = None;
            self.shell.search_error_position = None;
            return;
        }
        let selected = self.shell.selection.items().to_vec();
        let view = self
            .last_map_rect
            .map(|rect| self.map.viewport_bounds(rect));
        let context = crate::search::SearchContext {
            selected: &selected,
            view,
            downloaded: self.editor.data.bounds,
        };
        match crate::search::SearchQuery::parse(&self.shell.search_query) {
            Ok(query) => {
                self.shell.search_results = query.select(&self.editor.data, &context);
                self.shell.search_error = None;
                self.shell.search_error_position = None;
            }
            Err(error) => {
                self.shell.search_results.clear();
                self.shell.search_error = Some(error.to_string());
                self.shell.search_error_position = Some(error.position);
            }
        }
    }

    /// Applies the search results to the selection (JOSM's SearchDialog
    /// "Select" / "Add to selection" buttons).
    pub fn select_search_results(&mut self, additive: bool) {
        let results = self.shell.search_results.clone();
        if results.is_empty() {
            self.shell.set_status(self.shell.t("The search found nothing"));
            return;
        }
        let count = results.len();
        if additive {
            for primitive in results {
                self.shell.selection.click(Some(primitive), true);
            }
        } else {
            self.shell.selection.set_many(results);
        }
        self.ensure_tags();
        let action = self.shell.t(if additive { "Added" } else { "Selected" });
        self.shell.set_status(self.shell.tf(
            "{0} {1} search result(s)",
            &[&action, &count],
        ));
    }

    /// Takes the search results out of the selection (JOSM's SearchDialog
    /// "Remove from selection").
    pub fn remove_search_results(&mut self) {
        let results = self.shell.search_results.clone();
        if results.is_empty() {
            self.shell.set_status(self.shell.t("The search found nothing"));
            return;
        }
        let count = results.len();
        for primitive in results {
            self.shell.selection.remove(primitive);
        }
        self.ensure_tags();
        self.shell.set_status(self.shell.tf(
            "Removed {0} search result(s) from the selection",
            &[&count],
        ));
    }

    /// Frames the search results on the map.
    pub fn zoom_to_search_results(&mut self) {
        let results = self.shell.search_results.clone();
        self.fit_primitives(&results);
    }

    /// The result ids as `node/1` lines, for the clipboard.
    pub fn search_ids_text(&self) -> Option<String> {
        if self.shell.search_results.is_empty() {
            return None;
        }
        Some(
            self.shell
                .search_results
                .iter()
                .map(|primitive| format!("{}/{}", primitive.kind(), primitive.id()))
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    /// Copies the result ids to the system clipboard.
    pub fn copy_search_ids(&mut self, ctx: &egui::Context) {
        match self.search_ids_text() {
            Some(text) => {
                let count = self.shell.search_results.len();
                ctx.copy_text(text);
                self.shell
                    .set_status(self.shell.tf("Copied {0} id(s)", &[&count]));
            }
            None => self.shell.set_status(self.shell.t("The search found nothing")),
        }
    }

    /// Opens the save selector for the search result list.
    pub fn pick_search_export_file(&mut self) {
        self.prepare_file_dialog(FileDialogTarget::ExportSearch);
        self.file_dialog.save_file();
    }

    /// Writes the search results as a tab-separated `type id name` table.
    pub fn export_search_results(&mut self, path: &Path) -> Result<(), String> {
        if self.shell.search_results.is_empty() {
            return Err(self.shell.t("The search found nothing").to_owned());
        }
        let mut text = String::from("type\tid\tname\n");
        for primitive in &self.shell.search_results {
            let name = osm::tags_of(&self.editor.data, *primitive)
                .and_then(|tags| tags.get("name"))
                .unwrap_or("")
                .replace(['\t', '\n', '\r'], " ");
            text.push_str(&format!("{}\t{}\t{name}\n", primitive.kind(), primitive.id()));
        }
        std::fs::write(path, text).map_err(|error| {
            self.shell
                .tf("Could not write {0}: {1}", &[&path.display(), &error])
        })?;
        let count = self.shell.search_results.len();
        self.shell.set_status(self.shell.tf(
            "Exported {0} search result(s) to {1}",
            &[&count, &path.display()],
        ));
        Ok(())
    }

    /// Remembers the current expression in the small search history, newest
    /// first, without duplicates. Called when the user runs the search (Enter
    /// or an action button), not on every keystroke.
    pub fn remember_search(&mut self) {
        let query = self.shell.search_query.trim().to_owned();
        if query.is_empty() || self.shell.search_error.is_some() {
            return;
        }
        self.shell.search_history.retain(|entry| entry != &query);
        self.shell.search_history.insert(0, query);
        self.shell.search_history.truncate(10);
    }

    /// Puts one remembered expression back into the input and re-runs it.
    pub fn apply_search_history(&mut self, index: usize) {
        let Some(query) = self.shell.search_history.get(index).cloned() else {
            return;
        };
        self.shell.search_query = query;
        self.refresh_search();
    }

    pub fn clear_search_history(&mut self) {
        self.shell.search_history.clear();
    }

    // ------------------------------------------------------------------
    // Relations
    // ------------------------------------------------------------------

    /// Opens the relation list window.
    pub fn open_relation_list(&mut self) {
        self.shell.relation_list = true;
        self.shell.set_status(self.shell.t("Relations - edit one or create a relation from the selection"));
    }


    /// Opens the relation editor on one relation (JOSM `GenericRelationEditor`).
    pub fn open_relation_editor(&mut self, id: i64) {
        let Some(relation) = self
            .editor
            .data
            .relation(id)
            .filter(|relation| !relation.deleted)
            .cloned()
        else {
            self.shell.set_status(self.shell.tf("Relation {0} is not in the data", &[&id]));
            return;
        };
        self.shell.selection.set(PrimitiveRef::Relation(id));
        self.shell.relation_editor.open(id, &relation);
        self.relations_panel.target = Some(id);
        self.remember_recent_relation(id);
        self.reload_tags();
        self.shell.set_status(self.shell.tf("Editing relation {0}", &[&id]));
    }

    /// Puts a relation first in the recent-relations list (newest first,
    /// bounded like JOSM's editor list).
    pub fn remember_recent_relation(&mut self, id: i64) {
        self.shell.recent_relations.retain(|recent| *recent != id);
        self.shell.recent_relations.insert(0, id);
        self.shell.recent_relations.truncate(10);
    }

    /// Deletes one relation and detaches it from parent relations (JOSM's
    /// `DeleteRelationsAction`), as one undoable command.
    pub fn delete_relation(&mut self, id: i64) {
        if !self
            .editor
            .data
            .relation(id)
            .is_some_and(|relation| !relation.deleted)
        {
            self.shell.set_status(self.shell.tf("Relation {0} is not in the data", &[&id]));
            return;
        }
        match self.editor.delete_detaching(
            &[rosm_core::editor::Primitive::Relation(id)],
            false,
        ) {
            Ok(report) => {
                self.dirty = true;
                self.invalidate_caches();
                self.shell.selection.retain_existing(&self.editor.data);
                if self.shell.relation_editor.target == Some(id) {
                    self.shell.relation_editor.close();
                }
                self.shell.recent_relations.retain(|recent| *recent != id);
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Deleted relation {0} ({1} primitive(s) removed)", &[&id, &report.deleted.len()]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Copies a relation's tags and members into a new relation and opens it
    /// (JOSM's `DuplicateRelationAction`), as one undoable command.
    pub fn duplicate_relation(&mut self, id: i64) {
        let Some(relation) = self
            .editor
            .data
            .relation(id)
            .filter(|relation| !relation.deleted)
            .cloned()
        else {
            self.shell.set_status(self.shell.tf("Relation {0} is not in the data", &[&id]));
            return;
        };
        match self
            .editor
            .add_relation(&relation.members, &relation.tags)
        {
            Ok(new_id) => {
                self.dirty = true;
                self.invalidate_caches();
                self.open_relation_editor(new_id);
                self.shell.set_status(self.shell.tf("Duplicated relation {0} as {1}", &[&id, &new_id]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Creates a relation from the selected primitives and opens it.
    ///
    /// The type is suggested from the selection like JOSM's relation preset
    /// picker: closed ways make a multipoint polygon, nodes and ways a route,
    /// anything else a collection. Member roles come from the matching
    /// relation preset, with multipolygon rings starting as outer.
    pub fn create_relation_from_selection(&mut self) {
        self.create_relation_with_selection("");
    }

    /// Creates a relation from the selection, giving every member `role` when
    /// it is not empty (the role draft of the panel's new-relation dialog),
    /// and opens the editor on it.
    pub fn create_relation_with_selection(&mut self, role: &str) {
        let selection = self.shell.selection.items().to_vec();
        if selection.is_empty() {
            self.shell.set_status(self.shell.t("Select the primitives to put in the relation first"));
            return;
        }
        let mut members = self.suggest_relation_members(&selection);
        if !role.is_empty() {
            for member in &mut members {
                member.role = role.to_owned();
            }
        }
        let mut tags = rosm_core::model::Tags::new();
        tags.put("type", suggested_relation_type(&self.editor.data, &selection));
        match self.editor.add_relation(&members, &tags) {
            Ok(id) => {
                self.dirty = true;
                let relation = self
                    .editor
                    .data
                    .relation(id)
                    .cloned()
                    .expect("the relation was just added");
                self.shell.selection.set(PrimitiveRef::Relation(id));
                self.shell.relation_editor.open(id, &relation);
                self.relations_panel.target = Some(id);
                self.remember_recent_relation(id);
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Created relation {0} ({1}) with {2} member(s)", &[&id, &relation.tags.get("type").unwrap_or("collection"), &members.len()]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Creates an empty relation and opens the editor (the panel's "New
    /// relation" without a selection).
    pub fn create_empty_relation(&mut self) {
        match self.editor.add_relation(&[], &rosm_core::model::Tags::new()) {
            Ok(id) => {
                self.dirty = true;
                let relation = self
                    .editor
                    .data
                    .relation(id)
                    .cloned()
                    .expect("the relation was just added");
                self.shell.selection.set(PrimitiveRef::Relation(id));
                self.shell.relation_editor.open(id, &relation);
                self.relations_panel.target = Some(id);
                self.remember_recent_relation(id);
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Created empty relation {0}", &[&id]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// The members of a new relation from `selection`, with the roles the
    /// relation preset for its suggested type expects.
    fn suggest_relation_members(
        &self,
        selection: &[PrimitiveRef],
    ) -> Vec<rosm_core::model::Member> {
        let kind = suggested_relation_type(&self.editor.data, selection);
        let mut tags = rosm_core::model::Tags::new();
        tags.put("type", kind);
        let mut members = Vec::new();
        for primitive in selection {
            let role = if kind == "multipolygon" {
                if is_closed_way(&self.editor.data, *primitive) {
                    "outer".to_owned()
                } else {
                    String::new()
                }
            } else if kind == "route" {
                self.suggest_member_role(&tags, *primitive)
                    .unwrap_or_default()
            } else {
                String::new()
            };
            members.push(rosm_core::model::Member {
                kind: primitive.kind().to_owned(),
                id: primitive.id(),
                role,
            });
        }
        members
    }

    /// Adds the selected primitives to the edited relation, as one undo step.
    ///
    /// The role field wins for every member; when it is empty the matching
    /// relation preset suggests a role per primitive (JOSM's
    /// `suggestRoleForOsmPrimitive`). Route relations number repeated
    /// suggested roles so two added stops do not carry the same role.
    pub fn add_selection_to_relation(&mut self) {
        let Some(id) = self.shell.relation_editor.target else {
            self.shell.set_status(self.shell.t("Open a relation first"));
            return;
        };
        let typed_role = self.shell.relation_editor.new_role.clone();
        self.add_selection_to_relation_id(id, &typed_role);
    }

    /// Adds the selection to `id`, with `typed_role` on every member when it
    /// is not empty and the preset-suggested role otherwise. One undo step.
    pub fn add_selection_to_relation_id(&mut self, id: i64, typed_role: &str) -> bool {
        let relation_tags = match self
            .editor
            .data
            .relation(id)
            .filter(|relation| !relation.deleted)
        {
            Some(relation) => relation.tags.clone(),
            None => {
                self.shell.set_status(self.shell.tf("Relation {0} is not in the data", &[&id]));
                return false;
            }
        };
        let mut members = Vec::new();
        for primitive in self.shell.selection.items().to_vec() {
            // A relation must not contain itself.
            if primitive == PrimitiveRef::Relation(id) {
                continue;
            }
            let mut role = typed_role.to_owned();
            if role.is_empty()
                && let Some(suggested) = self.suggest_member_role(&relation_tags, primitive)
            {
                role = suggested;
            }
            members.push(rosm_core::model::Member {
                kind: primitive.kind().to_owned(),
                id: primitive.id(),
                role,
            });
        }
        if members.is_empty() {
            self.shell.set_status(self.shell.t("Select primitives (other than the relation) to add"));
            return false;
        }
        // Number repeated roles of suggested route members; a role the user
        // typed is used verbatim for every member.
        if typed_role.is_empty() && is_route_relation(&relation_tags) {
            let existing = self
                .editor
                .data
                .relation(id)
                .map(|relation| relation.members.clone())
                .unwrap_or_default();
            crate::relations::number_route_roles(&existing, &mut members);
        }
        let count = members.len();
        let roles: Vec<String> = members.iter().map(|member| member.role.clone()).collect();
        match self.editor.add_relation_members(id, &members, None) {
            Ok(()) => {
                self.dirty = true;
                if self.shell.relation_editor.target == Some(id) {
                    let total = self
                        .editor
                        .data
                        .relation(id)
                        .map(|relation| relation.members.len())
                        .unwrap_or(count);
                    self.shell.relation_editor.after_add_many(total - count, &roles);
                    if let Some(relation) = self.editor.data.relation(id) {
                        self.shell.relation_editor.sync(relation);
                    }
                }
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Added {0} member(s) to relation {1}", &[&count, &id]));
                true
            }
            Err(error) => {
                self.shell.set_status(error.to_string());
                false
            }
        }
    }

    /// Removes every membership of the selected primitives from relation
    /// `id`, as one undo step. Only the relation members change; the selected
    /// primitives stay in the data set. Returns the removed count.
    #[cfg(test)]
    pub fn remove_selection_from_relation(&mut self, id: i64) -> usize {
        self.remove_selection_memberships(id, None)
    }

    /// Removes the selected primitives' memberships from relation `id`,
    /// restricted to `role` when given (the panel's role-aware remove), as one
    /// undo step. Returns the removed count.
    pub fn remove_selection_memberships(&mut self, id: i64, role: Option<&str>) -> usize {
        let selection = self.shell.selection.items().to_vec();
        let Some(relation) = self
            .editor
            .data
            .relation(id)
            .filter(|relation| !relation.deleted)
        else {
            self.shell.set_status(self.shell.tf("Relation {0} is not in the data", &[&id]));
            return 0;
        };
        let indices: Vec<usize> = relation
            .members
            .iter()
            .enumerate()
            .filter(|(_, member)| {
                let primitive = match member.kind.as_str() {
                    "way" => PrimitiveRef::Way(member.id),
                    "relation" => PrimitiveRef::Relation(member.id),
                    _ => PrimitiveRef::Node(member.id),
                };
                selection.contains(&primitive)
                    && role.is_none_or(|role| member.role == role)
            })
            .map(|(index, _)| index)
            .collect();
        if indices.is_empty() {
            self.shell.set_status(self.shell.tf(
                "The selection is not a member of relation {0}",
                &[&id],
            ));
            return 0;
        }
        match self.editor.remove_relation_members(id, &indices) {
            Ok(()) => {
                self.dirty = true;
                if self.shell.relation_editor.target == Some(id) {
                    self.shell.relation_editor.after_remove(&indices);
                    if let Some(relation) = self.editor.data.relation(id) {
                        self.shell.relation_editor.sync(relation);
                    }
                }
                self.reload_tags();
                self.shell.set_status(self.shell.tf(
                    "Removed {0} membership(s) from relation {1}; the objects stay",
                    &[&indices.len(), &id],
                ));
                indices.len()
            }
            Err(error) => {
                self.shell.set_status(error.to_string());
                0
            }
        }
    }

    /// The role the matching relation presets suggest for one primitive: the
    /// first role whose member expression matches it and whose types accept
    /// it (JOSM `TaggingPreset#suggestRoleForOsmPrimitive`).
    fn suggest_member_role(
        &self,
        relation_tags: &rosm_core::model::Tags,
        primitive: PrimitiveRef,
    ) -> Option<String> {
        for role in self.presets.relation_roles(relation_tags) {
            if !role.types.is_empty()
                && !role
                    .types
                    .iter()
                    .any(|kind| preset_kind_accepts(*kind, primitive, &self.editor.data))
            {
                continue;
            }
            let Some(expression) = &role.member_expression else {
                continue;
            };
            let Ok(query) = rosm_core::search::SearchQuery::parse(expression) else {
                continue;
            };
            if query.matches(&self.editor.data, primitive.into(), &[]) {
                return Some(role.key.clone());
            }
        }
        None
    }

    /// Adds the member typed into the editor's by-id field, even when the
    /// primitive is not downloaded (JOSM's add-member-by-id). One undo step.
    pub fn add_relation_member_by_id(&mut self) {
        let Some(id) = self.shell.relation_editor.target else {
            self.shell.set_status(self.shell.t("Open a relation first"));
            return;
        };
        let input = self.shell.relation_editor.add_id.clone();
        let (kind, member_id) = match crate::relations::parse_member_reference(&input) {
            Ok(parsed) => parsed,
            Err(error) => {
                self.shell.set_status(error);
                return;
            }
        };
        if kind == "relation" && member_id == id {
            self.shell.set_status(self.shell.t("A relation cannot contain itself"));
            return;
        }
        let role = self.shell.relation_editor.new_role.clone();
        let member = rosm_core::model::Member {
            kind: kind.clone(),
            id: member_id,
            role: role.clone(),
        };
        let primitive = match kind.as_str() {
            "node" => PrimitiveRef::Node(member_id),
            "way" => PrimitiveRef::Way(member_id),
            _ => PrimitiveRef::Relation(member_id),
        };
        let present = crate::osm::is_live(&self.editor.data, primitive);
        match self.editor.add_relation_member_refs(id, &[member], None) {
            Ok(()) => {
                self.dirty = true;
                let total = self
                    .editor
                    .data
                    .relation(id)
                    .map(|relation| relation.members.len())
                    .unwrap_or(1);
                self.shell.relation_editor.after_add(total - 1, 1, &role);
                if let Some(relation) = self.editor.data.relation(id) {
                    self.shell.relation_editor.sync(relation);
                }
                self.shell.relation_editor.add_id.clear();
                self.reload_tags();
                let suffix = if present {
                    ""
                } else {
                    self.shell.t(" (not downloaded yet)")
                };
                self.shell.set_status(self.shell.tf(
                    "Added {0} {1} to relation {2}{3}",
                    &[&kind, &member_id, &id, &suffix],
                ));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Removes member rows from the edited relation.
    pub fn remove_relation_members(&mut self, indices: &[usize]) {
        let Some(id) = self.shell.relation_editor.target else {
            self.shell.set_status(self.shell.t("Open a relation first"));
            return;
        };
        if indices.is_empty() {
            self.shell.set_status(self.shell.t("Tick the member rows to remove"));
            return;
        }
        match self.editor.remove_relation_members(id, indices) {
            Ok(()) => {
                self.dirty = true;
                self.shell.relation_editor.after_remove(indices);
                if let Some(relation) = self.editor.data.relation(id) {
                    self.shell.relation_editor.sync(relation);
                }
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Removed {0} member(s) from relation {1}", &[&indices.len(), &id]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Moves one member row up or down in the edited relation.
    pub fn move_relation_member(&mut self, from: usize, to: usize) {
        let Some(id) = self.shell.relation_editor.target else {
            self.shell.set_status(self.shell.t("Open a relation first"));
            return;
        };
        match self.editor.move_relation_member(id, from, to) {
            Ok(()) => {
                self.dirty = true;
                self.shell.relation_editor.after_move(from, to);
                self.shell.set_status(self.shell.tf("Moved member {0} to position {1}", &[&(from + 1), &(to + 1)]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Commits one member role.
    pub fn set_relation_member_role(&mut self, index: usize, role: &str) {
        let Some(id) = self.shell.relation_editor.target else {
            self.shell.set_status(self.shell.t("Open a relation first"));
            return;
        };
        match self.editor.set_relation_member_role(id, index, role) {
            Ok(()) => {
                self.dirty = true;
                if let Some(relation) = self.editor.data.relation(id) {
                    self.shell.relation_editor.sync(relation);
                }
                self.shell.set_status(self.shell.tf("Member {0} role is now '{1}'", &[&(index + 1), &role]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Changes one member's type, keeping its id, role and position.
    pub fn set_relation_member_type(&mut self, index: usize, kind: &str) {
        let Some(id) = self.shell.relation_editor.target else {
            self.shell.set_status(self.shell.t("Open a relation first"));
            return;
        };
        match self.editor.set_relation_member_type(id, index, kind) {
            Ok(()) => {
                self.dirty = true;
                if let Some(relation) = self.editor.data.relation(id) {
                    self.shell.relation_editor.sync(relation);
                }
                self.shell.set_status(self.shell.tf("Member {0} is now a {1}", &[&(index + 1), &kind]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Sorts the edited relation's members by type, id and role as one undo
    /// step (JOSM's sort members).
    pub fn sort_relation_members(&mut self) {
        self.order_relation_members(crate::relations::MemberOrder::TypeIdRole);
    }

    /// Reorders the edited relation's members with one of the editor's
    /// orderings, as one undo step.
    pub fn order_relation_members(&mut self, ordering: crate::relations::MemberOrder) {
        let Some(id) = self.shell.relation_editor.target else {
            self.shell.set_status(self.shell.t("Open a relation first"));
            return;
        };
        let Some(relation) = self.editor.data.relation(id) else {
            self.shell.set_status(self.shell.tf("Relation {0} is not in the data", &[&id]));
            return;
        };
        let order = crate::relations::member_order(&relation.members, ordering);
        if order.iter().copied().eq(0..order.len()) {
            self.shell.set_status(self.shell.t("The members are already in that order"));
            return;
        }
        match self.editor.reorder_relation_members(id, &order) {
            Ok(()) => {
                self.dirty = true;
                if let Some(relation) = self.editor.data.relation(id) {
                    self.shell.relation_editor.reset(relation);
                }
                self.shell.set_status(self.shell.tf("Reordered {0} members of relation {1} ({2})", &[&order.len(), &id, &ordering.label()]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Sorts the edited relation's members by way connectivity, JOSM's
    /// relation sorter: members sharing nodes become one chain and members
    /// that cannot be sorted keep their order at the end.
    pub fn sort_route_members(&mut self) {
        let Some(id) = self.shell.relation_editor.target else {
            self.shell.set_status(self.shell.t("Open a relation first"));
            return;
        };
        let Some(relation) = self.editor.data.relation(id) else {
            self.shell.set_status(self.shell.tf("Relation {0} is not in the data", &[&id]));
            return;
        };
        let order = crate::route::connected_member_order(&self.editor.data, &relation.members);
        if order.iter().copied().eq(0..order.len()) {
            self.shell.set_status(self.shell.t("The members are already in that order"));
            return;
        }
        match self.editor.reorder_relation_members(id, &order) {
            Ok(()) => {
                self.dirty = true;
                if let Some(relation) = self.editor.data.relation(id) {
                    self.shell.relation_editor.reset(relation);
                }
                self.shell.set_status(self.shell.tf(
                    "Reordered {0} members of relation {1} ({2})",
                    &[&order.len(), &id, &self.shell.t("by connectivity")],
                ));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    // ------------------------------------------------------------------
    // Presets
    // ------------------------------------------------------------------

    /// Opens the preset search window (F3), JOSM's `TaggingPresetSearchAction`.
    pub fn open_presets(&mut self) {
        self.ensure_presets();
        self.shell.presets_dialog = true;
        self.shell.preset_select_objects = false;
        self.shell.set_status(self.shell.t("Search a preset and click it to tag the selection"));
    }

    /// Applies a preset to every selected primitive, one command each.
    #[cfg(test)]
    pub fn apply_preset(&mut self, preset: rosm_core::Preset) {
        let tags = preset.tag_map();
        let items: Vec<rosm_core::Primitive> = self
            .shell
            .selection
            .items()
            .iter()
            .map(|primitive| (*primitive).into())
            .collect();
        if items.is_empty() {
            self.shell.set_status(self.shell.t("Select the primitive(s) to tag with the preset"));
            return;
        }
        let mut applied = 0;
        let mut error = None;
        for primitive in items {
            match self.editor.set_tags(primitive, &tags) {
                Ok(()) => applied += 1,
                Err(err) => error = Some(err.to_string()),
            }
        }
        if applied > 0 {
            self.dirty = true;
            self.reload_tags();
            for (key, value) in preset.tags {
                self.tag_suggestions.record(key, value);
            }
            self.remember_ui_settings();
        }
        match error {
            Some(error) => self.shell.set_status(error),
            None => self.shell.set_status(self.shell.tf("Applied preset {0} to {1} primitive(s)", &[&preset.name, &applied])),
        }
    }

    /// Loads the full vendored catalogue plus the installed preset XML files
    /// (see `rosm_core::preset::xml::installed_preset_paths`) on first use.
    pub fn ensure_presets(&mut self) {
        if self.presets_full {
            return;
        }
        self.presets = rosm_core::preset::PresetCatalog::load_installed();
        self.presets_full = true;
    }

    /// Loads preset XML files from the installed locations.
    pub fn load_installed_presets(&mut self) {
        self.ensure_presets();
    }

    /// Rebuilds the catalog from the embedded catalogue and the installed
    /// files, dropping presets from files that were removed.
    pub fn reload_installed_presets(&mut self) {
        self.presets = rosm_core::preset::PresetCatalog::load_installed();
        self.presets_full = true;
    }

    /// Adds one preset XML file (or directory) to the catalog.
    pub fn load_preset_file(&mut self, path: &Path) -> Result<usize, String> {
        let added = self.presets.add_path(path);
        if added == 0 {
            return Err(format!("No presets found in {}", path.display()));
        }
        self.shell.preferences.message =
            Some(format!("Added {added} preset(s) from {}", path.display()));
        self.shell.preferences.error = None;
        Ok(added)
    }

    /// Opens the file selector for a preset XML file.
    pub fn pick_preset_file(&mut self) {
        self.prepare_file_dialog(FileDialogTarget::ImportPreset);
        self.file_dialog.pick_file();
    }

    /// Applies one JOSM-XML preset, including the values entered in its form,
    /// to every selected primitive as one undoable command each.
    pub fn apply_preset_item(
        &mut self,
        item: &rosm_core::preset::PresetItem,
        values: &std::collections::HashMap<String, String>,
    ) {
        let entries: Vec<(String, String)> = values
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        self.apply_preset_changes(item, &entries);
    }

    /// Applies an open preset form: only the fields the user changed are
    /// written, so a mixed value left untouched keeps each primitive's own
    /// value (JOSM's `addCommands` compares with `originalValue`).
    pub fn apply_preset_form(&mut self, form: &crate::ui::presets::PresetForm) {
        let mut fields = Vec::new();
        for field in &form.item.fields {
            field.keyed_fields(&mut fields);
        }
        let mut entries = Vec::new();
        for field in &fields {
            if let Some(value) = form.values.get(&field.key)
                && field.value_changed(value)
            {
                entries.push((field.key.clone(), field.normalize_value(&value.value)));
            }
        }
        // JOSM remembers the shown value of every text field, changed or not.
        for field in &fields {
            if (field.use_last_as_default.is_use() || !field.auto_increment.is_empty())
                && let Some(value) = form.values.get(&field.key)
                && value.value != rosm_core::preset::xml::DIFFERENT_VALUE
            {
                self.preset_last_values
                    .insert(field.key.clone(), value.value.clone());
            }
        }
        self.apply_preset_changes(&form.item, &entries);
    }

    /// The shared apply path: fixed `<key>` tags plus the explicit field
    /// entries, filtered per primitive like `ChangePropertyCommand`.
    fn apply_preset_changes(
        &mut self,
        item: &rosm_core::preset::PresetItem,
        entries: &[(String, String)],
    ) {
        let selected: Vec<crate::osm::PrimitiveRef> = self
            .shell
            .selection
            .items()
            .iter()
            .copied()
            .filter(|primitive| {
                item.matches_kind(preset_kind_of(&self.editor.data, *primitive))
            })
            .collect();
        let items: Vec<rosm_core::Primitive> = selected
            .iter()
            .map(|primitive| (*primitive).into())
            .collect();
        if items.is_empty() {
            if self.shell.selection.items().is_empty() {
                self.shell.set_status(self.shell.t("Select the primitive(s) to tag with the preset"));
            } else {
                self.shell.set_status(
                    self.shell
                        .t("The preset does not apply to the selected primitive type(s)"),
                );
            }
            return;
        }
        let mut fields = Vec::new();
        for field in &item.fields {
            field.keyed_fields(&mut fields);
        }
        // JOSM's TaggingPreset.getChangedTags: every fixed <key> and every
        // changed field value, where an empty value is a removal
        // (ChangePropertyCommand with an empty value deletes the key).
        let mut tags = rosm_core::model::Tags::new();
        let mut removals: Vec<String> = Vec::new();
        for (key, value) in &item.fixed_tags {
            if value.is_empty() {
                removals.push(key.clone());
            } else {
                tags.put(key.clone(), value.clone());
            }
        }
        for (key, value) in entries {
            let value = fields
                .iter()
                .find(|field| &field.key == key)
                .map(|field| field.normalize_value(value))
                .unwrap_or_else(|| value.clone());
            if value.is_empty() {
                removals.push(key.clone());
            } else {
                tags.put(key.clone(), value);
            }
        }
        // Only real changes, like ChangePropertyCommand, which filters the
        // objects whose value already equals the target.
        let existing: Vec<&rosm_core::model::Tags> = selected
            .iter()
            .filter_map(|primitive| crate::osm::tags_of(&self.editor.data, *primitive))
            .collect();
        let mut changed = rosm_core::model::Tags::new();
        for (key, value) in tags.iter() {
            if existing
                .iter()
                .any(|tags| tags.get(key) != Some(value))
            {
                changed.put(key, value);
            }
        }
        removals.retain(|key| existing.iter().any(|tags| tags.contains_key(key)));
        let applied = items.len();
        let had_changes = !changed.is_empty() || !removals.is_empty();
        let error = if !had_changes {
            None
        } else {
            self.editor
                .change_tags_many(&items, &changed, &removals)
                .err()
                .map(|err| err.to_string())
        };
        // JOSM remembers these values when the item is applied, whether or
        // not the tag itself changed.
        for (key, value) in entries {
            if let Some(field) = fields.iter().find(|field| &field.key == key)
                && (field.use_last_as_default.is_use() || !field.auto_increment.is_empty())
            {
                self.preset_last_values.insert(key.clone(), value.clone());
            }
        }
        if applied > 0 && error.is_none() && had_changes {
            self.dirty = true;
            self.reload_tags();
            for (key, value) in entries {
                if !value.is_empty() {
                    self.tag_suggestions.record(key, value);
                }
            }
            self.remember_ui_settings();
        }
        match error {
            Some(error) => self.shell.set_status(error),
            None => {
                let name = crate::preset_text::PresetTr::new(self.shell.language).item_name(item);
                self.shell.set_status(self.shell.tf(
                    "Applied preset {0} to {1} primitive(s)",
                    &[&name, &applied],
                ));
            }
        }
    }

    /// "Search for objects by preset…": selects every primitive matching the
    /// preset's type and tags.
    pub fn select_objects_matching_preset(&mut self, item: &rosm_core::preset::PresetItem) {
        let mut found = Vec::new();
        for node in self.editor.data.nodes.values() {
            if node.deleted {
                continue;
            }
            let primitive = crate::osm::PrimitiveRef::Node(node.id);
            if item.matches(&node.tags, preset_kind_of(&self.editor.data, primitive)) {
                found.push(primitive);
            }
        }
        for way in self.editor.data.ways.values() {
            if way.deleted {
                continue;
            }
            let primitive = crate::osm::PrimitiveRef::Way(way.id);
            if item.matches(&way.tags, preset_kind_of(&self.editor.data, primitive)) {
                found.push(primitive);
            }
        }
        for relation in self.editor.data.relations.values() {
            if relation.deleted {
                continue;
            }
            let primitive = crate::osm::PrimitiveRef::Relation(relation.id);
            if item.matches(&relation.tags, preset_kind_of(&self.editor.data, primitive)) {
                found.push(primitive);
            }
        }
        let count = found.len();
        self.shell.selection.set_many(found);
        let name = crate::preset_text::PresetTr::new(self.shell.language).item_name(item);
        self.shell.set_status(self.shell.tf(
            "Selected {0} object(s) matching preset {1}",
            &[&count, &name],
        ));
    }

    fn zoom_snapshot(&self) -> ZoomSnapshot {
        ZoomSnapshot {
            center_lat: self.map.center_lat,
            center_lon: self.map.center_lon,
            zoom: self.map.zoom,
        }
    }

    fn restore_zoom(&mut self, snapshot: ZoomSnapshot) {
        self.map.center_lat = snapshot.center_lat;
        self.map.center_lon = snapshot.center_lon;
        self.map.zoom = snapshot.zoom;
        self.needs_fit = false;
    }

    /// Pushes the viewport before a zoom action, JOSM's zoom undo history.
    fn remember_zoom(&mut self) {
        // A view change moves the objects under the pointer: the next click
        // starts a fresh cycle.
        self.click_cycle.reset();
        self.zoom_undo.push(self.zoom_snapshot());
        if self.zoom_undo.len() > 64 {
            self.zoom_undo.remove(0);
        }
        self.zoom_redo.clear();
    }

    pub fn request_fit(&mut self) {
        self.remember_zoom();
        self.needs_fit = true;
    }

    /// JOSM AutoScale "layer": frame the active data layer.
    pub fn fit_layer(&mut self) {
        if self.data_bounds().is_none() {
            self.shell.set_status(self.shell.t("There is no layer to zoom to"));
            return;
        }
        self.request_fit();
        self.shell.set_status(self.shell.t("Zoomed to the active layer"));
    }

    /// Remembers one downloaded area for the AutoScale "download" mode.
    pub(crate) fn remember_download_source(&mut self, bounds: Bounds) {
        if let Some(layer) = self.data_layers.items.get_mut(self.data_layers.active) {
            // A second download extends the extent: the hatch stays outside
            // the union of all downloaded areas.
            layer.extent.add(rosm_core::model::Bounds {
                min_lat: bounds.min_lat,
                min_lon: bounds.min_lon,
                max_lat: bounds.max_lat,
                max_lon: bounds.max_lon,
            });
        }
        self.download_sources.push(bounds);
        if self.download_sources.len() > 32 {
            self.download_sources.remove(0);
        }
        self.download_source = usize::MAX;
    }

    /// Records a successful download: the layer extent, the AutoScale history
    /// and the last area the download dialog reopens on (persisted).
    pub(crate) fn record_downloaded_area(&mut self, bounds: Bounds) {
        self.remember_download_source(bounds);
        self.services.download.last_bounds = Some(bounds);
        self.remember_ui_settings();
    }

    /// JOSM AutoScale "download": step back through the downloaded areas,
    /// newest first.
    pub fn fit_download(&mut self) {
        if self.download_sources.is_empty() {
            self.shell.set_status(self.shell.t("There is no downloaded area to zoom to"));
            return;
        }
        let len = self.download_sources.len();
        let index = if self.download_source < len {
            self.download_source
        } else {
            len - 1
        };
        let bounds = self.download_sources[index];
        self.download_source = if index > 0 { index - 1 } else { len };
        let Some(rect) = self.last_map_rect else {
            self.shell.set_status(self.shell.t("The map is not visible yet"));
            return;
        };
        self.remember_zoom();
        self.map
            .fit_bounds(rect, bounds.min_lat, bounds.min_lon, bounds.max_lat, bounds.max_lon);
        self.shell.set_status(self.shell.tf("Zoomed to downloaded area {0} of {1}", &[&(index + 1), &len]));
    }

    /// JOSM AutoScale "conflict": frame the first conflicting primitive.
    pub fn fit_conflict(&mut self) {
        let primitives: Vec<PrimitiveRef> = self
            .services
            .conflicts
            .items
            .iter()
            .map(|item| item.primitive)
            .collect();
        if primitives.is_empty() {
            self.shell.set_status(self.shell.t("There is no conflict to zoom to"));
            return;
        }
        self.fit_primitives(&primitives);
    }

    /// JOSM AutoScale "problem": frame the selected validator error.
    pub fn fit_problem(&mut self) {
        let Some(index) = self.validator.selected else {
            self.shell.set_status(self.shell.t("Select a validator problem to zoom to"));
            return;
        };
        let Some(error) = self.validator.errors.get(index) else {
            self.shell.set_status(self.shell.t("Select a validator problem to zoom to"));
            return;
        };
        let primitives: Vec<PrimitiveRef> = error
            .primitives
            .iter()
            .map(|primitive| match primitive {
                rosm_core::validation::Primitive::Node(id) => PrimitiveRef::Node(*id),
                rosm_core::validation::Primitive::Way(id) => PrimitiveRef::Way(*id),
                rosm_core::validation::Primitive::Relation(id) => {
                    PrimitiveRef::Relation(*id)
                }
            })
            .collect();
        if primitives.is_empty() {
            self.shell.set_status(self.shell.t("The validator problem has no primitive to zoom to"));
            return;
        }
        self.fit_primitives(&primitives);
    }

    /// JOSM AutoScale "previous": undo the last zoom action.
    pub fn zoom_previous(&mut self) {
        let Some(previous) = self.zoom_undo.pop() else {
            self.shell.set_status(self.shell.t("No previous zoom to go back to"));
            return;
        };
        let current = self.zoom_snapshot();
        self.zoom_redo.push(current);
        self.restore_zoom(previous);
        self.shell.set_status(self.shell.t("Zoomed to the previous view"));
    }

    /// JOSM AutoScale "next": redo a zoom action.
    pub fn zoom_next(&mut self) {
        let Some(next) = self.zoom_redo.pop() else {
            self.shell.set_status(self.shell.t("No next zoom to go forward to"));
            return;
        };
        let current = self.zoom_snapshot();
        self.zoom_undo.push(current);
        self.restore_zoom(next);
        self.shell.set_status(self.shell.t("Zoomed to the next view"));
    }

    /// Frames the selected primitives, JOSM's AutoScale "selection" mode.
    pub fn fit_selection(&mut self) {
        let selection = self.shell.selection.items().to_vec();
        self.fit_primitives(&selection);
    }

    /// Frames a list of primitives (used by Zoom to selection and the
    /// selection list's per-row Zoom buttons).
    pub fn fit_primitives(&mut self, primitives: &[PrimitiveRef]) {
        let Some(rect) = self.last_map_rect else {
            self.shell.set_status(self.shell.t("The map is not visible yet"));
            return;
        };
        let Some((min_lat, min_lon, max_lat, max_lon)) =
            osm::selection_bounds(&self.editor.data, primitives)
        else {
            self.shell.set_status(self.shell.t("Select something to zoom to"));
            return;
        };
        self.remember_zoom();
        self.map
            .fit_bounds(rect, min_lat, min_lon, max_lat, max_lon);
        self.shell.set_status(self.shell.tf("Zoomed to {0} selected object(s)", &[&primitives.len()]));
    }

    /// The Zoom map mode's release: frame the dragged box, JOSM's
    /// `ZoomAction.selectionEnded`.
    pub fn commit_zoom(&mut self, rect: egui::Rect) {
        let Some(zoom) = self.zoom_box.take() else {
            return;
        };
        if !zoom.is_meaningful() {
            return;
        }
        self.remember_zoom();
        self.map.zoom_to_screen_rect(rect, zoom.rect());
        self.shell
            .set_status(format!("{} {:.1}", self.shell.t("Zoom"), self.map.zoom_level()));
    }

    /// One View → Zoom in step, around the viewport centre.
    pub fn zoom_in(&mut self) {
        self.zoom_by(1.5);
    }

    /// One View → Zoom out step, around the viewport centre.
    pub fn zoom_out(&mut self) {
        self.zoom_by(1.0 / 1.5);
    }

    fn zoom_by(&mut self, factor: f64) {
        let Some(rect) = self.last_map_rect else {
            self.shell.set_status(self.shell.t("The map is not visible yet"));
            return;
        };
        self.remember_zoom();
        self.map.zoom_at(rect, rect.center(), factor);
        self.shell
            .set_status(format!("{} {:.1}", self.shell.t("Zoom"), self.map.zoom_level()));
    }

    /// Wheel zoom at the cursor. One wheel gesture (events less than half a
    /// second apart) is one zoom-history entry, JOSM's `AutoScaleAction`
    /// behaviour.
    pub fn wheel_zoom(&mut self, rect: egui::Rect, pos: egui::Pos2, scroll: f32, now: f64) {
        let first = self
            .last_wheel_zoom
            .is_none_or(|last| now - last > 0.5 || now < last);
        self.last_wheel_zoom = Some(now);
        if first {
            self.remember_zoom();
        }
        self.map
            .zoom_at(rect, pos, (f64::from(scroll) * 0.002).exp());
        self.shell
            .set_status(format!("{} {:.1}", self.shell.t("Zoom"), self.map.zoom_level()));
    }

    /// Pushes the view once when a drag pans the map, so a whole pan gesture
    /// is one entry in the zoom history.
    pub(crate) fn remember_pan_zoom(&mut self) {
        if !self.pan_zoom_active {
            self.remember_zoom();
            self.pan_zoom_active = true;
        }
    }

    /// Ends the current pan gesture.
    pub(crate) fn finish_pan(&mut self) {
        self.pan_zoom_active = false;
    }

    /// Sets the view immediately (used by the screenshot/script path).
    pub fn set_view(&mut self, lat: f64, lon: f64, zoom_level: f64) {
        self.click_cycle.reset();
        self.map.center_lat = lat;
        self.map.center_lon = lon;
        self.map.zoom = 2f64.powf(zoom_level) * 256.0 / 360.0;
        self.needs_fit = false;
    }

    /// Sets the JOSM-style zoom level without moving the centre (used by the
    /// screenshot/script path, which has no rendered map rectangle yet).
    pub fn set_zoom_level(&mut self, zoom_level: f64) {
        if !zoom_level.is_finite() {
            self.shell.set_status(self.shell.t("Zoom level is not a finite number"));
            return;
        }
        self.click_cycle.reset();
        self.map.zoom = (2f64.powf(zoom_level) * 256.0 / 360.0)
            .clamp(crate::map::MapView::MIN_ZOOM, crate::map::MapView::MAX_ZOOM);
        self.needs_fit = false;
        self.shell
            .set_status(format!("{} {:.1}", self.shell.t("Zoom"), self.map.zoom_level()));
    }

    /// Pans the map by a screen-space delta (a scripted drag).
    pub fn pan_by(&mut self, dx: f32, dy: f32) {
        self.remember_zoom();
        self.map.pan(egui::vec2(dx, dy));
        self.shell.set_status(self.shell.t("Panned the map"));
    }

    /// Edge margin (in points) where View → Follow the pointer starts pulling.
    pub const VIEWPORT_FOLLOW_MARGIN: f32 = 24.0;
    /// Pan speed at the very edge, in points per second.
    pub const VIEWPORT_FOLLOW_MAX_SPEED: f32 = 900.0;

    /// The pan for one frame of pointer following: zero in the centre and in
    /// the middle of the map, growing with how deep the pointer is inside the
    /// margin of the nearest edge. The sign is the drag-style pan delta, so
    /// moving the view *toward* the pointer moves the content the other way.
    pub fn follow_pointer_delta(
        rect: egui::Rect,
        pos: egui::Pos2,
        margin: f32,
        max_speed: f32,
        dt: f32,
    ) -> egui::Vec2 {
        if !rect.contains(pos)
            || !(margin > 0.0)
            || !dt.is_finite()
            || dt <= 0.0
            || !max_speed.is_finite()
            || max_speed <= 0.0
        {
            return egui::Vec2::ZERO;
        }
        let depth = |distance: f32| ((margin - distance) / margin).clamp(0.0, 1.0);
        // Positive means the pointer is near the right/bottom edge.
        let x = depth(rect.right() - pos.x) - depth(pos.x - rect.left());
        let y = depth(rect.bottom() - pos.y) - depth(pos.y - rect.top());
        let direction = egui::vec2(x, y);
        if direction == egui::Vec2::ZERO {
            return egui::Vec2::ZERO;
        }
        let strength = x.abs().max(y.abs());
        // One smooth step per frame, proportional to the depth in the margin.
        -(direction.normalized() * (max_speed * strength * dt).min(margin))
    }

    /// Runs one frame of View → Follow the pointer. `pointer` is the hovered
    /// map position, `drag_active` any pointer drag (so drawing and a manual
    /// drag-pan keep the view still) and `dt` the frame time. Returns whether
    /// the view moved; it never pushes an undo entry.
    pub fn follow_pointer_step(
        &mut self,
        rect: egui::Rect,
        pointer: Option<egui::Pos2>,
        drag_active: bool,
        dt: f32,
    ) -> bool {
        if !self.shell.viewport_follow || drag_active {
            return false;
        }
        let Some(pos) = pointer else {
            return false;
        };
        let delta = Self::follow_pointer_delta(
            rect,
            pos,
            Self::VIEWPORT_FOLLOW_MARGIN,
            Self::VIEWPORT_FOLLOW_MAX_SPEED,
            dt,
        );
        if delta == egui::Vec2::ZERO {
            return false;
        }
        self.map.pan(delta);
        true
    }

    /// Frames the data once; the canvas calls this before painting.
    pub fn fit_if_needed(&mut self, rect: egui::Rect) {
        if let Some((min_lat, min_lon, max_lat, max_lon)) = self.pending_view_bounds.take() {
            self.map
                .fit_bounds(rect, min_lat, min_lon, max_lat, max_lon);
            self.needs_fit = false;
            return;
        }
        if !self.needs_fit {
            return;
        }
        if let Some((min_lat, min_lon, max_lat, max_lon)) = data_bounds(&self.editor.data) {
            self.map
                .fit_bounds(rect, min_lat, min_lon, max_lat, max_lon);
        }
        self.needs_fit = false;
    }

    /// Frames `bounds` on the map right away, or on the next canvas frame when
    /// the map size is not known yet (the app has just opened or a modal is
    /// still up). Used by remote control and after a successful download.
    pub(crate) fn frame_bounds(&mut self, bounds: Bounds) {
        self.remember_zoom();
        if let Some(rect) = self.last_map_rect {
            self.map
                .fit_bounds(rect, bounds.min_lat, bounds.min_lon, bounds.max_lat, bounds.max_lon);
            self.needs_fit = false;
        } else {
            self.pending_view_bounds = Some((
                bounds.min_lat,
                bounds.min_lon,
                bounds.max_lat,
                bounds.max_lon,
            ));
        }
    }

    /// The current plugin hook context: data, selection, viewport and the
    /// active layer's name and extent.
    fn plugin_context(&self) -> rosm_core::plugin::PluginContext<'_> {
        rosm_core::plugin::PluginContext {
            data: &self.editor.data,
            selection: self.plugin_selection(),
            viewport: self
                .last_map_rect
                .map(|rect| self.map.viewport_bounds(rect)),
            active_layer: self.data_layers.active_layer().map(|layer| {
                rosm_core::plugin::ActiveLayer {
                    name: layer.name.clone(),
                    extent: layer.extent.overall(),
                }
            }),
        }
    }

    /// The active plugins' map overlays, rebuilt only when the document, the
    /// active plugin set, the selection or the viewport changed.
    fn plugin_overlays(&self) -> std::cell::Ref<'_, Vec<rosm_core::plugin::MapOverlay>> {
        let context = self.plugin_context();
        let signature = plugin_context_signature(&context);
        let key = (self.editor.revision(), self.plugins.revision());
        let fresh = {
            let cache = self.plugin_overlays.borrow();
            cache.0 == key.0 && cache.1 == key.1 && cache.2 == signature
        };
        if !fresh {
            let overlays = self.plugins.map_overlays_with(&context);
            *self.plugin_overlays.borrow_mut() = (key.0, key.1, signature, overlays);
        }
        std::cell::Ref::map(self.plugin_overlays.borrow(), |cache| &cache.3)
    }

    /// Adds one line to the app log ring: the capped buffer the plugin log
    /// panel renders, with `rosm-gui` as the source.
    pub fn log_line(&mut self, level: &str, message: &str) {
        let timestamp_millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as u64)
            .unwrap_or(0);
        let mut log = self.plugin_log.borrow_mut();
        log.push(rosm_core::plugin::PluginLogLine {
            plugin_id: "rosm-gui".to_owned(),
            level: level.to_owned(),
            message: message.to_owned(),
            timestamp_millis,
        });
        let excess = log
            .len()
            .saturating_sub(rosm_core::plugin::wasm::MAX_LOG_LINES_KEPT);
        if excess > 0 {
            log.drain(..excess);
        }
    }

    /// Moves log lines from the plugins' ring buffers into the panel buffer,
    /// and reports a guest the host disabled once in the status bar.
    pub fn collect_plugin_log(&mut self) {
        let lines = self.plugins.take_log();
        if !lines.is_empty() {
            let mut log = self.plugin_log.borrow_mut();
            log.extend(lines);
            let excess = log
                .len()
                .saturating_sub(rosm_core::plugin::wasm::MAX_LOG_LINES_KEPT);
            if excess > 0 {
                log.drain(..excess);
            }
        }
        for (id, reason) in self.plugins.disabled_plugins() {
            if self.reported_disabled_plugins.insert(id.clone()) {
                self.shell
                    .set_status(format!("Plugin {id} was disabled: {reason}"));
            }
        }
    }

    /// Runs a command a plugin offered and applies the allow-listed actions.
    pub fn run_plugin_command(&mut self, plugin_id: &str, command: &str) {
        let actions = {
            let context = self.plugin_context();
            self.plugins.run_command(plugin_id, command, &context)
        };
        self.collect_plugin_log();
        self.apply_plugin_actions(actions);
        // A guest may have written a setting; persist it now.
        self.remember_ui_settings();
    }

    fn apply_plugin_actions(&mut self, actions: Vec<rosm_core::plugin::PluginAction>) {
        use rosm_core::plugin::PluginAction;
        if actions.is_empty() {
            return;
        }
        for action in actions {
            match action {
                PluginAction::ZoomToBounds(bounds) => self.frame_bounds(Bounds {
                    min_lat: bounds.min_lat,
                    min_lon: bounds.min_lon,
                    max_lat: bounds.max_lat,
                    max_lon: bounds.max_lon,
                }),
                PluginAction::Select(primitives) => {
                    let selection: Vec<PrimitiveRef> = primitives
                        .into_iter()
                        .map(|primitive| match primitive {
                            rosm_core::Primitive::Node(id) => PrimitiveRef::Node(id),
                            rosm_core::Primitive::Way(id) => PrimitiveRef::Way(id),
                            rosm_core::Primitive::Relation(id) => PrimitiveRef::Relation(id),
                        })
                        .collect();
                    self.shell.selection.set_many(selection);
                }
                PluginAction::Message(text) => self.shell.plugin_message = Some(text),
                PluginAction::Status(text) => self.shell.set_status(text),
            }
        }
    }

    /// Rebuilds the accepted plugin map modes from the running plugins.
    ///
    /// Called after plugins load or reload and after a shortcut changes. A
    /// mode is dropped with a problem message when its icon is unknown, its
    /// shortcut does not parse, or the shortcut collides with a built-in
    /// command or an earlier mode. Never panics on guest metadata.
    pub fn refresh_plugin_modes(&mut self) {
        let offers = self.plugins.map_modes();
        let mut accepted: Vec<(String, rosm_core::plugin::MapMode)> = Vec::new();
        let mut errors = Vec::new();
        for (plugin_id, mode) in offers {
            if crate::ui::icons::map_mode_icon(&mode.icon).is_none() {
                errors.push(format!(
                    "{plugin_id}: map mode `{}` names unknown icon `{}`",
                    mode.id, mode.icon
                ));
                continue;
            }
            if let Some(text) = &mode.shortcut {
                let Some(binding) = KeyBinding::parse(text) else {
                    errors.push(format!(
                        "{plugin_id}: map mode `{}` has an invalid shortcut `{text}`",
                        mode.id
                    ));
                    continue;
                };
                if let Some(command) = Command::ALL
                    .into_iter()
                    .find(|command| self.shell.shortcuts.binding(*command) == binding)
                {
                    errors.push(format!(
                        "{plugin_id}: map mode `{}` shortcut {} is already used by {}",
                        mode.id,
                        binding.label(),
                        command.title()
                    ));
                    continue;
                }
                if let Some((other_plugin, other)) = accepted.iter().find(|(_, other)| {
                    other
                        .shortcut
                        .as_deref()
                        .and_then(KeyBinding::parse)
                        .is_some_and(|other_binding| other_binding == binding)
                }) {
                    errors.push(format!(
                        "{plugin_id}: map mode `{}` shortcut {} is already used by {other_plugin}'s `{}`",
                        mode.id,
                        binding.label(),
                        other.id
                    ));
                    continue;
                }
            }
            accepted.push((plugin_id, mode));
        }
        // An active mode that is no longer offered (plugin disabled, reloaded
        // or its shortcut rebound) is turned off.
        if let Some(active) = &self.plugin_mode
            && !accepted.iter().any(|(plugin_id, mode)| {
                *plugin_id == active.plugin_id && mode.id == active.mode.id
            })
        {
            self.plugin_mode = None;
            self.plugin_preview = None;
            self.plugin_cursor_angle = 0.0;
            self.plugins.reset_map_modes();
            self.shell
                .set_status(self.shell.t("Plugin map mode closed"));
        }
        self.plugin_map_modes = accepted;
        self.plugin_mode_errors = errors;
        if let Some(problem) = self.plugin_mode_errors.first().cloned() {
            self.shell
                .set_status(format!("Plugin map mode problem: {problem}"));
        }
    }

    /// Toggles one plugin map mode: turns it on, or off when it is already on.
    pub fn toggle_plugin_map_mode(&mut self, plugin_id: &str, mode_id: &str) {
        if self
            .plugin_mode
            .as_ref()
            .is_some_and(|active| active.plugin_id == plugin_id && active.mode.id == mode_id)
        {
            self.deactivate_plugin_map_mode();
            return;
        }
        let Some((plugin_id, mode)) = self
            .plugin_map_modes
            .iter()
            .find(|(id, mode)| id == plugin_id && mode.id == mode_id)
            .cloned()
        else {
            return;
        };
        // A half-finished built-in gesture must not survive the mode switch.
        self.draft = DrawState::default();
        self.drag = None;
        self.select_box = None;
        self.zoom_box = None;
        self.lasso.cancel();
        let shortcut = mode
            .shortcut
            .as_deref()
            .map(|text| format!(" ({text})"))
            .unwrap_or_default();
        self.shell.set_status(format!(
            "{} map mode{shortcut}: click the map, Esc leaves",
            mode.name
        ));
        // Every entry starts a fresh gesture, never a half-drawn one from an
        // earlier activation.
        self.plugin_preview = None;
        self.plugin_cursor_angle = 0.0;
        self.plugins.reset_map_modes();
        self.plugin_mode = Some(ActivePluginMode {
            plugin_id,
            mode,
            last_screen: None,
        });
    }

    /// Makes one plugin map mode active, without toggling it off when it is
    /// already active. Used by scripts and the toolbar's selected state.
    pub fn activate_plugin_map_mode(&mut self, plugin_id: &str, mode_id: &str) {
        let already = self
            .plugin_mode
            .as_ref()
            .is_some_and(|active| active.plugin_id == plugin_id && active.mode.id == mode_id);
        if !already {
            self.toggle_plugin_map_mode(plugin_id, mode_id);
        }
    }

    /// Leaves the active plugin map mode without sending an event.
    pub fn deactivate_plugin_map_mode(&mut self) {
        self.plugin_preview = None;
        self.plugin_cursor_angle = 0.0;
        if let Some(active) = self.plugin_mode.take() {
            self.plugins.reset_map_modes();
            self.shell
                .set_status(format!("{} map mode closed", active.mode.name));
        }
    }

    /// Drops a half-drawn plugin gesture and its preview but keeps the mode
    /// active. Used when the map view or the document under the gesture
    /// changes (pan, layer switch, tool switch), so a guest never continues
    /// from a stale corner.
    pub fn abandon_plugin_gesture(&mut self) {
        if self.plugin_mode.is_none() {
            return;
        }
        self.plugin_preview = None;
        self.plugin_cursor_angle = 0.0;
        self.plugins.reset_map_modes();
        if let Some(active) = &mut self.plugin_mode {
            active.last_screen = None;
        }
    }

    /// Escape in a plugin map mode: the guest sees one `escape` event with a
    /// chance to edit, then the mode is left.
    pub fn escape_plugin_map_mode(&mut self) {
        let Some(rect) = self.last_map_rect else {
            self.deactivate_plugin_map_mode();
            return;
        };
        self.dispatch_plugin_map_mode_event(
            rosm_core::plugin::MapModeEventKind::Escape,
            None,
            rect,
            0,
            rosm_core::plugin::Modifiers::default(),
        );
        self.deactivate_plugin_map_mode();
    }

    /// The host's own hit test under the pointer, carried by a map-mode event
    /// (ABI v2.2).
    ///
    /// It uses the select tool's picking priority, so a guest sees exactly the
    /// node or way segment a select click would take, with the pointer
    /// projected onto the segment for a way.
    pub fn plugin_hover(
        &self,
        rect: egui::Rect,
        pos: egui::Pos2,
    ) -> Option<rosm_core::plugin::HoverTarget> {
        use crate::tools::SelectCandidate;
        match SelectCandidate::pick(&self.map, rect, pos, &self.editor.data)? {
            SelectCandidate::Node(id) => {
                let node = self.editor.data.node(id)?;
                Some(rosm_core::plugin::HoverTarget::Node {
                    id,
                    lat: node.lat,
                    lon: node.lon,
                })
            }
            SelectCandidate::Way(id, segment) => {
                let way = self.editor.data.way(id)?;
                let a = self.editor.data.node(*way.nodes.get(segment)?)?;
                let b = self.editor.data.node(*way.nodes.get(segment + 1)?)?;
                let (lat, lon) = crate::map::closest_point_on_segment_in(
                    self.map.projection,
                    (a.lat, a.lon),
                    (b.lat, b.lon),
                    self.map.lat_lon_at(rect, pos),
                );
                Some(rosm_core::plugin::HoverTarget::Way {
                    id,
                    segment,
                    lat,
                    lon,
                })
            }
        }
    }

    /// Delivers one pointer event to the active map mode and applies its ops.
    pub fn dispatch_plugin_map_mode_event(
        &mut self,
        kind: rosm_core::plugin::MapModeEventKind,
        screen: Option<(f32, f32)>,
        rect: egui::Rect,
        buttons: u8,
        modifiers: rosm_core::plugin::Modifiers,
    ) {
        self.dispatch_plugin_map_mode_input(kind, screen, rect, buttons, modifiers, None, false);
    }

    /// Delivers one key press to the active map mode (ABI v2.3).
    ///
    /// The event repeats the last pointer position so a guest can update its
    /// preview after switching shape; the host's own keys (Escape, the mode
    /// shortcut) never come here.
    pub fn dispatch_plugin_map_mode_key(
        &mut self,
        key: &str,
        modifiers: rosm_core::plugin::Modifiers,
        repeat: bool,
    ) {
        let Some(rect) = self.last_map_rect else {
            return;
        };
        let screen = self.plugin_mode.as_ref().and_then(|active| active.last_screen);
        self.dispatch_plugin_map_mode_input(
            rosm_core::plugin::MapModeEventKind::Key,
            screen,
            rect,
            0,
            modifiers,
            Some(key.to_owned()),
            repeat,
        );
    }

    fn dispatch_plugin_map_mode_input(
        &mut self,
        kind: rosm_core::plugin::MapModeEventKind,
        screen: Option<(f32, f32)>,
        rect: egui::Rect,
        buttons: u8,
        modifiers: rosm_core::plugin::Modifiers,
        key: Option<String>,
        repeat: bool,
    ) {
        use rosm_core::plugin::MapModeEventKind;
        let Some(active) = self.plugin_mode.clone() else {
            return;
        };
        // Motion arrives every frame; the guest only needs a new position.
        if kind == MapModeEventKind::Move
            && let (Some(previous), Some(current)) = (active.last_screen, screen)
            && (previous.0 - current.0).abs() < 1.0
            && (previous.1 - current.1).abs() < 1.0
        {
            return;
        }
        if kind != MapModeEventKind::Key
            && let Some(active) = &mut self.plugin_mode
        {
            active.last_screen = screen;
        }
        let position = screen.map(|(x, y)| self.map.lat_lon_at(rect, egui::pos2(x, y)));
        let hover = screen.and_then(|(x, y)| self.plugin_hover(rect, egui::pos2(x, y)));
        let event = rosm_core::plugin::MapModeEvent {
            mode: active.mode.id.clone(),
            kind,
            screen: screen.unwrap_or((0.0, 0.0)),
            position,
            hover,
            buttons,
            modifiers,
            size: (rect.width(), rect.height()),
            key,
            repeat,
        };
        let settings_before = self
            .plugins
            .plugin(&active.plugin_id)
            .map(|plugin| plugin.plugin_settings());
        let result = {
            let context = self.plugin_context();
            self.plugins.run_map_mode(
                &active.plugin_id,
                &active.mode.id,
                &event,
                &context,
            )
        };
        match result {
            Some(result) => self.apply_plugin_map_mode_result(result),
            None => {
                self.plugin_mode = None;
                self.plugin_preview = None;
                self.plugin_cursor_angle = 0.0;
                self.shell
                    .set_status(self.shell.t("Plugin map mode is no longer available"));
            }
        }
        // A guest may write settings during the event (the Buildings tools
        // next house number), so persist them when they changed.
        if self
            .plugins
            .plugin(&active.plugin_id)
            .map(|plugin| plugin.plugin_settings())
            != settings_before
        {
            self.remember_ui_settings();
        }
        self.collect_plugin_log();
        if let Some(reason) = self
            .plugins
            .plugin(&active.plugin_id)
            .and_then(|plugin| plugin.disabled_reason())
        {
            self.plugin_mode = None;
            self.plugin_preview = None;
            self.plugin_cursor_angle = 0.0;
            self.shell.set_status(format!(
                "Plugin {} was disabled: {reason}",
                active.plugin_id
            ));
        }
    }

    /// Applies the ops and status of one map-mode answer through the editor
    /// command path, then mirrors its selection and messages into the UI.
    fn apply_plugin_map_mode_result(&mut self, result: rosm_core::plugin::MapModeResult) {
        // The preview is paint-only state: an absent or empty answer clears
        // whatever the previous event drew, and it never touches the document.
        self.plugin_preview = result.preview;
        // The cursor rotation only applies while a preview is on screen; a
        // missing field restores the default orientation (ABI v2.3).
        self.plugin_cursor_angle = if self.plugin_preview.is_some() {
            result.cursor_angle.unwrap_or(0.0)
        } else {
            0.0
        };
        if !result.ops.is_empty() {
            match self.editor.apply_map_mode_ops(&result.ops) {
                Ok(report) => {
                    if !(report.nodes_added.is_empty()
                        && report.ways_added.is_empty()
                        && report.ways_changed.is_empty()
                        && report.tags_changed.is_empty()
                        && report.members_changed.is_empty()
                        && report.deleted.is_empty())
                    {
                        self.dirty = true;
                        self.invalidate_caches();
                    }
                    let selection_changed = !report.selection.is_empty();
                    for selection in report.selection {
                        match selection {
                            rosm_core::editor::MapModeSelectionOp::Select(primitive) => {
                                let primitive = match primitive {
                                    rosm_core::Primitive::Node(id) => PrimitiveRef::Node(id),
                                    rosm_core::Primitive::Way(id) => PrimitiveRef::Way(id),
                                    rosm_core::Primitive::Relation(id) => {
                                        PrimitiveRef::Relation(id)
                                    }
                                };
                                let mut items = self.shell.selection.items().to_vec();
                                if !items.contains(&primitive) {
                                    items.push(primitive);
                                }
                                self.shell.selection.set_many(items);
                            }
                            rosm_core::editor::MapModeSelectionOp::Clear => {
                                self.shell.selection.clear();
                            }
                        }
                    }
                    if selection_changed {
                        self.ensure_tags();
                    }
                    self.shell.selection.retain_existing(&self.editor.data);
                    self.reload_tags();
                    if let Some(message) = report.messages.last() {
                        self.shell.plugin_message = Some(message.clone());
                    }
                }
                Err(error) => self
                    .shell
                    .set_status(format!("Plugin map mode refused the edit: {error}")),
            }
        }
        if let Some(status) = result.status {
            self.shell.set_status(status);
        }
    }

    /// The current selection with tags, as the plugin hook context sees it.
    fn plugin_selection(&self) -> Vec<rosm_core::plugin::SelectedPrimitive> {
        self.shell
            .selection
            .items()
            .iter()
            .filter_map(|primitive| {
                let (primitive, tags) = match primitive {
                    PrimitiveRef::Node(id) => (
                        rosm_core::Primitive::Node(*id),
                        self.editor.data.nodes.get(id)?.tags.clone(),
                    ),
                    PrimitiveRef::Way(id) => (
                        rosm_core::Primitive::Way(*id),
                        self.editor.data.ways.get(id)?.tags.clone(),
                    ),
                    PrimitiveRef::Relation(id) => (
                        rosm_core::Primitive::Relation(*id),
                        self.editor.data.relations.get(id)?.tags.clone(),
                    ),
                };
                Some(rosm_core::plugin::SelectedPrimitive { primitive, tags })
            })
            .collect()
    }

    /// Draws the compiled-in plugins' map paint additions over the data layer.
    /// Plugins supply geographic markers, lines and arrows; this is the only
    /// place that turns them into screen shapes.
    pub fn paint_plugin_overlays(&self, painter: &egui::Painter, rect: egui::Rect) {
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return;
        }
        let overlays = self.plugin_overlays();
        for overlay in overlays.iter() {
            match overlay {
                rosm_core::plugin::MapOverlay::Marker {
                    lat,
                    lon,
                    radius,
                    color,
                } => {
                    let pos = self.map.screen_pos(rect, *lat, *lon);
                    painter.circle_filled(pos, *radius, plugin_color(*color));
                }
                rosm_core::plugin::MapOverlay::Line {
                    points,
                    width,
                    color,
                } => {
                    let points: Vec<_> = points
                        .iter()
                        .map(|(lat, lon)| self.map.screen_pos(rect, *lat, *lon))
                        .collect();
                    if points.len() >= 2 {
                        painter.add(egui::Shape::line(
                            points,
                            egui::Stroke::new(*width, plugin_color(*color)),
                        ));
                    }
                }
                rosm_core::plugin::MapOverlay::Arrow {
                    from,
                    to,
                    width,
                    color,
                } => {
                    let from_pos = self.map.screen_pos(rect, from.0, from.1);
                    let to_pos = self.map.screen_pos(rect, to.0, to.1);
                    let stroke = egui::Stroke::new(*width, plugin_color(*color));
                    painter.line_segment([from_pos, to_pos], stroke);
                    let delta = to_pos - from_pos;
                    if delta.length_sq() > 0.01 {
                        let direction = delta.normalized();
                        let side = egui::vec2(-direction.y, direction.x);
                        let base = to_pos - direction * 9.0;
                        painter.line_segment([to_pos, base + side * 4.5], stroke);
                        painter.line_segment([to_pos, base - side * 4.5], stroke);
                    }
                }
                rosm_core::plugin::MapOverlay::Text {
                    lat,
                    lon,
                    text,
                    size,
                    color,
                } => {
                    let pos = self.map.screen_pos(rect, *lat, *lon);
                    if !rect.contains(pos) {
                        continue;
                    }
                    let color = plugin_color(*color);
                    let galley = painter.layout_no_wrap(
                        text.clone(),
                        egui::FontId::proportional(*size),
                        color,
                    );
                    // A small plate keeps the label readable over dense map
                    // paint without hiding the feature it describes.
                    let plate = egui::Rect::from_min_size(
                        pos + egui::vec2(0.0, -galley.size().y - 2.0),
                        galley.size() + egui::vec2(4.0, 2.0),
                    );
                    painter.rect_filled(
                        plate.translate(egui::vec2(-2.0, 0.0)),
                        2.0,
                        egui::Color32::from_black_alpha(170),
                    );
                    painter.galley(plate.min + egui::vec2(0.0, 0.0), galley, color);
                }
            }
        }
    }

    /// Draws the temporary preview the active map mode returned (ABI v2.2).
    ///
    /// This is paint-only state: dashed polylines, hollow corner nodes and an
    /// optional circle in the one accent colour, above the map data and below
    /// the cursor. It is never an edit and never enters the undo history.
    pub fn paint_plugin_preview(&self, painter: &egui::Painter, rect: egui::Rect) {
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return;
        }
        let Some(preview) = &self.plugin_preview else {
            return;
        };
        let stroke = egui::Stroke::new(1.5, crate::ui::theme::ACCENT);
        for line in &preview.polylines {
            let points: Vec<egui::Pos2> = line
                .iter()
                .map(|(lat, lon)| self.map.screen_pos(rect, *lat, *lon))
                .collect();
            dashed_polyline(painter, &points, stroke, 6.0, 4.0);
        }
        for (lat, lon) in &preview.nodes {
            painter.circle_stroke(self.map.screen_pos(rect, *lat, *lon), 3.5, stroke);
        }
        if let Some(circle) = &preview.circle {
            let (center, radius) = self.plugin_circle_screen(rect, circle);
            painter.circle_stroke(center, radius, stroke);
        }
    }

    /// Screen centre and radius of one preview circle, shared by the painter
    /// and its tests.
    pub fn plugin_circle_screen(
        &self,
        rect: egui::Rect,
        circle: &rosm_core::plugin::PreviewCircle,
    ) -> (egui::Pos2, f32) {
        let center = self.map.screen_pos(rect, circle.center.0, circle.center.1);
        // A metre of latitude is the same on screen at this scale; the
        // longitude scale would need the cos(lat) factor the map already has.
        let edge = self.map.screen_pos(
            rect,
            circle.center.0 + circle.radius_m / 111_320.0,
            circle.center.1,
        );
        (center, center.distance(edge))
    }

    /// Draws the optional grid over the map (View → Grid).
    ///
    /// The default grid is geographic (constant latitude/longitude lines).
    /// View → Engineering grid switches to JOSM's projected grid: lines of
    /// constant east/north at a spacing given in metres, optionally rotated.
    pub fn paint_grid(&self, painter: &egui::Painter, rect: egui::Rect) {
        let grid = self.shell.grid;
        if !grid.visible || rect.width() < 1.0 || rect.height() < 1.0 {
            return;
        }
        // A torn config or a bad restore must never feed a degenerate step into
        // the line loops below.
        if !grid.is_renderable() {
            return;
        }
        let stroke = egui::Stroke::new(1.0, grid.color);
        if grid.engineering {
            let (min_lat, min_lon) =
                self.map.lat_lon_at(rect, egui::pos2(rect.min.x, rect.max.y));
            let (max_lat, max_lon) =
                self.map.lat_lon_at(rect, egui::pos2(rect.max.x, rect.min.y));
            let (min_x, min_y) = self.map.projection.project(min_lat, min_lon);
            let (max_x, max_y) = self.map.projection.project(max_lat, max_lon);
            let (origin_x, origin_y) = self
                .map
                .projection
                .project(grid.origin_lat, grid.origin_lon);
            let (units_x, units_y) =
                crate::grid::units_per_metre(self.map.projection, grid.origin_lat);
            let mut spacing_x = grid.spacing_m * units_x;
            let mut spacing_y = grid.spacing_m * units_y;
            let screen_spacing = spacing_x.min(spacing_y) * self.map.zoom;
            let factor = crate::grid::thinning_factor(screen_spacing, 12.0);
            spacing_x *= factor;
            spacing_y *= factor;
            let area = crate::grid::ProjectedBounds {
                min_x,
                min_y,
                max_x,
                max_y,
            };
            for line in crate::grid::projected_lines(
                area,
                spacing_x,
                spacing_y,
                grid.rotation_deg,
                (origin_x, origin_y),
            ) {
                painter.line_segment(
                    [
                        self.map.screen_pos_projected(rect, line.start.0, line.start.1),
                        self.map.screen_pos_projected(rect, line.end.0, line.end.1),
                    ],
                    stroke,
                );
            }
            return;
        }
        let step = grid.spacing_deg.clamp(1e-5, 10.0);
        let (min_lat, min_lon) = self.map.lat_lon_at(rect, egui::pos2(rect.min.x, rect.max.y));
        let (max_lat, max_lon) = self.map.lat_lon_at(rect, egui::pos2(rect.max.x, rect.min.y));
        let mut lon = grid.first_line(min_lon, grid.origin_lon);
        while lon <= max_lon + step {
            let x = self.map.screen_pos(rect, 0.0, lon).x;
            if rect.x_range().contains(x) {
                painter.line_segment(
                    [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                    stroke,
                );
            }
            lon += step;
        }
        let mut lat = grid.first_line(min_lat, grid.origin_lat);
        while lat <= max_lat + step {
            let y = self.map.screen_pos(rect, lat, 0.0).y;
            if rect.y_range().contains(y) {
                painter.line_segment(
                    [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
                    stroke,
                );
            }
            lat += step;
        }
    }

    /// Sets the grid overlay (View → Grid and the Display preferences).
    pub fn set_grid_visible(&mut self, visible: bool) {
        self.shell.grid.visible = visible;
        self.remember_ui_settings();
        self.shell
            .set_status(self.shell.t(if visible { "Grid on" } else { "Grid off" }));
    }

    /// Shows or hides the tile under the pointer (Imagery → Show tile info).
    pub fn set_tile_info_visible(&mut self, visible: bool) {
        self.layers.tile_info_visible = visible;
        self.remember_ui_settings();
        self.shell
            .set_status(self.shell.t(if visible { "Tile info on" } else { "Tile info off" }));
    }

    /// Shows or hides the imagery tile boundaries (Imagery → Show tile bounds).
    pub fn set_tile_bounds_visible(&mut self, visible: bool) {
        self.layers.tile_bounds_visible = visible;
        self.remember_ui_settings();
        self.shell.set_status(
            self.shell
                .t(if visible { "Tile bounds on" } else { "Tile bounds off" }),
        );
    }

    /// Sets the grid spacing in degrees.
    pub fn set_grid_spacing(&mut self, spacing_deg: f64) {
        self.shell.grid.set_spacing(spacing_deg);
        self.remember_ui_settings();
    }

    /// Switches between the lat/lon grid and the projected engineering grid.
    pub fn set_grid_engineering(&mut self, engineering: bool) {
        self.shell.grid.engineering = engineering;
        self.remember_ui_settings();
        self.shell.set_status(self.shell.t(if engineering {
            "Engineering grid on"
        } else {
            "Latitude/longitude grid on"
        }));
    }

    /// Sets the projected grid spacing in metres.
    pub fn set_grid_spacing_m(&mut self, spacing_m: f64) {
        self.shell.grid.set_spacing_m(spacing_m);
        self.remember_ui_settings();
    }

    /// Sets the projected grid rotation in degrees.
    pub fn set_grid_rotation(&mut self, rotation_deg: f64) {
        self.shell.grid.set_rotation(rotation_deg);
        self.remember_ui_settings();
    }

    /// JOSM's `AlignGridRotationAction`: rotate the projected grid so its lines
    /// are parallel to a selected way or to the line between two selected
    /// nodes. Returns whether the selection defined a direction.
    pub fn align_grid_rotation(&mut self) -> bool {
        let direction = match self.shell.selection.items() {
            [PrimitiveRef::Way(id)] => self.data().way(*id).and_then(|way| {
                let first = *way.nodes.first()?;
                let second = if way.nodes.len() > 1 {
                    if way.nodes.first() == way.nodes.last() {
                        *way.nodes.get(1)?
                    } else {
                        *way.nodes.last()?
                    }
                } else {
                    return None;
                };
                Some((first, second))
            }),
            [PrimitiveRef::Node(a), PrimitiveRef::Node(b)] => Some((*a, *b)),
            _ => None,
        };
        let Some((a, b)) = direction else {
            self.shell.set_status(self.shell.t("Select one way with at least two nodes, or two nodes, to align the grid"));
            return false;
        };
        let (Some(a), Some(b)) = (self.data().node(a), self.data().node(b)) else {
            return false;
        };
        let from = self.map.projection.project(a.lat, a.lon);
        let to = self.map.projection.project(b.lat, b.lon);
        let rotation = crate::grid::rotation_of(from, to);
        self.shell.grid.set_rotation(rotation);
        self.shell.grid.engineering = true;
        self.shell.grid.visible = true;
        self.remember_ui_settings();
        self.shell
            .set_status(format!(
                "{} ({rotation:.1}°)",
                self.shell.t("Grid rotation aligned to the selection")
            ));
        true
    }

    // ------------------------------------------------------------------
    // Remote control
    // ------------------------------------------------------------------

    /// Applies the commands the remote-control listener received.
    pub fn poll_remote_control(&mut self) {
        self.remote_control.pump_permissions();
        for command in self.remote_control.poll() {
            self.apply_remote_command(command);
        }
    }

    /// Applies one remote-control command, as JOSM's request handlers do.
    pub fn apply_remote_command(&mut self, command: crate::remote_control::RemoteCommand) {
        use crate::remote_control::RemoteCommand;
        match command {
            RemoteCommand::LoadAndZoom {
                min_lat,
                min_lon,
                max_lat,
                max_lon,
                select,
            } => {
                let bounds = Bounds::new((min_lat, min_lon), (max_lat, max_lon)).clamped();
                if self.remote_download(bounds) {
                    self.select_remote_objects(&select);
                    let frame = if select.is_empty() {
                        Some(bounds)
                    } else {
                        self.remote_selection_bounds()
                            .map(|(min_lat, min_lon, max_lat, max_lon)| {
                                Bounds::new((min_lat, min_lon), (max_lat, max_lon))
                            })
                            .or(Some(bounds))
                    };
                    if let Some(frame) = frame {
                        self.frame_bounds(frame);
                    }
                    self.shell.set_status(format!(
                        "{} {min_lat:.5},{min_lon:.5},{max_lat:.5},{max_lon:.5}",
                        self.shell.t("Remote control: downloaded and zoomed to")
                    ));
                }
            }
            RemoteCommand::Zoom {
                min_lat,
                min_lon,
                max_lat,
                max_lon,
                select,
            } => {
                self.pending_view_bounds = Some((min_lat, min_lon, max_lat, max_lon));
                self.select_remote_objects(&select);
                self.shell.set_status(format!(
                    "{} {min_lat:.5},{min_lon:.5},{max_lat:.5},{max_lon:.5}",
                    self.shell.t("Remote control: zoomed to")
                ));
            }
            RemoteCommand::Import { url } => match self.remote_import_url(&url) {
                Ok(count) => {
                    self.shell.set_status(self.shell.tf("Remote control: imported {0} primitive(s) from {1}", &[&count, &url]));
                    if let Some((min_lat, min_lon, max_lat, max_lon)) =
                        crate::map::data_bounds(&self.editor.data)
                    {
                        self.frame_bounds(Bounds::new((min_lat, min_lon), (max_lat, max_lon)));
                    }
                }
                Err(error) => self.shell.set_status(self.shell.tf("Remote control: import failed: {0}", &[&error])),
            },
            RemoteCommand::AddNode { lat, lon } => match self.editor.add_node(lat, lon) {
                Ok(id) => {
                    self.dirty = true;
                    self.shell.selection.set(PrimitiveRef::Node(id));
                    self.reload_tags();
                    self.shell.set_status(self.shell.tf("Remote control: added node {0} at {1},{2}", &[&id, &lat, &lon]));
                }
                Err(error) => self.shell.set_status(error.to_string()),
            },
            RemoteCommand::Imagery { url } => match self.layers.add_imagery(&url) {
                Ok(index) => {
                    crate::layer_dock::place_new_layer(
                        self,
                        crate::layer_dock::LayerRef::Extra(index),
                    );
                    self.shell.set_status(self.shell.tf("Remote control: added imagery {0}", &[&url]));
                }
                Err(error) => {
                    self.shell.set_status(self.shell.tf("Remote control: {0}", &[&error]));
                }
            },
            RemoteCommand::LoadObject {
                objects,
                relation_members,
            } => {
                if self.remote_load_objects(&objects, relation_members) {
                    self.select_remote_objects(&objects);
                    if let Some((min_lat, min_lon, max_lat, max_lon)) = self.remote_selection_bounds()
                    {
                        self.frame_bounds(Bounds::new((min_lat, min_lon), (max_lat, max_lon)));
                    }
                    self.shell.set_status(self.shell.tf("Remote control: loaded {0} object(s)", &[&objects.len()]));
                }
            }
            RemoteCommand::Select { objects } => self.select_remote_objects(&objects),
        }
    }

    /// Selects every remote object that is in the document; missing ids are
    /// ignored like JOSM's `LoadObjectHandler`.
    fn select_remote_objects(&mut self, objects: &[crate::remote_control::RemoteObject]) {
        use crate::remote_control::RemoteObject;
        let mut refs = Vec::new();
        for object in objects {
            let primitive = match *object {
                RemoteObject::Node(id) if self.editor.data.node(id).is_some() => {
                    PrimitiveRef::Node(id)
                }
                RemoteObject::Way(id) if self.editor.data.way(id).is_some() => {
                    PrimitiveRef::Way(id)
                }
                RemoteObject::Relation(id) if self.editor.data.relation(id).is_some() => {
                    PrimitiveRef::Relation(id)
                }
                _ => continue,
            };
            refs.push(primitive);
        }
        if refs.is_empty() {
            if !objects.is_empty() {
                self.shell.set_status(self.shell.t("Remote control: no such object in the data"));
            }
            return;
        }
        self.shell.selection.set_many(refs);
        self.reload_tags();
    }

    /// The geographic bounds of the selected primitives, for `load_object`.
    fn remote_selection_bounds(&self) -> Option<(f64, f64, f64, f64)> {
        let mut bounds: Option<(f64, f64, f64, f64)> = None;
        let mut include = |lat: f64, lon: f64| match &mut bounds {
            Some((min_lat, min_lon, max_lat, max_lon)) => {
                *min_lat = min_lat.min(lat);
                *min_lon = min_lon.min(lon);
                *max_lat = max_lat.max(lat);
                *max_lon = max_lon.max(lon);
            }
            None => bounds = Some((lat, lon, lat, lon)),
        };
        for primitive in self.shell.selection.items() {
            match *primitive {
                PrimitiveRef::Node(id) => {
                    if let Some(node) = self.editor.data.node(id) {
                        include(node.lat, node.lon);
                    }
                }
                PrimitiveRef::Way(id) => {
                    if let Some(way) = self.editor.data.way(id) {
                        for node in &way.nodes {
                            if let Some(node) = self.editor.data.node(*node) {
                                include(node.lat, node.lon);
                            }
                        }
                    }
                }
                PrimitiveRef::Relation(id) => {
                    if let Some(relation) = self.editor.data.relation(id) {
                        for member in &relation.members {
                            match member.kind.as_str() {
                                "node" => {
                                    if let Some(node) = self.editor.data.node(member.id) {
                                        include(node.lat, node.lon);
                                    }
                                }
                                "way" => {
                                    if let Some(way) = self.editor.data.way(member.id) {
                                        for node in &way.nodes {
                                            if let Some(node) = self.editor.data.node(*node) {
                                                include(node.lat, node.lon);
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        bounds
    }

    // ------------------------------------------------------------------
    // Tag inspector
    // ------------------------------------------------------------------

    /// Reloads the tag rows only when the inspector moved to another primitive.
    pub fn ensure_tags(&mut self) {
        let target = self.shell.selection.single();
        let tags = target.and_then(|primitive| osm::tags_of(&self.editor.data, primitive));
        self.tags.ensure(target, tags);
    }

    /// Reloads the tag rows from the document (after an edit or undo/redo).
    pub fn reload_tags(&mut self) {
        let target = self.shell.selection.single();
        let tags = target.and_then(|primitive| osm::tags_of(&self.editor.data, primitive));
        self.tags.reload(target, tags);
    }

    /// Applies a committed tag edit through the core, one command per op.
    pub fn apply_tag_edit(&mut self, edit: TagEdit) {
        let primitive = edit.primitive.into();
        let mut error: Option<String> = None;
        let mut applied = false;
        for op in &edit.ops {
            let result = match op {
                TagOp::Set { key, value } => self.editor.set_tag(primitive, key, Some(value)),
                TagOp::Remove { key } => self.editor.set_tag(primitive, key, None),
            };
            match result {
                Ok(()) => applied = true,
                Err(err) => error = Some(err.to_string()),
            }
        }
        if applied {
            self.dirty = true;
            self.tag_suggestions.record_edit(&edit);
            self.remember_ui_settings();
        }
        self.reload_tags();
        match error {
            Some(error) => self.shell.set_status(error),
            None => self.shell.set_status(self.shell.t("Tags updated")),
        }
    }

    /// Applies one remembered tag to every selected primitive (a recent-tag
    /// chip) as one undoable command.
    pub fn apply_recent_tag(&mut self, key: &str, value: &str) {
        let items: Vec<rosm_core::Primitive> = self
            .shell
            .selection
            .items()
            .iter()
            .map(|primitive| (*primitive).into())
            .collect();
        if items.is_empty() {
            self.shell.set_status(self.shell.t("Select the primitive(s) to tag first"));
            return;
        }
        let applied = items.len();
        match self.editor.set_tag_many(&items, key, Some(value)) {
            Ok(()) => {
                self.dirty = true;
                self.tag_suggestions.record(key, value);
                self.remember_ui_settings();
                self.reload_tags();
                self.ensure_multi_tags();
            }
            Err(error) => {
                self.shell.set_status(error.to_string());
                return;
            }
        }
        self.shell.set_status(self.shell.tf("Tagged {0} primitive(s) with {1}={2}", &[&applied, &key, &value]));
    }

    /// Forgets every remembered tag.
    pub fn clear_recent_tags(&mut self) {
        self.tag_suggestions.recent.clear();
        self.remember_ui_settings();
        self.shell.set_status(self.shell.t("Cleared the recent tags"));
    }

    /// Keeps the multi-selection tag table in step with the selection.
    pub fn ensure_multi_tags(&mut self) {
        let selection = self.shell.selection.items().to_vec();
        self.multi_tags.ensure(&self.editor.data, &selection);
    }

    /// Applies one multi-selection tag change as a single core command.
    pub fn apply_multi_tag_edit(&mut self, edit: MultiTagEdit) {
        let primitives: Vec<rosm_core::Primitive> = edit
            .primitives
            .iter()
            .map(|primitive| (*primitive).into())
            .collect();
        match self
            .editor
            .set_tag_many(&primitives, &edit.key, edit.value.as_deref())
        {
            Ok(()) => {
                self.dirty = true;
                if let Some(value) = &edit.value {
                    self.tag_suggestions.record(&edit.key, value);
                    self.remember_ui_settings();
                }
                let count = primitives.len();
                self.ensure_multi_tags();
                let action = self.shell.t(if edit.value.is_some() {
                    "Set"
                } else {
                    "Removed"
                });
                self.shell.set_status(self.shell.tf(
                    "{0} {1} on {2} primitive(s)",
                    &[&action, &edit.key, &count],
                ));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    // ------------------------------------------------------------------
    // History
    // ------------------------------------------------------------------

    pub fn undo(&mut self) {
        let label = self.editor.undo_label().map(str::to_owned);
        if self.editor.undo() {
            if matches!(
                label.as_deref(),
                Some("Keep my version" | "Keep server version" | "Resolve conflict")
            ) {
                self.conflict_undo_hook();
            }
            self.after_history_change();
            self.dirty = true;
            self.shell.set_status(match label {
                Some(label) => self.shell.tf("Undid {0}", &[&label]),
                None => self.shell.t("Undo").to_owned(),
            });
        } else {
            self.shell.set_status(self.shell.t("Nothing to undo"));
        }
    }

    /// Opens the command stack window (JOSM `CommandStackDialog`, Alt+Shift+O).
    pub fn open_history(&mut self) {
        self.shell.history_dialog = true;
        self.shell.set_status(self.shell.t("Command history - click a command to undo/redo to it"));
    }

    /// Jumps to a point of the history (0 = before every command).
    pub fn go_to_history(&mut self, position: usize) {
        let target = self.editor.go_to_history(position);
        self.after_history_change();
        self.dirty = true;
        self.shell.set_status(self.shell.tf("History: {0} command(s) applied", &[&target]));
    }

    /// Opens the object history browser for the single selected primitive and
    /// loads its versions from the OSM API (JOSM `HistoryBrowserDialog`, Ctrl+H).
    pub fn open_object_history(&mut self) {
        let Some(primitive) = self.shell.selection.single() else {
            self.shell.set_status(self.shell.t("Select one primitive to show its history"));
            return;
        };
        self.history.open_for(primitive);
        let kind = match primitive {
            PrimitiveRef::Node(_) => rosm_core::api::gui::PrimitiveKind::Node,
            PrimitiveRef::Way(_) => rosm_core::api::gui::PrimitiveKind::Way,
            PrimitiveRef::Relation(_) => rosm_core::api::gui::PrimitiveKind::Relation,
        };
        match self.api.primitive_history(kind, primitive.id()) {
            Ok(versions) => {
                let count = versions.len();
                self.history.set_versions(versions);
                if count == 0 {
                    self.history.error = Some(format!(
                        "The server has no history for {}",
                        primitive.label()
                    ));
                } else {
                    self.shell.set_status(self.shell.tf("History of {0}: {1} version(s)", &[&primitive.label(), &count]));
                }
            }
            Err(error) => self.history.error = Some(error.to_string()),
        }
    }

    /// Reverts the selected history version as one undoable command.
    pub fn revert_history_version(&mut self) {
        let Some(primitive) = self.history.primitive else {
            return;
        };
        let Some(version) = self.history.selected_version().cloned() else {
            return;
        };
        match crate::history::revert_to_version(&mut self.editor, primitive, &version) {
            Ok(status) => {
                self.dirty = true;
                self.history.status = Some(status.clone());
                self.history.error = None;
                self.invalidate_caches();
                self.reload_tags();
                self.shell.set_status(status);
            }
            Err(error) => self.history.error = Some(error),
        }
    }

    /// Restores the tag rows ticked in the object history window onto the
    /// selected primitive as one undoable command (JOSM `RestorePropertyAction`).
    pub fn restore_history_tags(&mut self) {
        let Some(primitive) = self.history.primitive else {
            return;
        };
        let Some(version) = self.history.selected_version().cloned() else {
            return;
        };
        let keys = self.history.restorable_keys();
        match crate::history::restore_tags(&mut self.editor, primitive, &version, &keys) {
            Ok(status) => {
                self.dirty = true;
                self.history.status = Some(status.clone());
                self.history.error = None;
                self.invalidate_caches();
                self.reload_tags();
                self.shell.set_status(status);
            }
            Err(error) => self.history.error = Some(error),
        }
    }

    pub fn redo(&mut self) {
        let label = self.editor.redo_label().map(str::to_owned);
        if self.editor.redo() {
            self.after_history_change();
            self.dirty = true;
            self.shell.set_status(match label {
                Some(label) => self.shell.tf("Redid {0}", &[&label]),
                None => self.shell.t("Redo").to_owned(),
            });
        } else {
            self.shell.set_status(self.shell.t("Nothing to redo"));
        }
    }

    fn after_history_change(&mut self) {
        self.shell.selection.retain_existing(&self.editor.data);
        self.draft.cancel();
        self.drag = None;
        self.extrude = None;
        self.accuracy = None;
        self.parallel = None;
        self.transform = None;
        if let Some(id) = self.shell.relation_editor.target {
            match self.editor.data.relation(id) {
                Some(relation) => self.shell.relation_editor.reset(relation),
                None => self.shell.relation_editor.close(),
            }
        }
        self.reload_tags();
    }

    // ------------------------------------------------------------------
    // Editing
    // ------------------------------------------------------------------

    /// Deletes every selected primitive (one core command for the whole selection).
    pub fn delete_selection(&mut self) {
        self.delete_items(false);
    }

    /// Deletes the selection and every primitive that references it (Ctrl+Delete).
    pub fn delete_selection_with_references(&mut self) {
        self.delete_items(true);
    }

    fn delete_items(&mut self, with_references: bool) {
        let selected = self.shell.selection.items().to_vec();
        if selected.is_empty() {
            self.shell.set_status(self.shell.t("Nothing selected to delete"));
            return;
        }
        if !with_references {
            let relations = self.parent_relations(&selected);
            if !relations.is_empty() {
                self.shell.set_status(self.shell.tf("{0} object(s) are still in {1} relation(s); confirm the delete", &[&selected.len(), &relations.len()]));
                self.shell.delete_confirm = Some(crate::ui::DeleteRelationConfirm {
                    pending: selected,
                    with_references,
                    relations,
                });
                return;
            }
        }
        self.perform_delete(selected, with_references);
    }

    /// The relations that still contain any of `primitives`, with the name
    /// shown by the delete confirmation.
    pub fn parent_relations(&self, primitives: &[PrimitiveRef]) -> Vec<(i64, String)> {
        self.parent_groups(primitives)
            .into_iter()
            .filter_map(|group| {
                let relation = self
                    .editor
                    .data
                    .relation(group.relation)
                    .filter(|relation| !relation.deleted)?;
                let name = relation
                    .tags
                    .get("name")
                    .map(str::to_owned)
                    .unwrap_or_else(|| self.shell.t("unnamed relation").to_owned());
                Some((group.relation, name))
            })
            .collect()
    }

    /// The parent relations of `primitives`, grouped by relation and ordered
    /// by relation id. One row per relation, with each selected member's role.
    pub fn parent_groups(&self, primitives: &[PrimitiveRef]) -> Vec<ParentGroup> {
        let mut memberships = Vec::new();
        for primitive in primitives {
            for parent in self.editor.parents_of((*primitive).into()) {
                memberships.push(Membership {
                    primitive: *primitive,
                    relation: parent.relation,
                    role: parent.role,
                });
            }
        }
        ParentGroup::group(memberships)
    }

    /// Display data of one live relation.
    pub fn relation_summary(&self, id: i64) -> Option<RelationSummary> {
        let relation = self.editor.data.relation(id)?;
        if relation.deleted {
            return None;
        }
        Some(RelationSummary {
            id,
            name: relation.tags.get("name").map(str::to_owned),
            kind: relation.tags.get("type").map(str::to_owned),
            members: relation.members.len(),
        })
    }

    /// Confirms the pending delete from the relation warning.
    pub fn confirm_delete_relations(&mut self) {
        let Some(confirm) = self.shell.delete_confirm.take() else {
            return;
        };
        self.perform_delete(confirm.pending, confirm.with_references);
    }

    pub fn cancel_delete_relations(&mut self) {
        self.shell.delete_confirm = None;
        self.shell.set_status(self.shell.t("Delete cancelled"));
    }

    /// The PropertiesMembershipChoiceDialog choice: keep the objects and only
    /// remove their membership in the referring relations, as one undo step.
    pub fn remove_pending_from_relations(&mut self) {
        let Some(confirm) = self.shell.delete_confirm.take() else {
            return;
        };
        let items: Vec<rosm_core::Primitive> = confirm
            .pending
            .iter()
            .map(|primitive| (*primitive).into())
            .collect();
        match self.editor.detach_from_relations(&items) {
            Ok(count) => {
                self.dirty = true;
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Removed {0} relation membership(s); the objects stay", &[&count]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    fn perform_delete(&mut self, selected: Vec<PrimitiveRef>, with_references: bool) {
        let items: Vec<rosm_core::Primitive> =
            selected.iter().map(|primitive| (*primitive).into()).collect();
        let result = if with_references {
            self.editor.delete_with_references(&items)
        } else {
            self.editor.delete_detaching(&items, true)
        };
        match result {
            Ok(report) => {
                self.dirty = true;
                self.shell.selection.retain_existing(&self.editor.data);
                self.reload_tags();
                let mut message = format!("Deleted {} primitive(s)", report.deleted.len());
                if !report.changed_ways.is_empty() {
                    message.push_str(&format!(
                        ", updated {} way(s)",
                        report.changed_ways.len()
                    ));
                }
                if !report.changed_relations.is_empty() {
                    message.push_str(&format!(
                        ", updated {} relation(s)",
                        report.changed_relations.len()
                    ));
                }
                self.shell.set_status(message);
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Deletes one way segment (JOSM's Shift variant of the delete tool).
    pub fn delete_way_segment(&mut self, way: i64, segment: usize) {
        match self.editor.delete_way_segment(way, segment) {
            Ok(new_ways) => {
                self.dirty = true;
                self.shell.selection.retain_existing(&self.editor.data);
                self.reload_tags();
                let mut message = format!("Deleted a segment of way {way}");
                if let Some(new) = new_ways.first() {
                    message.push_str(&format!(" (way split, new way {new})"));
                }
                self.shell.set_status(message);
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Deletes one primitive, used by the delete tool.
    pub fn delete_primitive(&mut self, primitive: PrimitiveRef) {
        self.delete_one(primitive, false);
    }

    /// Deletes one primitive and its referrers, used by Ctrl+click of the delete tool.
    pub fn delete_primitive_with_references(&mut self, primitive: PrimitiveRef) {
        self.delete_one(primitive, true);
    }

    fn delete_one(&mut self, primitive: PrimitiveRef, with_references: bool) {
        if !with_references {
            let relations = self.parent_relations(&[primitive]);
            if !relations.is_empty() {
                self.shell.set_status(self.shell.tf("{0} is still in {1} relation(s); confirm the delete", &[&primitive.label(), &relations.len()]));
                self.shell.delete_confirm = Some(crate::ui::DeleteRelationConfirm {
                    pending: vec![primitive],
                    with_references,
                    relations,
                });
                return;
            }
        }
        let core: rosm_core::Primitive = primitive.into();
        let result = if with_references {
            self.editor.delete_with_references(&[core])
        } else {
            self.editor.delete_detaching(&[core], true)
        };
        match result {
            Ok(report) => {
                self.dirty = true;
                self.shell.selection.retain_existing(&self.editor.data);
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Deleted {0} primitive(s) starting at {1}", &[&report.deleted.len(), &primitive.label()]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    fn selected_ways(&self) -> Vec<i64> {
        self.shell
            .selection
            .items()
            .iter()
            .filter_map(|primitive| match primitive {
                PrimitiveRef::Way(id) => Some(*id),
                _ => None,
            })
            .collect()
    }

    fn selected_nodes(&self) -> Vec<i64> {
        self.shell
            .selection
            .items()
            .iter()
            .filter_map(|primitive| match primitive {
                PrimitiveRef::Node(id) => Some(*id),
                _ => None,
            })
            .collect()
    }

    fn selected_relations(&self) -> Vec<i64> {
        self.shell
            .selection
            .items()
            .iter()
            .filter_map(|primitive| match primitive {
                PrimitiveRef::Relation(id) => Some(*id),
                _ => None,
            })
            .collect()
    }

    /// Splits the selected way at the selected nodes (JOSM `SplitWayAction`).
    /// End nodes are ignored, as in JOSM.
    pub fn split_selected_way(&mut self) {
        let ways = self.selected_ways();
        if ways.len() != 1 {
            self.shell.set_status(self.shell.t("Select exactly one way and the node(s) to split it at"));
            return;
        }
        let way = ways[0];
        let Some(target) = self.editor.data.way(way) else {
            self.shell.set_status(self.shell.tf("Way {0} is not in the data", &[&way]));
            return;
        };
        let nodes = target.nodes.clone();
        let at_nodes: Vec<i64> = self
            .selected_nodes()
            .into_iter()
            .filter(|node| {
                nodes.contains(node)
                    && nodes.first() != Some(node)
                    && nodes.last() != Some(node)
            })
            .collect();
        if at_nodes.is_empty() {
            self.shell.set_status(self.shell.t("Select the node(s) on the way to split at"));
            return;
        }
        match self.editor.split_way(way, &at_nodes) {
            Ok(new_ways) => {
                self.dirty = true;
                self.select_split_chunks(way, &new_ways);
                self.shell.set_status(self.shell.tf("Split way {0} into {1} ways", &[&way, &(new_ways.len() + 1)]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Selects the original way and its new chunks after a split (JOSM keeps
    /// every chunk selected).
    fn select_split_chunks(&mut self, way: i64, new_ways: &[i64]) {
        let mut selection = vec![PrimitiveRef::Way(way)];
        selection.extend(new_ways.iter().map(|id| PrimitiveRef::Way(*id)));
        self.shell.selection.set_many(selection);
        self.reload_tags();
    }

    /// Split tool click on a node: splits the open way through it (JOSM
    /// `SplitMode`). A selected way wins when several ways use the node.
    pub fn split_at_node_from_mode(&mut self, node: i64) {
        let mut candidates: Vec<i64> = self
            .editor
            .data
            .ways
            .values()
            .filter(|way| {
                !way.deleted
                    && !way.is_closed()
                    && way.nodes.len() > 2
                    && way.nodes[1..way.nodes.len() - 1].contains(&node)
            })
            .map(|way| way.id)
            .collect();
        if candidates.is_empty() {
            self.shell.set_status(self.shell.tf("Node {0} is not in the middle of an open way", &[&node]));
            return;
        }
        let selected = self.selected_ways();
        let preferred: Vec<i64> = candidates
            .iter()
            .copied()
            .filter(|id| selected.contains(id))
            .collect();
        if !preferred.is_empty() {
            candidates = preferred;
        }
        if candidates.len() > 1 {
            self.shell.set_status(self.shell.tf("{0} ways use node {1} - select the one to split", &[&candidates.len(), &node]));
            return;
        }
        let way = candidates[0];
        match self.editor.split_way(way, &[node]) {
            Ok(new_ways) => {
                self.dirty = true;
                self.select_split_chunks(way, &new_ways);
                self.shell.set_status(self.shell.tf("Split way {0} at node {1}", &[&way, &node]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Split tool click on a segment: inserts a node at the clicked point and
    /// splits the way there as one command (JOSM `SplitMode`).
    pub fn split_at_segment_from_mode(
        &mut self,
        way: i64,
        segment: usize,
        lat: f64,
        lon: f64,
    ) {
        if self
            .editor
            .data
            .way(way)
            .is_some_and(|target| target.is_closed())
        {
            self.shell.set_status(self.shell.t("Splitting closed ways is not supported yet"));
            return;
        }
        let position = self
            .editor
            .data
            .way(way)
            .and_then(|target| {
                let first = target.nodes.get(segment)?;
                let second = target.nodes.get(segment + 1)?;
                let a = self.editor.data.node(*first)?;
                let b = self.editor.data.node(*second)?;
                Some(crate::map::closest_point_on_segment(
                    (a.lat, a.lon),
                    (b.lat, b.lon),
                    (lat, lon),
                ))
            })
            .unwrap_or((lat, lon));
        match self
            .editor
            .split_way_at_segment(way, segment, position.0, position.1)
        {
            Ok(new_ways) => {
                self.dirty = true;
                self.select_split_chunks(way, &new_ways);
                self.shell.set_status(self.shell.tf("Split way {0} at segment {1} into {2} ways", &[&way, &segment, &(new_ways.len() + 1)]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Combines the selected ways into one (JOSM `CombineWayAction`).
    pub fn combine_selected_ways(&mut self) {
        let ways = self.selected_ways();
        if ways.len() < 2 {
            self.shell.set_status(self.shell.t("Select at least two ways to combine"));
            return;
        }
        match self.editor.combine_ways(&ways) {
            Ok(target) => {
                self.dirty = true;
                self.shell.selection.set(PrimitiveRef::Way(target));
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Combined {0} ways into way {1}", &[&ways.len(), &target]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Reverses every selected way, including JOSM's directional tag corrections.
    pub fn reverse_selected_ways(&mut self) {
        let ways = self.selected_ways();
        if ways.is_empty() {
            self.shell.set_status(self.shell.t("Select at least one way to reverse"));
            return;
        }
        let mut reversed = 0;
        let mut error = None;
        for way in &ways {
            match self.editor.reverse_way(*way) {
                Ok(()) => reversed += 1,
                Err(err) => error = Some(err.to_string()),
            }
        }
        if reversed > 0 {
            self.dirty = true;
            self.reload_tags();
        }
        match error {
            Some(error) => self.shell.set_status(error),
            None => self.shell.set_status(self.shell.tf("Reversed {0} way(s)", &[&reversed])),
        }
    }

    /// Merges the selected nodes into the first selected one (JOSM `MergeNodesAction`).
    pub fn merge_selected_nodes(&mut self) {
        let nodes = self.selected_nodes();
        if nodes.len() < 2 {
            self.shell.set_status(self.shell.t("Select at least two nodes to merge"));
            return;
        }
        let target = nodes[0];
        match self.editor.merge_nodes(target, &nodes[1..]) {
            Ok(()) => {
                self.dirty = true;
                self.shell.selection.set(PrimitiveRef::Node(target));
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Merged {0} nodes into node {1}", &[&nodes.len(), &target]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// One undoable move command for a finished node drag. Every selected node
    /// follows the dragged one by the same geographic delta (JOSM `MoveAction`).
    ///
    /// The delta is the pointer's movement since the press, converted to
    /// geography - the same delta the preview drew in screen space. It must
    /// not be measured from the anchor node: pressing a way segment away from
    /// its nodes would then snap the first node onto the pointer.
    pub fn commit_drag(&mut self, rect: egui::Rect) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        if drag.delta().length() < 2.0 {
            self.shell.set_status(self.shell.t("Drag a selected object to move it"));
            return;
        }
        let (start_lat, start_lon) = self.map.lat_lon_at(rect, drag.start);
        let (lat, lon) = self.map.lat_lon_at(rect, drag.current);
        let (dlat, dlon) = (lat - start_lat, lon - start_lon);
        // The drag target moves first, then every selected node and every
        // node of a selected way.
        let mut ids: Vec<i64> = drag.nodes.clone();
        for primitive in self.shell.selection.items() {
            match primitive {
                PrimitiveRef::Node(id) => ids.push(*id),
                PrimitiveRef::Way(id) => {
                    if let Some(way) = self.editor.data.way(*id) {
                        ids.extend(way.nodes.iter().copied());
                    }
                }
                PrimitiveRef::Relation(_) => {}
            }
        }
        ids.sort_unstable();
        ids.dedup();
        let mut moves = Vec::new();
        for id in ids {
            if let Some(node) = self.editor.data.node(id) {
                moves.push((id, node.lat + dlat, node.lon + dlon));
            }
        }
        self.move_nodes_to(&moves);
    }

    /// Ends a rubber-band drag: selects every node and way fully inside the
    /// box (Shift adds, Ctrl removes).
    pub fn finish_select_box(&mut self, rect: egui::Rect) {
        let Some(select_box) = self.select_box.take() else {
            return;
        };
        let area = select_box.rect();
        if area.width() < 2.0 && area.height() < 2.0 {
            return;
        }
        let screen = |lat: f64, lon: f64| self.map.screen_pos(rect, lat, lon);
        let inside = |pos: egui::Pos2| area.contains(pos);
        let mut found: Vec<PrimitiveRef> = Vec::new();
        for node in self.editor.data.nodes.values().filter(|node| !node.deleted) {
            if inside(screen(node.lat, node.lon)) {
                found.push(PrimitiveRef::Node(node.id));
            }
        }
        for way in self.editor.data.ways.values().filter(|way| !way.deleted) {
            // Fully inside: every node of the way is in the box.
            if way.nodes.is_empty() {
                continue;
            }
            if way.nodes.iter().all(|id| {
                self.editor
                    .data
                    .node(*id)
                    .is_some_and(|node| inside(screen(node.lat, node.lon)))
            }) {
                found.push(PrimitiveRef::Way(way.id));
            }
        }
        if select_box.subtractive {
            for primitive in found {
                self.shell.selection.remove(primitive);
            }
        } else if select_box.additive {
            let mut items = self.shell.selection.items().to_vec();
            for primitive in found {
                if !items.contains(&primitive) {
                    items.push(primitive);
                }
            }
            self.shell.selection.set_many(items);
        } else {
            self.shell.selection.set_many(found);
        }
        self.ensure_tags();
        self.shell.set_status(self.shell.tf("{0} primitives selected", &[&self.shell.selection.len()]));
    }

    /// Middle-click in the select mode: shows the properties (tags and
    /// membership) of the object under the pointer, or of the selection when
    /// the clicked object is already selected.
    pub fn open_properties_at(&mut self, rect: egui::Rect, pos: egui::Pos2) {
        if let Some(hit) = self.map.hit_test(rect, pos, &self.editor.data)
            && !self.shell.selection.contains(hit)
        {
            self.shell.selection.set(hit);
            self.ensure_tags();
        }
        self.open_inspect();
    }

    /// Snaps a position for the Accuracy tool: a nearby node wins, then the
    /// nearest way segment, otherwise the raw position.
    pub fn snap_position(
        &self,
        node: i64,
        lat: f64,
        lon: f64,
        tolerance: f64,
    ) -> (f64, f64, Option<PrimitiveRef>) {
        let mut best_node: Option<(f64, i64, f64, f64)> = None;
        for candidate in self.editor.data.nodes.values().filter(|node| !node.deleted) {
            if candidate.id == node {
                continue;
            }
            let distance = ((candidate.lat - lat).powi(2) + (candidate.lon - lon).powi(2)).sqrt();
            if distance <= tolerance
                && best_node.is_none_or(|(best, _, _, _)| distance < best)
            {
                best_node = Some((distance, candidate.id, candidate.lat, candidate.lon));
            }
        }
        if let Some((_, id, lat, lon)) = best_node {
            return (lat, lon, Some(PrimitiveRef::Node(id)));
        }
        if let Some((way, _, (slat, slon))) = self.map.nearest_segment_to(
            (lat, lon),
            &self.editor.data,
            None,
            Some(node),
        ) {
            let distance = ((slat - lat).powi(2) + (slon - lon).powi(2)).sqrt();
            if distance <= tolerance {
                return (slat, slon, Some(PrimitiveRef::Way(way)));
            }
        }
        (lat, lon, None)
    }

    /// One finished accuracy drag: place the node at the snapped position.
    pub fn commit_accuracy(&mut self, rect: egui::Rect) {
        let Some(drag) = self.accuracy.take() else {
            return;
        };
        if drag.delta().length() < 2.0 {
            self.shell.set_status(self.shell.t("Drag a way node to place it precisely"));
            return;
        }
        let (lat, lon) = self.map.lat_lon_at(rect, drag.current);
        let tolerance = self.screen_tolerance(rect, drag.current, 12.0);
        let (lat, lon, snapped) = self.snap_position(drag.node, lat, lon, tolerance);
        self.move_node_to(drag.node, lat, lon);
        if let Some(snapped) = snapped {
            self.shell.set_status(self.shell.tf("Placed node {0} on {1}", &[&drag.node, &snapped.label()]));
        }
    }

    /// A screen distance in pixels as a tolerance in degrees.
    pub fn screen_tolerance(&self, rect: egui::Rect, pos: egui::Pos2, pixels: f32) -> f64 {
        let (lat0, lon0) = self.map.lat_lon_at(rect, pos);
        let (lat1, lon1) = self.map.lat_lon_at(rect, pos + egui::vec2(pixels, 0.0));
        (lat1 - lat0).abs().max((lon1 - lon0).abs())
    }

    /// Moves a node to the snapped position around `lat`/`lon` (script and
    /// tests; the accuracy tool uses the same snapping with a screen tolerance).
    pub fn accuracy_move_node(&mut self, node: i64, lat: f64, lon: f64) {
        let (lat, lon, snapped) = self.snap_position(node, lat, lon, 2e-5);
        self.move_node_to(node, lat, lon);
        if let Some(snapped) = snapped {
            self.shell.set_status(self.shell.tf("Placed node {0} on {1}", &[&node, &snapped.label()]));
        }
    }

    /// One finished parallel drag: offset the way by the drag distance.
    pub fn commit_parallel(&mut self, rect: egui::Rect) {
        let Some(drag) = self.parallel.take() else {
            return;
        };
        if drag.delta().length() < 2.0 {
            self.shell.set_status(self.shell.t("Drag a way sideways to create a parallel copy"));
            return;
        }
        let (lat0, lon0) = self.map.lat_lon_at(rect, drag.start);
        let (lat1, lon1) = self.map.lat_lon_at(rect, drag.current);
        self.parallel_way_at(drag.way, lat1 - lat0, lon1 - lon0);
    }

    /// Creates a parallel copy of a way as one undoable command.
    pub fn parallel_way_at(&mut self, way: i64, dlat: f64, dlon: f64) {
        match self.editor.parallel_way(way, dlat, dlon) {
            Ok(id) => {
                self.dirty = true;
                self.shell.selection.set(PrimitiveRef::Way(id));
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Created parallel way {0} of way {1}", &[&id, &way]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Starts an extrude drag on the way segment under the pointer.
    /// `interact_pos` is egui's press position, which can be `None` even when
    /// the press hit the segment; `hover_pos` is the fallback. Returns whether
    /// a drag began.
    pub fn begin_extrude(
        &mut self,
        rect: egui::Rect,
        interact_pos: Option<egui::Pos2>,
        hover_pos: Option<egui::Pos2>,
    ) -> bool {
        let Some(pos) = interact_pos.or(hover_pos) else {
            return false;
        };
        let Some((way, segment)) = self.map.hit_test_segment(rect, pos, &self.editor.data) else {
            return false;
        };
        self.extrude = Some(crate::tools::ExtrudeDrag::new(way, segment, pos));
        self.shell
            .set_status(self.shell.t("Drag to extrude; Ctrl or Shift frees the angle"));
        true
    }

    /// One finished extrude drag: the geographic offset of the segment.
    /// `angle_lock` keeps the drag perpendicular to the segment; it is on by
    /// default and turned off while Ctrl or Shift is held.
    pub fn commit_extrude(&mut self, rect: egui::Rect, angle_lock: bool) {
        let Some(mut drag) = self.extrude.take() else {
            return;
        };
        drag.angle_lock = angle_lock;
        let normal = self
            .extrude_segment_normal(rect, drag.way, drag.segment)
            .unwrap_or(egui::Vec2::new(0.0, -1.0));
        let delta = drag.constrained_delta(normal);
        if drag.delta().length() < 2.0 || delta.length() < 2.0 {
            self.shell.set_status(self.shell.t(
                "Drag a way segment to extrude it; Ctrl or Shift frees the angle",
            ));
            return;
        }
        let (lat0, lon0) = self.map.lat_lon_at(rect, drag.start);
        let (lat1, lon1) = self.map.lat_lon_at(rect, drag.start + delta);
        self.extrude_segment_at(drag.way, drag.segment, lat1 - lat0, lon1 - lon0);
    }

    /// The unit normal of one way segment in screen space, pointing to the
    /// segment's left side; the perpendicular extrude projects onto it.
    pub fn extrude_segment_normal(
        &self,
        rect: egui::Rect,
        way: i64,
        segment: usize,
    ) -> Option<egui::Vec2> {
        let (a, b) = self.extrude_segment_points(rect, way, segment)?;
        let direction = b - a;
        let length = direction.length();
        if length < 1e-3 {
            return None;
        }
        Some(egui::Vec2::new(-direction.y / length, direction.x / length))
    }

    /// The screen endpoints of one way segment.
    pub fn extrude_segment_points(
        &self,
        rect: egui::Rect,
        way: i64,
        segment: usize,
    ) -> Option<(egui::Pos2, egui::Pos2)> {
        let way = self.editor.data.way(way)?;
        let len = way.nodes.len();
        if len < 2 || segment >= len {
            return None;
        }
        let first = way.nodes[segment];
        let second = way.nodes.get(segment + 1).copied().unwrap_or(way.nodes[0]);
        let a = self.editor.data.node(first)?;
        let b = self.editor.data.node(second)?;
        Some((
            self.map.screen_pos(rect, a.lat, a.lon),
            self.map.screen_pos(rect, b.lat, b.lon),
        ))
    }

    /// Extrudes one segment by a geographic delta as one undoable command.
    pub fn extrude_segment_at(&mut self, way: i64, segment: usize, dlat: f64, dlon: f64) {
        match self.editor.extrude_segment(way, segment, dlat, dlon) {
            Ok((first, second)) => {
                self.dirty = true;
                self.shell.selection.set(PrimitiveRef::Way(way));
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Extruded segment {0} of way {1} (new nodes {2}, {3})", &[&segment, &way, &first, &second]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    pub fn move_node_to(&mut self, id: i64, lat: f64, lon: f64) {
        match self.editor.move_node(id, lat, lon) {
            Ok(()) => {
                self.dirty = true;
                self.shell.set_status(self.shell.tf("Moved node {0}", &[&id]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Moves several nodes as one undoable command (JOSM `MoveCommand`).
    pub fn move_nodes_to(&mut self, moves: &[(i64, f64, f64)]) {
        match self.editor.move_nodes(moves) {
            Ok(()) => {
                self.dirty = true;
                self.shell.set_status(self.shell.tf("Moved {0} node(s)", &[&moves.len()]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Every node a transform acts on: the selected nodes plus the nodes of
    /// every selected way (JOSM's `AllNodesVisitor`).
    fn transform_nodes(&self) -> Vec<i64> {
        let mut nodes = self.selected_nodes();
        for way in self.selected_ways() {
            if let Some(target) = self.editor.data.way(way) {
                nodes.extend(target.nodes.iter().copied());
            }
        }
        nodes.sort_unstable();
        nodes.dedup();
        nodes
    }

    /// Screen-space centre of the nodes a transform would move.
    pub fn selection_pivot(&self, rect: egui::Rect) -> Option<egui::Pos2> {
        let nodes = self.transform_nodes();
        let mut sum = egui::Vec2::ZERO;
        let mut count = 0;
        for id in &nodes {
            if let Some(node) = self.editor.data.node(*id) {
                sum += self.map.screen_pos(rect, node.lat, node.lon).to_vec2();
                count += 1;
            }
        }
        (count > 0).then(|| (sum / count as f32).to_pos2())
    }

    /// Mirrors the selection east-west (JOSM `MirrorAction`, Shift+M).
    pub fn mirror_selection(&mut self) {
        let nodes = self.transform_nodes();
        match self.editor.mirror_nodes(&nodes) {
            Ok(moved) => {
                if moved > 0 {
                    self.dirty = true;
                    self.reload_tags();
                }
                self.shell.set_status(self.shell.tf("Mirrored {0} node(s)", &[&moved]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Rotates the selection around its centre (JOSM `RotateCommand`).
    pub fn rotate_selection(&mut self, degrees: f64) {
        let nodes = self.transform_nodes();
        match self.editor.rotate_nodes(&nodes, degrees) {
            Ok(moved) => {
                if moved > 0 {
                    self.dirty = true;
                    self.reload_tags();
                }
                self.shell.set_status(format!(
                    "{} {moved} node(s) by {degrees:.1}°",
                    self.shell.t("Rotated")
                ));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Scales the selection around its centre (JOSM `ScaleCommand`).
    pub fn scale_selection(&mut self, factor: f64) {
        let nodes = self.transform_nodes();
        match self.editor.scale_nodes(&nodes, factor) {
            Ok(moved) => {
                if moved > 0 {
                    self.dirty = true;
                    self.reload_tags();
                }
                self.shell
                    .set_status(format!(
                        "{} {moved} node(s) by {factor:.2}×",
                        self.shell.t("Scaled")
                    ));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// One finished rotate/scale drag: applies it as one undoable command.
    pub fn commit_transform(&mut self) {
        let Some(drag) = self.transform.take() else {
            return;
        };
        if drag.delta().length() < 2.0 {
            self.shell.set_status(self.shell.t("Drag around the selection to rotate or scale it"));
            return;
        }
        match drag.kind {
            TransformKind::Rotate => self.rotate_selection(drag.angle_degrees()),
            TransformKind::Scale => self.scale_selection(drag.scale_factor()),
        }
    }

    /// The paint-time preview of a rotate/scale drag, in screen-space offsets.
    pub fn transform_preview(
        &self,
        drag: &TransformDrag,
        rect: egui::Rect,
    ) -> MovePreview {
        let angle = drag.angle_degrees().to_radians();
        let factor = drag.scale_factor() as f32;
        let mut offsets = Vec::new();
        for id in self.transform_nodes() {
            let Some(node) = self.editor.data.node(id) else {
                continue;
            };
            let pos = self.map.screen_pos(rect, node.lat, node.lon);
            let delta = pos - drag.pivot;
            let moved = match drag.kind {
                // Screen y points down, so this is the visual clockwise turn.
                TransformKind::Rotate => egui::vec2(
                    angle.cos() as f32 * delta.x - angle.sin() as f32 * delta.y,
                    angle.sin() as f32 * delta.x + angle.cos() as f32 * delta.y,
                ),
                TransformKind::Scale => delta * factor,
            };
            offsets.push((id, moved - delta));
        }
        MovePreview { offsets }
    }

    /// Moves every selected node by the same geographic delta.
    pub fn move_selection_by(&mut self, dlat: f64, dlon: f64) {
        let moves: Vec<(i64, f64, f64)> = self
            .shell
            .selection
            .items()
            .iter()
            .filter_map(|primitive| match primitive {
                PrimitiveRef::Node(id) => self
                    .editor
                    .data
                    .node(*id)
                    .map(|node| (*id, node.lat + dlat, node.lon + dlon)),
                _ => None,
            })
            .collect();
        if moves.is_empty() {
            self.shell.set_status(self.shell.t("Select at least one node to move"));
            return;
        }
        self.move_nodes_to(&moves);
    }

    /// Moves the selected nodes so the first one lands exactly on `lat`/`lon`
    /// (JOSM `MoveNodeAction` with `LatLonDialog`); the rest keep their offset.
    /// Returns whether the coordinates were valid and applied.
    pub fn set_selection_coordinates(&mut self, lat: f64, lon: f64) -> bool {
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            self.shell.set_status(self.shell.t("Latitude must be -90..90 and longitude -180..180"));
            return false;
        }
        let Some(first) = self.shell.selection.items().iter().find_map(|primitive| match primitive {
            PrimitiveRef::Node(id) => Some(*id),
            _ => None,
        }) else {
            self.shell.set_status(self.shell.t("Select at least one node to move"));
            return false;
        };
        let Some(node) = self.editor.data.node(first) else {
            self.shell.set_status(self.shell.tf("Node {0} is not in the data", &[&first]));
            return false;
        };
        let (dlat, dlon) = (lat - node.lat, lon - node.lon);
        let moves: Vec<(i64, f64, f64)> = self
            .shell
            .selection
            .items()
            .iter()
            .filter_map(|primitive| match primitive {
                PrimitiveRef::Node(id) => self
                    .editor
                    .data
                    .node(*id)
                    .map(|node| (*id, node.lat + dlat, node.lon + dlon)),
                _ => None,
            })
            .collect();
        self.move_nodes_to(&moves);
        true
    }

    /// Aligns the selected nodes in a line (`in_line`) or on a circle, as one
    /// undoable command (JOSM `AlignInLineAction` / `AlignInCircleAction`).
    pub fn align_selected_nodes(&mut self, in_line: bool) {
        let nodes = self.selected_nodes();
        if nodes.len() < 3 {
            self.shell.set_status(self.shell.t("Select at least three nodes to align"));
            return;
        }
        let result = if in_line {
            self.editor.align_in_line(&nodes)
        } else {
            self.editor.align_in_circle(&nodes)
        };
        match result {
            Ok(moved) => {
                self.dirty = true;
                self.reload_tags();
                let action = self.shell.t(if moved > 0 { "Aligned" } else { "Checked" });
                let shape = self.shell.t(if in_line { "a line" } else { "a circle" });
                self.shell.set_status(self.shell.tf(
                    "{0} {1} node(s) in {2}",
                    &[&action, &nodes.len(), &shape],
                ));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Creates a circle through two or three selected nodes, or replaces the
    /// nodes of one selected way (JOSM `CreateCircleAction`, Shift+O).
    pub fn create_circle_from_selection(&mut self) {
        let nodes = self.selected_nodes();
        let ways = self.selected_ways();
        let (circle_nodes, replace) = if nodes.is_empty() && ways.len() == 1 {
            let way = ways[0];
            let Some(target) = self.editor.data.way(way) else {
                self.shell.set_status(self.shell.tf("Way {0} is not in the data", &[&way]));
                return;
            };
            (target.nodes.clone(), Some(way))
        } else if ways.is_empty() && (2..=3).contains(&nodes.len()) {
            (nodes, None)
        } else {
            self.shell.set_status(self.shell.t("Select exactly two or three nodes, or one way with two or three nodes"));
            return;
        };
        match self.editor.create_circle(&circle_nodes, replace) {
            Ok(id) => {
                self.dirty = true;
                self.shell.selection.set(PrimitiveRef::Way(id));
                self.reload_tags();
                let count = self
                    .editor
                    .data
                    .way(id)
                    .map(|way| way.nodes.len().saturating_sub(1))
                    .unwrap_or(0);
                self.shell.set_status(self.shell.tf("Created circle way {0} with {1} nodes", &[&id, &count]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Distributes the selected nodes evenly along a line, or along one
    /// selected way (JOSM `DistributeAction`, Shift+B).
    pub fn distribute_selection(&mut self) {
        let nodes = self.selected_nodes();
        let ways = self.selected_ways();
        let result = if ways.len() == 1 && nodes.len() <= 2 {
            self.editor.distribute_along_way(ways[0], &nodes)
        } else if ways.is_empty() && nodes.len() >= 3 {
            self.editor.distribute_nodes(&nodes)
        } else {
            self.shell.set_status(self.shell.t("Select three nodes, or one way with at most two of its nodes"));
            return;
        };
        match result {
            Ok(moved) => {
                if moved > 0 {
                    self.dirty = true;
                    self.reload_tags();
                }
                self.shell.set_status(self.shell.tf("Distributed {0} node(s) evenly", &[&moved]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Opens the Simplify way dialog for the selected ways (JOSM
    /// `SimplifyWayAction`, Shift+Y, which asks for the maximum error).
    pub fn open_simplify_dialog(&mut self) {
        if self.selected_ways().is_empty() {
            self.shell.set_status(self.shell.t("Select at least one way to simplify"));
            return;
        }
        self.shell.simplify_dialog = true;
        self.shell.set_status(self.shell.t("Enter the maximum error in meters and simplify"));
    }

    /// Applies the Simplify way dialog's threshold.
    pub fn apply_simplify_dialog(&mut self) {
        match self.shell.simplify_error.trim().parse::<f64>() {
            Ok(threshold) if threshold > 0.0 => {
                self.simplify_selected_ways(threshold);
                self.shell.simplify_dialog = false;
            }
            _ => self.shell.set_status(self.shell.t("The maximum error must be a positive number")),
        }
    }

    /// Simplifies every selected way with Douglas-Peucker (JOSM
    /// `SimplifyWayAction`), one undoable command per way.
    pub fn simplify_selected_ways(&mut self, threshold: f64) {
        let ways = self.selected_ways();
        if ways.is_empty() {
            self.shell.set_status(self.shell.t("Select at least one way to simplify"));
            return;
        }
        let mut removed = 0;
        let mut changed = 0;
        let mut error = None;
        for way in &ways {
            match self.editor.simplify_way(*way, threshold) {
                Ok(count) => {
                    removed += count;
                    if count > 0 {
                        changed += 1;
                    }
                }
                Err(err) => error = Some(err.to_string()),
            }
        }
        if changed > 0 {
            self.dirty = true;
            self.reload_tags();
        }
        match error {
            Some(error) => self.shell.set_status(error),
            None => self.shell.set_status(self.shell.tf("Simplified {0} way(s), removed {1} node(s)", &[&changed, &removed])),
        }
    }

    /// Turns the selected closed ways into a multipolygon relation (JOSM
    /// `CreateMultipolygonAction`, Ctrl+B).
    pub fn create_multipolygon_from_selection(&mut self) {
        let ways = self.selected_ways();
        if ways.is_empty() {
            self.shell.set_status(self.shell.t("Select at least one closed way to create a multipolygon"));
            return;
        }
        match self.editor.create_multipolygon(&ways) {
            Ok(id) => {
                self.dirty = true;
                self.shell.selection.set(PrimitiveRef::Relation(id));
                self.reload_tags();
                let members = self
                    .editor
                    .data
                    .relation(id)
                    .map(|relation| relation.members.len())
                    .unwrap_or(0);
                self.shell.set_status(self.shell.tf("Created multipolygon relation {0} with {1} member(s)", &[&id, &members]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Recomputes the roles of the selected multipolygon relation, adding the
    /// selected ways (JOSM `CreateMultipolygonAction` update mode,
    /// Ctrl+Shift+B).
    pub fn update_multipolygon_from_selection(&mut self) {
        let Some(relation) = self.selected_multipolygon_relation() else {
            self.shell.set_status(self.shell.t("Select the ways of one multipolygon relation to update it"));
            return;
        };
        let ways = self.selected_ways();
        match self.editor.update_multipolygon(relation, &ways) {
            Ok(0) => self.shell.set_status(self.shell.t("The multipolygon is already up to date")),
            Ok(members) => {
                self.dirty = true;
                self.invalidate_caches();
                self.shell.selection.set(PrimitiveRef::Relation(relation));
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Updated multipolygon relation {0} ({1} member(s))", &[&relation, &members]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Whether the update-multipolygon action has an unambiguous target.
    pub fn can_update_multipolygon(&self) -> bool {
        self.selected_multipolygon_relation().is_some()
    }

    /// The one multipolygon relation implicated by the selection, JOSM's
    /// `CreateMultipolygonAction.getSelectedMultipolygonRelation`.
    fn selected_multipolygon_relation(&self) -> Option<i64> {
        let relations = self.selected_relations();
        if let [relation] = relations.as_slice() {
            if self
                .editor
                .data
                .relation(*relation)
                .is_some_and(|relation| relation.tags.get("type") == Some("multipolygon"))
            {
                return Some(*relation);
            }
            return None;
        }
        let mut candidate = None;
        for way in self.selected_ways() {
            for relation in self.editor.data.relations.values().filter(|relation| {
                !relation.deleted
                    && relation.tags.get("type") == Some("multipolygon")
                    && relation
                        .members
                        .iter()
                        .any(|member| member.kind == "way" && member.id == way)
            }) {
                if candidate.is_some_and(|id| id != relation.id) {
                    return None;
                }
                candidate = Some(relation.id);
            }
        }
        candidate
    }

    /// Closes the selected open way by repeating its first node (JOSM's draw
    /// mode close, offered as a direct action too).
    pub fn close_selected_way(&mut self) {
        let ways = self.selected_ways();
        let [way] = ways.as_slice() else {
            self.shell.set_status(self.shell.t("Select exactly one open way to close"));
            return;
        };
        match self.editor.close_way(*way) {
            Ok(()) => {
                self.dirty = true;
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Closed way {0}", &[&way]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Whether the toolbar's Close action can run.
    pub fn can_close_way(&self) -> bool {
        let ways = self.selected_ways();
        ways.len() == 1
            && self
                .editor
                .data
                .way(ways[0])
                .is_some_and(|way| !way.is_closed() && way.nodes.len() >= 3)
    }

    /// Whether the toolbar's Split action can run.
    pub fn can_split_way(&self) -> bool {
        let ways = self.selected_ways();
        let [way] = ways.as_slice() else {
            return false;
        };
        let Some(target) = self.editor.data.way(*way) else {
            return false;
        };
        self.selected_nodes().iter().any(|node| {
            target.nodes.contains(node)
                && target.nodes.first() != Some(node)
                && target.nodes.last() != Some(node)
        })
    }

    pub fn can_combine_ways(&self) -> bool {
        self.selected_ways().len() >= 2
    }

    pub fn can_reverse_ways(&self) -> bool {
        !self.selected_ways().is_empty()
    }

    pub fn can_mirror_selection(&self) -> bool {
        !self.transform_nodes().is_empty()
    }

    /// Joins the selected closed ways and multipolygons into their union
    /// (JOSM `JoinAreasAction`, Shift+J).
    pub fn join_areas_from_selection(&mut self) {
        let ways = self.selected_ways();
        let relations = self.selected_relations();
        if ways.is_empty() && relations.is_empty() {
            self.shell.set_status(self.shell.t("Select closed ways or multipolygons to join"));
            return;
        }
        match self.editor.join_areas(&ways, &relations) {
            Ok(report) => {
                self.dirty = true;
                self.shell.selection.set_many(
                    report
                        .ways
                        .iter()
                        .map(|id| PrimitiveRef::Way(*id))
                        .collect::<Vec<_>>(),
                );
                self.reload_tags();
                let relation = report
                    .relation
                    .map(|id| format!(" (multipolygon {id})"))
                    .unwrap_or_default();
                self.shell.set_status(self.shell.tf("Joined areas into {0} way(s){1}", &[&report.ways.len(), &relation]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Squares up the selection (JOSM `OrthogonalizeAction`, Q): the selected
    /// ways, with up to two selected nodes fixing the direction, or a selection
    /// of more than two nodes alone.
    pub fn orthogonalize_selected_ways(&mut self) {
        if !self.selected_relations().is_empty() {
            self.shell.set_status(self.shell.t("Selection must consist only of ways and nodes."));
            return;
        }
        let ways = self.selected_ways();
        let nodes = self.selected_nodes();
        match self.editor.orthogonalize(&ways, &nodes) {
            Ok(moved) => {
                self.dirty = true;
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Orthogonalized the selection, moved {0} node(s)", &[&moved]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Selects every live node of a way (script and tests helper).
    pub fn select_way_nodes(&mut self, way: i64) {
        let Some(target) = self.editor.data.way(way).filter(|way| !way.deleted) else {
            self.shell.set_status(self.shell.tf("Way {0} is not in the data", &[&way]));
            return;
        };
        let nodes: Vec<PrimitiveRef> = target
            .nodes
            .iter()
            .filter(|node| self.editor.data.node(**node).is_some_and(|n| !n.deleted))
            .map(|node| PrimitiveRef::Node(*node))
            .collect();
        let count = nodes.len();
        self.shell.selection.set_many(nodes);
        self.reload_tags();
        self.shell.set_status(self.shell.tf("Selected {0} node(s) of way {1}", &[&count, &way]));
    }

    /// Continues the draft along the selected way (JOSM `FollowLineAction`,
    /// Shift+F): the way must be open and the draft must end on one of its
    /// endpoints; its nodes are appended in that direction.
    pub fn follow_line(&mut self) {
        let Some(last) = self.draft.nodes.last().copied() else {
            self.shell.set_status(self.shell.t("Start drawing before following a line"));
            return;
        };
        let ways = self.selected_ways();
        let [way] = ways.as_slice() else {
            self.shell.set_status(self.shell.t("Select exactly one way to follow"));
            return;
        };
        let Some(target) = self.editor.data.way(*way).filter(|way| !way.deleted) else {
            self.shell.set_status(self.shell.tf("Way {0} is not in the data", &[&way]));
            return;
        };
        if target.is_closed() {
            self.shell.set_status(self.shell.t("A closed way cannot be followed"));
            return;
        }
        let nodes = target.nodes.clone();
        let sequence: Vec<i64> = if nodes.first() == Some(&last) {
            nodes[1..].to_vec()
        } else if nodes.last() == Some(&last) {
            nodes[..nodes.len() - 1].iter().rev().copied().collect()
        } else {
            self.shell.set_status(self.shell.t("The draft must end on the first or last node of the way to follow"));
            return;
        };
        let mut added = 0;
        for node in sequence {
            if self.draft.push(node) {
                added += 1;
            }
        }
        self.shell.set_status(self.shell.tf("Followed way {0} with {1} node(s) - Enter finishes, Esc ends and keeps the way", &[&way, &added]));
    }

    /// Starts extending a way explicitly (script and tests); cancels any draft.
    pub fn start_way_extension(&mut self, way: i64, at_start: bool) {
        self.draft.cancel();
        match self.editor.data.way(way).filter(|target| !target.deleted) {
            Some(target) if self.draft.start_from_way(target, at_start) => {
                self.shell.selection.set(PrimitiveRef::Way(way));
                let end = self.shell.t(if at_start { "start" } else { "end" });
                self.shell.set_status(self.shell.tf(
                    "Extending way {0} from its {1}",
                    &[&way, &end],
                ));
            }
            Some(_) => self.shell.set_status(self.shell.tf("Way {0} needs at least two nodes", &[&way])),
            None => self.shell.set_status(self.shell.tf("Way {0} is not in the data", &[&way])),
        }
    }

    /// Starts extending the selected way when the draw tool begins a draft
    /// (JOSM's `findNodeToContinueFrom`).
    fn begin_way_extension(&mut self) {
        if self.draft.is_active() {
            return;
        }
        let Some(PrimitiveRef::Way(id)) = self.shell.selection.single() else {
            return;
        };
        if let Some(way) = self.editor.data.way(id).filter(|way| !way.deleted) {
            if self.draft.start_from_way(way, false) {
                self.shell.set_status(self.shell.tf("Extending way {0} - click nodes, Enter finishes, Esc ends and keeps the way", &[&id]));
            }
        }
    }

    /// Starts extending the one way that ends at `node`, so clicking an
    /// existing way's end continues it instead of starting a new way (JOSM's
    /// `findNodeToContinueFrom`). Two ways ending there are ambiguous and
    /// start a new way instead. Returns whether an extension was started.
    fn begin_extension_at_node(&mut self, node: i64) -> bool {
        if self.draft.is_active() {
            return false;
        }
        let Some(way_id) = crate::tools::way_to_continue(&self.editor.data, node) else {
            return false;
        };
        let Some(way) = self.editor.data.way(way_id) else {
            return false;
        };
        let at_start = way.nodes.first() == Some(&node);
        if self.draft.start_from_way(way, at_start) {
            self.shell.selection.set(PrimitiveRef::Way(way_id));
            let end = self.shell.t(if at_start { "start" } else { "end" });
            self.shell.set_status(self.shell.tf(
                "Extending way {0} from its {1} - click nodes, Enter finishes, Esc ends and keeps the way",
                &[&way_id, &end],
            ));
            return true;
        }
        false
    }

    /// Switches the extension to the other end when the clicked node is the
    /// opposite endpoint of the way being extended and nothing was added yet.
    fn switch_extension_end(&mut self, node: i64) -> bool {
        let Some(extension) = self.draft.extension() else {
            return false;
        };
        if self.draft.nodes.len() != 1 {
            return false;
        }
        let Some(way) = self.editor.data.way(extension.way) else {
            return false;
        };
        let (first, last) = (
            way.nodes.first().copied(),
            way.nodes.last().copied(),
        );
        let endpoint = if extension.at_start { last } else { first };
        if endpoint != Some(node) {
            return false;
        }
        self.draft.switch_end(node);
        let end = self.shell.t(if extension.at_start { "end" } else { "start" });
        self.shell.set_status(self.shell.tf(
            "Extending way {0} from its {1}",
            &[&extension.way, &end],
        ));
        true
    }

    /// One click of the draw-way tool: snap to `snap` or create a node.
    ///
    /// Clicking a node that is already in the draft ends it; clicking the
    /// first node closes the way (JOSM's draw mode). Clicking the last node
    /// again also finishes.
    pub fn draw_way_add(&mut self, lat: f64, lon: f64, snap: Option<i64>) {
        if !self.draft.is_active() {
            // Esc ended the previous draft: the next click starts a new way
            // instead of continuing the way Esc left selected.
            if !std::mem::take(&mut self.draft.start_fresh) {
                match snap {
                    // Clicking an existing way's first or last node continues that
                    // way (JOSM's `findNodeToContinueFrom`).
                    Some(id) if self.begin_extension_at_node(id) => {}
                    _ => self.begin_way_extension(),
                }
            }
        }
        if let Some(id) = snap {
            if self.editor.data.node(id).is_none_or(|node| node.deleted) {
                self.shell.set_status(self.shell.tf("Node {0} is not in the data", &[&id]));
                return;
            }
            if self.switch_extension_end(id) {
                return;
            }
            // The click that armed an extension at this endpoint starts the
            // draft there; it must not append (or cancel) the same node.
            if self.draft.extension().is_some()
                && self.draft.nodes.len() == 1
                && self.draft.nodes[0] == id
            {
                return;
            }
            let already_in_draft = self.draft.nodes.contains(&id);
            if !self.draft.push(id) {
                // Clicking the last node again ends the draft, like JOSM.
                if self.draft.nodes.len() >= 2 {
                    self.finish_way();
                } else if self.draft.extension().is_some() {
                    self.cancel_draw();
                } else {
                    self.shell.set_status(self.shell.t("Click another node to continue the way"));
                }
                return;
            }
            if already_in_draft {
                // Clicking a node already in the draft (the first one closes
                // it, any other makes a loop) finishes it.
                self.finish_way();
                return;
            }
            // Clicking a node that is already in the extended way closes it.
            if let Some(extension) = self.draft.extension() {
                let closes = self
                    .editor
                    .data
                    .way(extension.way)
                    .is_some_and(|way| way.nodes.contains(&id));
                if closes {
                    self.finish_way();
                    return;
                }
            }
            self.shell.set_status(self.shell.tf("Snapped to node {0} - Enter finishes, Esc ends and keeps the way", &[&id]));
            return;
        }
        let node = match self.editor.add_node(lat, lon) {
            Ok(id) => {
                self.dirty = true;
                id
            }
            Err(error) => {
                self.shell.set_status(error.to_string());
                return;
            }
        };
        self.draft.push(node);
        self.shell.set_status(self.shell.tf("Added node {0} - Enter finishes, Esc ends and keeps the way", &[&node]));
    }

    /// Finishes the draft way (or the extension of an existing way) and selects
    /// it so tags can be set right away.
    pub fn finish_way(&mut self) {
        let extension = self.draft.extension();
        let Some(nodes) = self.draft.finish() else {
            self.shell.set_status(self.shell.t("A way needs at least two nodes (Esc keeps the node)"));
            return;
        };
        if let Some(extension) = extension {
            let added = &nodes[1..];
            match self
                .editor
                .extend_way_nodes(extension.way, added, extension.at_start)
            {
                Ok(()) => {
                    self.dirty = true;
                    self.shell.selection.set(PrimitiveRef::Way(extension.way));
                    self.reload_tags();
                    self.shell.set_status(self.shell.tf("Extended way {0} with {1} node(s)", &[&extension.way, &added.len()]));
                }
                Err(error) => self.shell.set_status(error.to_string()),
            }
            return;
        }
        match self.editor.add_way(&nodes) {
            Ok(id) => {
                self.dirty = true;
                self.shell.selection.set(PrimitiveRef::Way(id));
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Created way {0} with {1} nodes - set its tags", &[&id, &nodes.len()]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    pub fn cancel_draw(&mut self) {
        if !self.draft.is_active() {
            self.shell.set_status(self.shell.t("Nothing to cancel"));
            return;
        }
        self.draft.cancel();
        self.shell.set_status(self.shell.t("Drawing cancelled - nodes already created stay in the data"));
    }

    /// Esc while drawing: keep the geometry already created, like JOSM. Two
    /// or more nodes become a way (or extend the parent way); a lone node
    /// stays as a node but cannot form a way.
    pub fn end_draw_gracefully(&mut self) {
        if !self.draft.is_active() {
            self.shell.set_status(self.shell.t("Nothing to cancel"));
            return;
        }
        if self.draft.nodes.len() >= 2 {
            self.finish_way();
        } else {
            let nodes = self.draft.cancel();
            self.shell
                .set_status(self.shell.tf("Drawing ended - {0} node(s) kept in the data", &[&nodes.len()]));
        }
        // The finished way stays selected for tagging, but the next click
        // starts a fresh way instead of extending it again.
        self.draft.start_fresh = true;
    }

    /// Opens the exact-coordinate dialog for the selection, prefilled with the
    /// first selected node (JOSM `MoveNodeAction`).
    pub fn open_move_dialog(&mut self) {
        let first = self
            .shell
            .selection
            .items()
            .iter()
            .find_map(|primitive| match primitive {
                PrimitiveRef::Node(id) => self.editor.data.node(*id),
                _ => None,
            });
        match first {
            Some(node) => {
                self.shell.move_lat = format!("{:.7}", node.lat);
                self.shell.move_lon = format!("{:.7}", node.lon);
                self.shell.move_dialog = true;
                self.shell.set_status(self.shell.t("Enter the coordinates of the first selected node"));
            }
            None => self.shell.set_status(self.shell.t("Select at least one node to move")),
        }
    }

    /// Applies the coordinate dialog's fields to the selection.
    pub fn apply_move_dialog(&mut self) {
        match (
            self.shell.move_lat.trim().parse::<f64>(),
            self.shell.move_lon.trim().parse::<f64>(),
        ) {
            (Ok(lat), Ok(lon)) => {
                if self.set_selection_coordinates(lat, lon) {
                    self.shell.move_dialog = false;
                }
            }
            _ => self.shell.set_status(self.shell.t("Latitude and longitude must be numbers")),
        }
    }

    /// Joins the selected node to the nearest way segment (JOSM
    /// `JoinNodeWayAction`); with `move_node` the node is moved onto the segment
    /// first (JOSM's "Move Node onto Way"). A selected way restricts the search.
    pub fn join_selected_node_to_way(&mut self, move_node: bool) {
        let nodes = self.selected_nodes();
        if nodes.len() != 1 {
            self.shell.set_status(self.shell.t("Select exactly one node to join to a way"));
            return;
        }
        let node = nodes[0];
        let Some(position) = self
            .editor
            .data
            .node(node)
            .map(|candidate| (candidate.lat, candidate.lon))
        else {
            self.shell.set_status(self.shell.tf("Node {0} is not in the data", &[&node]));
            return;
        };
        let only_way = self.selected_ways().first().copied();
        let Some((way, segment, _)) = self.map.nearest_segment_to(
            position,
            &self.editor.data,
            only_way,
            Some(node),
        ) else {
            self.shell.set_status(self.shell.t("No way segment near the node (select the way to restrict)"));
            return;
        };
        self.join_node_to_way_at(node, way, segment, move_node);
    }

    /// Joins one node to a way segment, optionally moving it onto the segment.
    pub fn join_node_to_way_at(&mut self, node: i64, way: i64, segment: usize, move_node: bool) {
        let position = if move_node {
            let endpoints = self.editor.data.way(way).and_then(|target| {
                let first = target.nodes.get(segment)?;
                let second = target.nodes.get(segment + 1).or_else(|| target.nodes.first())?;
                let a = self.editor.data.node(*first)?;
                let b = self.editor.data.node(*second)?;
                let p = self.editor.data.node(node)?;
                Some((
                    (a.lat, a.lon),
                    (b.lat, b.lon),
                    (p.lat, p.lon),
                ))
            });
            endpoints.map(|(a, b, p)| crate::map::closest_point_on_segment(a, b, p))
        } else {
            None
        };
        match self.editor.join_node_to_way(node, way, segment, position) {
            Ok(()) => {
                self.dirty = true;
                self.reload_tags();
                let moved = if move_node {
                    self.shell.t(" (moved onto it)")
                } else {
                    ""
                };
                self.shell.set_status(self.shell.tf(
                    "Joined node {0} to way {1}{2}",
                    &[&node, &way, &moved],
                ));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Duplicates the selected node so each way (or each repeat in one way) gets
    /// its own copy (JOSM `UnGlueAction`, G). A selected way restricts it.
    pub fn unglue_selected_node(&mut self) {
        self.unglue_selected_node_restricted(None);
    }

    /// Unglue with an explicit way instead of the selected one.
    pub fn unglue_node_from_way(&mut self, way: i64) {
        self.unglue_selected_node_restricted(Some(way));
    }

    fn unglue_selected_node_restricted(&mut self, way: Option<i64>) {
        let nodes = self.selected_nodes();
        if nodes.len() != 1 {
            self.shell.set_status(self.shell.t("Select exactly one node to unglue"));
            return;
        }
        let way = way.or_else(|| self.selected_ways().first().copied());
        match self.editor.unglue_node(nodes[0], way) {
            Ok(clones) => {
                self.dirty = true;
                self.shell.selection.set(PrimitiveRef::Node(clones[0]));
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Unglued node {0} into {1} node(s)", &[&nodes[0], &(clones.len() + 1)]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Removes the selected nodes from their way without deleting them (JOSM
    /// `UnJoinNodeWayAction`, Alt+J).
    pub fn unjoin_selected_nodes(&mut self) {
        self.unjoin_nodes(None);
    }

    /// Disconnect with an explicit way instead of the selected/inferred one.
    pub fn unjoin_nodes_from_way(&mut self, way: i64) {
        self.unjoin_nodes(Some(way));
    }

    fn unjoin_nodes(&mut self, only_way: Option<i64>) {
        let nodes = self.selected_nodes();
        if nodes.is_empty() {
            self.shell.set_status(self.shell.t("Select at least one node to disconnect"));
            return;
        }
        let ways = self.selected_ways();
        let way = match only_way {
            Some(way) => way,
            None => match ways.as_slice() {
                [way] => *way,
                [] => {
                    let mut containing = self
                        .editor
                        .data
                        .ways
                        .values()
                        .filter(|way| {
                            !way.deleted && nodes.iter().all(|node| way.nodes.contains(node))
                        })
                        .map(|way| way.id);
                    match (containing.next(), containing.next()) {
                        (Some(way), None) => way,
                        _ => {
                            self.shell.set_status(self.shell.t("The nodes are in no way or in more than one: select the way"));
                            return;
                        }
                    }
                }
                _ => {
                    self.shell.set_status(self.shell.t("Select one way at most"));
                    return;
                }
            },
        };
        let Some(target) = self.editor.data.way(way) else {
            self.shell.set_status(self.shell.tf("Way {0} is not in the data", &[&way]));
            return;
        };
        let real = if target.is_closed() {
            target.nodes.len().saturating_sub(1)
        } else {
            target.nodes.len()
        };
        let selected_in_way = nodes
            .iter()
            .filter(|node| target.nodes.contains(node))
            .count();
        if selected_in_way == 0 {
            self.shell.set_status(self.shell.tf("Way {0} does not use the selected nodes", &[&way]));
            return;
        }
        if real < selected_in_way + 2 {
            self.shell.set_status(self.shell.t("The way would be left with fewer than two nodes; delete it instead"));
            return;
        }
        match self.editor.remove_nodes_from_way(way, &nodes) {
            Ok(()) => {
                self.dirty = true;
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Disconnected {0} node(s) from way {1}", &[&selected_in_way, &way]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Copies the selection (with referenced nodes and members) into the
    /// clipboard (JOSM `CopyAction`, Ctrl+C).
    pub fn copy_selection(&mut self) {
        let items: Vec<rosm_core::Primitive> = self
            .shell
            .selection
            .items()
            .iter()
            .map(|primitive| (*primitive).into())
            .collect();
        if items.is_empty() {
            self.shell.set_status(self.shell.t("Nothing selected to copy"));
            return;
        }
        match rosm_core::Clipboard::copy(&self.editor.data, &items) {
            Ok(clipboard) => {
                let count = clipboard.len();
                self.clipboard = clipboard;
                self.shell.set_status(self.shell.tf("Copied {0} primitive(s)", &[&count]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// The selected nodes' coordinates as JOSM's decimal-degrees list, one
    /// `lat, lon` line per node (`CopyCoordinatesAction`).
    pub fn copy_coordinates_text(&self) -> Option<String> {
        let lines: Vec<String> = self
            .selected_nodes()
            .into_iter()
            .filter_map(|id| self.editor.data.node(id))
            .filter(|node| !node.deleted)
            .map(|node| {
                format!(
                    "{}, {}",
                    format_decimal_degrees(node.lat),
                    format_decimal_degrees(node.lon)
                )
            })
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// The osm.org browse URLs of the selection (and a selected note), one per
    /// line, skipping primitives that are not on the server yet
    /// (`CopyUrlAction`).
    /// The website that serves the selected OSM API server: production uses
    /// `www.openstreetmap.org`, development follows the API host, and
    /// `ROSM_OSM_BROWSE_URL` still overrides both for mirrors and tests.
    pub fn browse_base_url(&self) -> String {
        if let Ok(url) = std::env::var("ROSM_OSM_BROWSE_URL") {
            let trimmed = url.trim().trim_end_matches('/');
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        rosm_core::api::website_for_api_url(&self.services.settings.api_url)
    }

    /// The server's pages View → Advanced info (web) would open: one per saved
    /// selected primitive (at most ten, like JOSM), the selected note, or the
    /// current map location when nothing is selected.
    pub fn info_web_urls(&self) -> Result<Vec<String>, String> {
        let base = self.browse_base_url();
        let mut urls = Vec::new();
        for primitive in self.shell.selection.items() {
            if primitive.id() <= 0 {
                continue;
            }
            if urls.len() >= 10 {
                break;
            }
            if let Some(url) = crate::links::browse_url_at(&base, *primitive) {
                urls.push(url);
            }
        }
        if let Some(id) = self.services.notes.selected
            && let Some(url) = crate::links::note_url_at(&base, id)
        {
            urls.push(url);
        }
        if !urls.is_empty() {
            return Ok(urls);
        }
        if !self.shell.selection.is_empty() {
            return Err(
                "Select at least one object that is already saved on the server".to_owned(),
            );
        }
        Ok(vec![crate::links::location_url_at(
            &base,
            self.map.center_lat,
            self.map.center_lon,
            self.map.zoom_level(),
        )])
    }

    /// The server's history pages View → History (web) would open.
    pub fn history_web_urls(&self) -> Result<Vec<String>, String> {
        let base = self.browse_base_url();
        let urls: Vec<String> = self
            .shell
            .selection
            .items()
            .iter()
            .filter(|primitive| primitive.id() > 0)
            .filter_map(|primitive| crate::links::history_url_at(&base, *primitive))
            .take(10)
            .collect();
        if urls.is_empty() {
            return Err(
                "Select at least one object that is already saved on the server".to_owned(),
            );
        }
        Ok(urls)
    }

    fn open_browser_urls(&mut self, urls: Vec<String>, what: &str) {
        let mut opened = 0;
        for url in &urls {
            match crate::links::open_url(url) {
                Ok(()) => opened += 1,
                Err(error) => {
                    self.shell.set_status(error);
                    return;
                }
            }
        }
        self.shell.set_status(self.shell.tf("Opened {0} {1} page(s) in the browser", &[&opened, &what]));
    }

    /// Opens one external link (a preset help link, a wiki page) in the
    /// system browser. A failure shows in the status bar and the log instead
    /// of vanishing.
    pub fn open_external_url(&mut self, url: &str) {
        if let Err(error) = crate::links::open_url(url) {
            self.shell.set_status(&error);
            self.log_line("error", &error);
        }
    }

    /// View → Advanced info (web): open the selection (or the current
    /// location) on osm.org.
    pub fn open_info_web(&mut self) {
        match self.info_web_urls() {
            Ok(urls) => self.open_browser_urls(urls, "object"),
            Err(error) => self.shell.set_status(error),
        }
    }

    /// View → History (web): open the selected objects' history pages.
    pub fn open_history_web(&mut self) {
        match self.history_web_urls() {
            Ok(urls) => self.open_browser_urls(urls, "history"),
            Err(error) => self.shell.set_status(error),
        }
    }

    /// Opens the embedded help browser on the overview.
    pub fn open_help(&mut self) {
        self.shell.help.open = true;
        self.shell.help.scroll_to_top = true;
        self.shell.set_status(self.shell.t("Help"));
    }

    /// Opens the help browser on one bundled topic id.
    pub fn open_help_topic(&mut self, topic: &str) {
        self.shell.help.open_topic(topic);
        self.shell.set_status(self.shell.t("Help"));
    }

    /// The server's browse URLs of the saved selection plus the selected note.
    pub fn copy_urls_text(&self) -> Option<String> {
        let base = self.browse_base_url();
        let mut lines: Vec<String> = self
            .shell
            .selection
            .items()
            .iter()
            .filter_map(|primitive| crate::links::browse_url_at(&base, *primitive))
            .collect();
        if let Some(id) = self.services.notes.selected
            && let Some(url) = crate::links::note_url_at(&base, id)
        {
            lines.push(url);
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// Copies the selected node coordinates to the system clipboard.
    pub fn copy_coordinates(&mut self, ctx: &egui::Context) {
        match self.copy_coordinates_text() {
            Some(text) => {
                ctx.copy_text(text);
                self.shell.set_status(self.shell.tf("Copied {0} coordinate(s)", &[&self.selected_nodes().len()]));
            }
            None => self.shell.set_status(self.shell.t("Select at least one node first")),
        }
    }

    /// Copies the selection's osm.org URLs to the system clipboard.
    pub fn copy_urls(&mut self, ctx: &egui::Context) {
        match self.copy_urls_text() {
            Some(text) => {
                let count = text.lines().count();
                ctx.copy_text(text);
                self.shell.set_status(self.shell.tf("Copied {0} server URL(s)", &[&count]));
            }
            None => self.shell.set_status(self.shell.t("The selection has no primitive saved on the server")),
        }
    }

    /// The paste offset: the clipboard centre under the map cursor, or none.
    fn paste_offset(&self, clipboard: &rosm_core::Clipboard) -> (f64, f64) {
        match (self.cursor, clipboard.center()) {
            (Some((lat, lon)), Some((center_lat, center_lon))) => {
                (lat - center_lat, lon - center_lon)
            }
            _ => (0.0, 0.0),
        }
    }

    /// Pastes the clipboard as new primitives with fresh ids (JOSM
    /// `PasteAction`, Ctrl+V), selecting what was pasted.
    pub fn paste_clipboard(&mut self) {
        let clipboard = self.clipboard.clone();
        self.paste_from(&clipboard);
    }

    /// Pastes the clipboard at the coordinates it was copied from, JOSM's
    /// `PasteAtSourceAction` (Ctrl+Alt+V), instead of under the pointer.
    pub fn paste_clipboard_at_source(&mut self) {
        let clipboard = self.clipboard.clone();
        self.paste_from_offset(&clipboard, (0.0, 0.0), "at the source position");
    }

    /// Applies the clipboard's shared tags to the selection (JOSM
    /// `PasteTagsAction`, Ctrl+Shift+V) as one undoable command.
    pub fn paste_tags_to_selection(&mut self) {
        let tags = self.clipboard.common_tags();
        if tags.is_empty() {
            self.shell.set_status(self.shell.t("The clipboard has no tags to paste"));
            return;
        }
        let items: Vec<rosm_core::Primitive> = self
            .shell
            .selection
            .items()
            .iter()
            .map(|primitive| (*primitive).into())
            .collect();
        if items.is_empty() {
            self.shell.set_status(self.shell.t("Nothing selected to paste tags onto"));
            return;
        }
        match self.editor.paste_tags(&items, &tags) {
            Ok(()) => {
                self.dirty = true;
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Pasted {0} tag(s) onto {1} primitive(s)", &[&tags.len(), &items.len()]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Pastes a copy of the selection without touching the clipboard (JOSM
    /// `DuplicateAction`, Ctrl+D).
    pub fn duplicate_selection(&mut self) {
        let items: Vec<rosm_core::Primitive> = self
            .shell
            .selection
            .items()
            .iter()
            .map(|primitive| (*primitive).into())
            .collect();
        if items.is_empty() {
            self.shell.set_status(self.shell.t("Nothing selected to duplicate"));
            return;
        }
        match rosm_core::Clipboard::copy(&self.editor.data, &items) {
            Ok(clipboard) => self.paste_from(&clipboard),
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    fn paste_from(&mut self, clipboard: &rosm_core::Clipboard) {
        let offset = self.paste_offset(clipboard);
        self.paste_from_offset(clipboard, offset, "");
    }

    fn paste_from_offset(
        &mut self,
        clipboard: &rosm_core::Clipboard,
        offset: (f64, f64),
        where_: &str,
    ) {
        match self.editor.paste(clipboard, offset) {
            Ok(pasted) => {
                self.dirty = true;
                self.shell.selection.set_many(pasted.iter().map(|primitive| {
                    match primitive {
                        rosm_core::Primitive::Node(id) => PrimitiveRef::Node(*id),
                        rosm_core::Primitive::Way(id) => PrimitiveRef::Way(*id),
                        rosm_core::Primitive::Relation(id) => PrimitiveRef::Relation(*id),
                    }
                }));
                self.reload_tags();
                let suffix = if where_.is_empty() {
                    String::new()
                } else {
                    format!(" {where_}")
                };
                self.shell.set_status(self.shell.tf("Pasted {0} primitive(s){1}", &[&pasted.len(), &suffix]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Adds one point to the selection polygon.
    pub fn lasso_add(&mut self, lat: f64, lon: f64) {
        self.lasso.push((lat, lon));
    }

    /// Closes the polygon and selects every primitive inside it (JOSM's lasso
    /// mode of `SelectAction`); with `additive` the result is added to the
    /// current selection.
    pub fn lasso_finish(&mut self, additive: bool) {
        let Some(polygon) = self.lasso.finish() else {
            self.lasso.cancel();
            self.shell.set_status(self.shell.t("The lasso needs at least three points"));
            return;
        };
        let found = self.map.lasso_selection(&self.editor.data, &polygon);
        if !additive {
            self.shell.selection.clear();
        }
        for primitive in &found {
            if !self.shell.selection.contains(*primitive) {
                self.shell.selection.click(Some(*primitive), true);
            }
        }
        self.ensure_tags();
        self.shell.set_status(self.shell.tf("Lasso selected {0} primitive(s)", &[&found.len()]));
    }

    /// Abandons the polygon.
    pub fn lasso_cancel(&mut self) {
        if self.lasso.is_active() {
            self.lasso.cancel();
            self.shell.set_status(self.shell.t("Lasso cancelled"));
        }
    }

    /// One click of the draw-node tool.
    pub fn draw_node_at(&mut self, lat: f64, lon: f64) {
        match self.editor.add_node(lat, lon) {
            Ok(id) => {
                self.dirty = true;
                self.shell.selection.set(PrimitiveRef::Node(id));
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Added node {0}", &[&id]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Inserts a new node into a way segment, as one undoable core command.
    /// Returns the new node id when it worked.
    pub fn insert_node_into_segment(
        &mut self,
        way: i64,
        segment: usize,
        lat: f64,
        lon: f64,
    ) -> Option<i64> {
        match self.editor.add_node_into_way(way, segment, lat, lon) {
            Ok(id) => {
                self.dirty = true;
                self.shell.selection.set(PrimitiveRef::Node(id));
                self.reload_tags();
                self.shell.set_status(self.shell.tf("Inserted node {0} into way {1}", &[&id, &way]));
                Some(id)
            }
            Err(error) => {
                self.shell.set_status(error.to_string());
                None
            }
        }
    }

    /// One draw-tool click on a way segment: inserts a node at the closest
    /// point of the segment and continues the draft from it (JOSM's
    /// `insertNodeIntoAllNearbySegments`).
    fn draw_on_segment(&mut self, way: i64, segment: usize, lat: f64, lon: f64) {
        let position = self
            .editor
            .data
            .way(way)
            .and_then(|target| {
                let first = target.nodes.get(segment)?;
                let second = target
                    .nodes
                    .get(segment + 1)
                    .or_else(|| target.nodes.first())?;
                let a = self.editor.data.node(*first)?;
                let b = self.editor.data.node(*second)?;
                Some(crate::map::closest_point_on_segment(
                    (a.lat, a.lon),
                    (b.lat, b.lon),
                    (lat, lon),
                ))
            })
            .unwrap_or((lat, lon));
        if let Some(id) = self.insert_node_into_segment(way, segment, position.0, position.1) {
            self.draw_way_add(position.0, position.1, Some(id));
            self.shell.set_status(self.shell.tf("Inserted node {0} into way {1} - Enter finishes, Esc ends and keeps the way", &[&id, &way]));
        }
    }

    /// Dispatches a canvas click to the active tool.
    pub fn canvas_click(
        &mut self,
        rect: egui::Rect,
        pos: egui::Pos2,
        shift: bool,
        ctrl: bool,
    ) {
        match self.shell.tool {
            crate::ui::Tool::Select => {
                // A note marker sits above the data: clicking one selects it
                // and opens its detail instead of selecting the primitive below.
                if let Some(id) = self.note_at_screen(rect, pos) {
                    self.click_cycle.reset();
                    self.open_note_detail(id);
                    return;
                }
                if self.select_media_at(rect, pos) {
                    self.click_cycle.reset();
                    return;
                }
                // Shift keeps its meaning (add/remove) and never cycles. The
                // topmost data layer under the pointer wins; selecting from
                // another layer makes it active first.
                if shift {
                    self.click_cycle.reset();
                    let hit = self.topmost_data_hit(rect, pos);
                    if let Some((index, _)) = hit
                        && index != self.data_layers.active
                    {
                        self.switch_data_layer(index);
                    }
                    self.shell.selection.click(hit.map(|(_, primitive)| primitive), true);
                    self.ensure_tags();
                    let status = match self.shell.selection.items() {
                        [] => "Selection cleared".to_owned(),
                        [primitive] => format!("Selected {}", primitive.label()),
                        items => format!("{} primitives selected", items.len()),
                    };
                    self.shell.set_status(status);
                    return;
                }
                match self.topmost_data_candidates(rect, pos) {
                    Some((index, candidates)) => {
                        if index != self.data_layers.active {
                            self.switch_data_layer(index);
                        }
                        self.cycle_select_click(pos, candidates);
                    }
                    None => self.cycle_select_click(pos, Vec::new()),
                }
            }
            crate::ui::Tool::Zoom => {
                // A click without a dragged box does nothing, like a tiny
                // selection rectangle in JOSM's Zoom mode.
            }
            crate::ui::Tool::Add => {
                let (lat, lon) = self.map.lat_lon_at(rect, pos);
                if let Some(snap) = self.map.hit_test_node(rect, pos, &self.editor.data) {
                    self.draw_way_add(lat, lon, Some(snap));
                } else if let Some((way, segment)) =
                    self.map.hit_test_segment(rect, pos, &self.editor.data)
                {
                    self.draw_on_segment(way, segment, lat, lon);
                } else {
                    self.draw_way_add(lat, lon, None);
                }
            }
            crate::ui::Tool::Insert => {
                let (lat, lon) = self.map.lat_lon_at(rect, pos);
                match self.map.hit_test_segment(rect, pos, &self.editor.data) {
                    Some((way, segment)) => {
                        self.insert_node_into_segment(way, segment, lat, lon);
                    }
                    None => self.shell.set_status(self.shell.t("Click a way segment to insert a node")),
                }
            }
            crate::ui::Tool::Split => {
                if let Some(node) = self.map.hit_test_node(rect, pos, &self.editor.data) {
                    self.split_at_node_from_mode(node);
                } else if let Some((way, segment)) =
                    self.map.hit_test_segment(rect, pos, &self.editor.data)
                {
                    let (lat, lon) = self.map.lat_lon_at(rect, pos);
                    self.split_at_segment_from_mode(way, segment, lat, lon);
                } else {
                    self.shell.set_status(self.shell.t("Click a way or a node to split it"));
                }
            }
            crate::ui::Tool::Lasso => {
                self.shell.set_status(self.shell.t("Drag around primitives to select them"));
            }
            crate::ui::Tool::Extrude => {
                self.shell.set_status(self.shell.t("Drag a way segment to extrude it; Ctrl or Shift frees the angle"));
            }
            crate::ui::Tool::Parallel => {
                self.shell.set_status(self.shell.t("Drag a way sideways to create a parallel copy"));
            }
            crate::ui::Tool::Improve => {
                match self.map.hit_test_segment(rect, pos, &self.editor.data) {
                    Some((way, segment)) => {
                        let (lat, lon) = self.map.lat_lon_at(rect, pos);
                        self.insert_node_into_segment(way, segment, lat, lon);
                    }
                    None => self.shell.set_status(self.shell.t("Drag a way node to place it precisely")),
                }
            }
            crate::ui::Tool::AddNote => {
                let (lat, lon) = self.map.lat_lon_at(rect, pos);
                self.start_note_at(lat, lon);
            }
            crate::ui::Tool::Delete => {
                if shift {
                    match self.map.hit_test_segment(rect, pos, &self.editor.data) {
                        Some((way, segment)) => self.delete_way_segment(way, segment),
                        None => self.shell.set_status(self.shell.t("No way segment under the cursor")),
                    }
                    return;
                }
                let hit = self.map.hit_test(rect, pos, &self.editor.data);
                match hit {
                    Some(primitive) if ctrl => {
                        self.delete_primitive_with_references(primitive)
                    }
                    Some(primitive) => self.delete_primitive(primitive),
                    None => self.shell.set_status(self.shell.t("Nothing under the cursor")),
                }
            }
            crate::ui::Tool::PlayHead => {
                let (lat, lon) = self.map.lat_lon_at(rect, pos);
                let now = std::time::Instant::now();
                self.playhead.begin(&self.media, now);
                self.move_playhead_to(lat, lon);
                self.playhead.finish();
            }
        }
    }

    /// Queues a canvas click at a geographic point for the next painted frame.
    /// Scripts use it to reach a real click state without a pointer device.
    pub fn queue_canvas_click(&mut self, lat: f64, lon: f64) {
        self.pending_canvas_clicks.push((lat, lon));
    }

    /// Applies the clicks queued by a script at the current canvas rectangle.
    pub fn run_pending_canvas_clicks(&mut self, rect: egui::Rect) {
        let pending = std::mem::take(&mut self.pending_canvas_clicks);
        for (lat, lon) in pending {
            let pos = self.map.screen_pos(rect, lat, lon);
            self.canvas_click(rect, pos, false, false);
        }
    }

    /// Queues an extrude drag for the next painted frame: the offset is in
    /// canvas points from the segment midpoint, so a script does not need to
    /// know the canvas rectangle. `free_angle` is the Ctrl/Shift case and
    /// `commit` turns the drag into the finished edit instead of a preview.
    pub fn queue_extrude_drag(
        &mut self,
        way: i64,
        segment: usize,
        offset: egui::Vec2,
        free_angle: bool,
        commit: bool,
    ) {
        self.pending_extrude = Some(PendingExtrude {
            way,
            segment,
            offset,
            free_angle,
            commit,
        });
    }

    /// Applies the queued extrude drag at the real canvas rectangle, through
    /// the same preview and commit path a pointer drag uses.
    pub fn run_pending_extrude(&mut self, rect: egui::Rect) {
        let Some(pending) = self.pending_extrude.take() else {
            return;
        };
        let Some((a, b)) = self.extrude_segment_points(rect, pending.way, pending.segment) else {
            return;
        };
        let start = a + (b - a) * 0.5;
        let mut drag = ExtrudeDrag::new(pending.way, pending.segment, start);
        drag.angle_lock = ExtrudeDrag::locks_angle(pending.free_angle, false);
        drag.update(start + pending.offset);
        let angle_lock = drag.angle_lock;
        self.extrude = Some(drag);
        if pending.commit {
            self.commit_extrude(rect, angle_lock);
        }
    }

    /// Queues one map-mode event for the next painted frame, so a script can
    /// address it in geographic coordinates without knowing the canvas size.
    pub fn queue_plugin_event(
        &mut self,
        kind: rosm_core::plugin::MapModeEventKind,
        position: Option<(f64, f64)>,
        buttons: u8,
        modifiers: rosm_core::plugin::Modifiers,
    ) {
        self.pending_plugin_events.push(PendingPluginEvent {
            kind,
            position,
            buttons,
            modifiers,
            key: None,
            repeat: false,
        });
    }

    /// Queues one key press for the active map mode (ABI v2.3), used by the
    /// scripted screenshots.
    pub fn queue_plugin_key(
        &mut self,
        key: &str,
        modifiers: rosm_core::plugin::Modifiers,
        repeat: bool,
    ) {
        self.pending_plugin_events.push(PendingPluginEvent {
            kind: rosm_core::plugin::MapModeEventKind::Key,
            position: None,
            buttons: 0,
            modifiers,
            key: Some(key.to_owned()),
            repeat,
        });
    }

    /// Applies the map-mode events queued by a script at the real canvas
    /// rectangle, in order.
    pub fn run_pending_plugin_events(&mut self, rect: egui::Rect) {
        let pending = std::mem::take(&mut self.pending_plugin_events);
        for event in pending {
            let screen = match event.position {
                Some((lat, lon)) => {
                    let pos = self.map.screen_pos(rect, lat, lon);
                    Some((pos.x, pos.y))
                }
                None => self
                    .plugin_mode
                    .as_ref()
                    .and_then(|active| active.last_screen)
                    .or(Some((rect.center().x, rect.center().y))),
            };
            self.dispatch_plugin_map_mode_input(
                event.kind,
                screen,
                rect,
                event.buttons,
                event.modifiers,
                event.key,
                event.repeat,
            );
        }
    }

    /// Applies one plain select click through the repeated-click cycle: a
    /// click at the same spot advances to the next overlapping primitive and
    /// wraps at the end. A selection changed elsewhere ends the cycle first.
    fn cycle_select_click(
        &mut self,
        pos: egui::Pos2,
        candidates: Vec<crate::tools::SelectCandidate>,
    ) {
        if let Some(selected) = self.click_cycle.selected()
            && self.shell.selection.single() != Some(selected.primitive())
        {
            self.click_cycle.reset();
        }
        let Some(candidate) = self.click_cycle.click(pos, candidates) else {
            self.shell.selection.click(None, false);
            self.ensure_tags();
            self.shell.set_status(self.shell.t("Selection cleared"));
            return;
        };
        self.shell.selection.set(candidate.primitive());
        self.ensure_tags();
        match self.click_cycle.progress() {
            Some((index, count)) if count > 1 => {
                self.shell.set_status(self.shell.tf(
                    "Selected {0} of {1} at this point - click again to cycle",
                    &[&index, &count],
                ));
            }
            _ => {
                let label = candidate.primitive().label();
                self.shell.set_status(self.shell.tf("Selected {0}", &[&label]));
            }
        }
    }

    // ------------------------------------------------------------------
    // Commands
    // ------------------------------------------------------------------

    /// Selects a map tool from the strip, the toolbar or a script.
    pub fn activate_tool(&mut self, tool: crate::ui::Tool) {
        // Picking a tool ends the imagery offset drag mode, keeping the offset.
        self.commit_imagery_adjust();
        // A plugin map mode owns the canvas; picking a tool leaves it cleanly
        // instead of keeping a half-drawn gesture alive under another tool.
        if self.plugin_mode.is_some() {
            self.deactivate_plugin_map_mode();
        }
        // A draft belongs to the draw tool: switching tools abandons the
        // preview but keeps the nodes and ways it already created.
        if self.shell.tool != tool {
            self.draft.cancel();
        }
        self.click_cycle.reset();
        self.shell.tool = tool;
        self.shell.set_status(self.shell.tf("{0} tool active", &[&tool.label(self.shell.language)]));
    }

    /// Whether a quit can proceed now or has to ask about unsaved edits.
    pub fn request_quit(&mut self) -> QuitDecision {
        match self.shell.request_close(self.dirty) {
            crate::ui::CloseRequest::Close => QuitDecision::CloseNow,
            crate::ui::CloseRequest::Ask => QuitDecision::Ask,
        }
    }

    /// The close dialog's Save button: save first, then close. Without a
    /// source path the save dialog takes over and the close waits for it.
    pub fn confirm_quit_save(&mut self) -> QuitDecision {
        self.shell.confirm_close = false;
        if self.source.is_none() {
            self.shell.quit_after_save = true;
            self.pick_save_file();
            self.shell.set_status(self.shell.t("Choose where to save the OSM file"));
            return QuitDecision::Ask;
        }
        match self.save() {
            Ok(()) => QuitDecision::CloseNow,
            Err(_) => QuitDecision::Ask,
        }
    }

    /// The close dialog's Discard button.
    pub fn confirm_quit_discard(&mut self) -> QuitDecision {
        self.dirty = false;
        // The user explicitly threw the edits away: the autosave snapshot must
        // not bring them back on the next start.
        self.clear_autosave();
        match self.shell.discard_close() {
            crate::ui::CloseRequest::Close => QuitDecision::CloseNow,
            crate::ui::CloseRequest::Ask => QuitDecision::Ask,
        }
    }

    /// Ctrl+Q and the File menu: close when clean, ask when dirty.
    pub fn quit(&mut self, ctx: &egui::Context) {
        if self.request_quit() == QuitDecision::CloseNow {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// File → Restart: asks first when anything is unsaved. Returns whether
    /// the restart may start immediately (no prompt).
    pub fn request_restart(&mut self) -> bool {
        if self.has_unsaved_work() {
            self.shell.restart_dialog = true;
            self.shell.restart_error = None;
            false
        } else {
            true
        }
    }

    /// The restart dialog's Save a copy… button: save through the normal save
    /// dialog; `poll_file_dialog` restarts once the copy is written.
    pub fn restart_save_copy(&mut self) {
        self.shell.restart_dialog = false;
        self.shell.restart_after_save = true;
        self.pick_save_file();
        self.shell
            .set_status(self.shell.t("Choose where to save a copy before restarting"));
    }

    /// The restart dialog's Cancel button.
    pub fn cancel_restart(&mut self) {
        self.shell.restart_dialog = false;
        self.shell.restart_after_save = false;
        self.shell.restart_error = None;
    }

    /// Writes the session (and a snapshot of unsaved layers), releases the
    /// remote-control port, starts the same binary with the same arguments
    /// and closes this window. The child restores the session through
    /// [`crate::restart::RESTORE_SESSION_ENV`].
    pub fn restart_now(&mut self, ctx: &egui::Context) {
        self.shell.restart_after_save = false;
        let command = match crate::restart::RestartCommand::current() {
            Ok(command) => command,
            Err(error) => {
                self.shell.restart_error =
                    Some(format!("Could not find the running executable: {error}"));
                self.shell.restart_dialog = true;
                return;
            }
        };
        let session_path = self
            .recovery
            .session_path
            .clone()
            .or_else(crate::session::default_session_path);
        let session_text = crate::session::Session::from_app(self).to_text();
        // Unsaved edits are offered again by the recovery dialog on the next
        // start; they must never disappear with the old process.
        if self.has_unsaved_work()
            && let Err(error) = self.autosave_for_restart()
        {
            self.shell.restart_error =
                Some(format!("Could not snapshot the unsaved layers: {error}"));
            self.shell.restart_dialog = true;
            return;
        }
        let lock_held = self.remote_control.is_running();
        let save_path = session_path.clone();
        let save = move || -> Result<(), String> {
            let Some(path) = save_path.as_ref() else {
                return Ok(());
            };
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
            }
            crate::settings::write_private_atomic(path, &session_text)
        };
        let remote = &mut self.remote_control;
        let release = move || {
            if lock_held {
                remote.stop();
            }
        };
        let spawn_path = session_path.clone();
        let spawn = move || -> Result<(), String> {
            let mut process = std::process::Command::new(command.program());
            process.args(&command.args);
            if let Some(path) = &spawn_path {
                process.env(crate::restart::RESTORE_SESSION_ENV, path);
            }
            process.spawn().map(|_| ()).map_err(|error| {
                format!(
                    "Could not restart {}: {error}",
                    command.program().display()
                )
            })
        };
        match crate::restart::relaunch_with(lock_held, save, release, spawn) {
            Ok(()) => {
                self.shell.restart_dialog = false;
                self.shell.restart_error = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err(error) => {
                self.shell.restart_error = Some(error);
                self.shell.restart_dialog = true;
            }
        }
    }

    /// Intercepts the window X while edits are unsaved and completes a save
    /// that was chosen in the close dialog.
    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if ctx.input(|input| input.viewport().close_requested())
            && (self.dirty || self.shell.confirm_close)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.shell.confirm_close = true;
        }
        if self.shell.quit_after_save && !self.dirty {
            self.shell.quit_after_save = false;
            self.shell.confirm_close = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// Runs a menu/toolbar/shortcut command.
    /// Recomputes the Filter dialog's hide/disable sets when the data or the
    /// filter list changed, then drops filtered primitives from the selection.
    pub fn sync_filters(&mut self) {
        let revision = self.editor.revision();
        if !self.filters.refresh(&self.editor.data, revision) {
            return;
        }
        // The hide/disable marks changed: what is under the pointer changed.
        self.click_cycle.reset();
        let marks = self.filters.marks().clone();
        self.map.set_filter_marks(
            marks.hidden.clone(),
            marks.disabled.clone(),
        );
        let current = self.shell.selection.items().to_vec();
        let keep: Vec<_> = current
            .iter()
            .copied()
            .filter(|primitive| {
                !marks.hidden.contains(primitive) && !marks.disabled.contains(primitive)
            })
            .collect();
        let changed = keep.len() != current.len();
        if changed {
            self.shell.selection.set_many(keep);
            self.ensure_tags();
        }
        if !self.filters.entries.is_empty() || changed {
            self.shell.set_status(self.shell.tf("Filter: {0} hidden, {1} disabled", &[&marks.hidden_count(), &marks.disabled_count()]));
        }
    }

    /// Opens the selection list (Alt+Shift+T), JOSM's `SelectionListDialog`.
    pub fn open_selection_list(&mut self) {
        self.shell.selection_list = true;
        self.shell.set_status(self.shell.t("Selection list: zoom to or remove single objects"));
    }

    /// Opens the Filter dialog (Alt+Shift+F), JOSM's `FilterDialog`.
    pub fn open_filter(&mut self) {
        self.filters.open = true;
        self.sync_filters();
        self.shell.set_status(self.shell.t("Filter objects: hide, disable or show only"));
    }

    /// Starts a filter multikey action (Alt+Ctrl+E / Alt+Ctrl+H): the next
    /// number key picks the row. Pressing the shortcut again repeats the last
    /// row, like JOSM's `MultikeyActionsHandler`.
    pub fn start_filter_multikey(&mut self, action: crate::filter::FilterAction) {
        if self.shell.filter_multikey == Some(action) {
            self.shell.filter_multikey = None;
            if self.filters.repeat_multikey(action) {
                self.sync_filters();
                self.remember_ui_settings();
                self.shell.set_status(self.shell.tf("{0} repeated", &[&action.label()]));
            } else {
                self.shell.set_status(self.shell.tf("{0}: no earlier filter action", &[&action.label()]));
            }
            return;
        }
        self.shell.filter_multikey = Some(action);
        self.shell.set_status(self.shell.tf("{0}... [type its number]", &[&action.label()]));
    }

    /// Applies a pending filter multikey action to its numbered row.
    pub fn apply_filter_multikey(&mut self, action: crate::filter::FilterAction, index: usize) {
        if !self.filters.apply_multikey(action, index) {
            self.shell.set_status(self.shell.t("There is no filter with that number"));
            return;
        }
        self.sync_filters();
        self.remember_ui_settings();
        let row = crate::filter::multikey_label(index)
            .map(|key| key.to_string())
            .unwrap_or_default();
        self.shell.set_status(self.shell.tf("{0} on filter {1}", &[&action.label(), &row]));
    }

    /// Opens the advanced-info window (Ctrl+I), JOSM's `InfoAction`.
    pub fn open_inspect(&mut self) {
        self.shell.inspect_dialog = true;
        self.shell.set_status(self.shell.t("Advanced info for the current selection"));
    }

    /// View → Fullscreen (F11): asks the window to enter or leave fullscreen.
    pub fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.shell.fullscreen = !self.shell.fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.shell.fullscreen));
        self.shell.set_status(self.shell.t(if self.shell.fullscreen {
            "Fullscreen on (F11 leaves it)"
        } else {
            "Fullscreen off"
        }));
    }

    /// Opens View → Jump to position (Ctrl+J), prefilled with the map centre
    /// or the last cursor position.
    pub fn open_jump_dialog(&mut self) {
        let (lat, lon) = self.cursor.unwrap_or((self.map.center_lat, self.map.center_lon));
        self.shell.jump_lat = format!("{lat:.7}");
        self.shell.jump_lon = format!("{lon:.7}");
        self.shell.jump_error = None;
        self.shell.jump_dialog = true;
        self.shell.set_status(self.shell.t("Jump to a latitude/longitude"));
    }

    /// Parses the Jump to position fields and centres the map there, keeping
    /// the current zoom.
    pub fn jump_to_position(&mut self) {
        match crate::ui::navigation::parse_position(
            &self.shell.jump_lat,
            &self.shell.jump_lon,
        ) {
            Ok((lat, lon)) => {
                self.map.center_lat = lat;
                self.map.center_lon = lon;
                self.needs_fit = false;
                self.shell.jump_error = None;
                self.shell.jump_dialog = false;
                self.shell
                    .set_status(format!("{} {lat:.5}, {lon:.5}", self.shell.t("Jumped to")));
            }
            Err(error) => {
                self.shell.jump_error = Some(error);
                self.shell.jump_dialog = true;
            }
        }
    }

    /// Opens the customizable-toolbar editor (Ctrl+Alt+T), JOSM's
    /// `ToolbarPreferences`.
    pub fn open_toolbar_preferences(&mut self) {
        self.shell.toolbar.open = true;
        self.shell.set_status(self.shell.t("Customize the toolbar: reorder or hide buttons"));
    }

    /// Opens the command palette (Ctrl+Alt+F), JOSM's
    /// `MenuItemSearchDialog`.
    pub fn open_menu_search(&mut self) {
        self.shell.menu_search = true;
        self.shell.menu_search_query.clear();
        self.shell.menu_search_highlight = 0;
        self.shell.set_status(self.shell.t("Search menu items: type to filter, Enter runs the highlighted one"));
    }

    /// Applies a language setting (`system`, `en`, `de`, ...) immediately.
    ///
    /// The stored value is kept verbatim so "system" keeps following the
    /// desktop locale; [`crate::i18n::Language::from_setting`] resolves the
    /// catalog used for the next frame.
    pub fn set_language(&mut self, setting: &str) {
        let setting = if setting.trim().is_empty() {
            crate::i18n::SYSTEM_SETTING
        } else {
            setting.trim()
        };
        self.shell.preferences.language = setting.to_owned();
        self.shell.language = crate::i18n::Language::from_setting(setting);
        self.apply_file_dialog_labels();
    }

    /// Refreshes the Preferences draft fields (colour hex values, grid
    /// numbers, cache size, font size) from the applied state.
    fn sync_preferences_drafts(&mut self) {
        self.shell.preferences.imagery_cache = self.layers.imagery_cache_tiles.to_string();
        self.shell.preferences.background_hex = crate::ui::preferences::color_hex(self.map.background);
        self.shell.preferences.selection_hex = crate::ui::preferences::color_hex(self.map.selection_color);
        self.shell.preferences.playhead_hex = crate::ui::preferences::color_hex(self.map.playhead_color);
        self.shell.preferences.grid_spacing = format!("{}", self.shell.grid.spacing_deg);
        self.shell.preferences.grid_color_hex = crate::ui::preferences::color_hex(self.shell.grid.color);
        self.shell.preferences.grid_origin_lat = format!("{}", self.shell.grid.origin_lat);
        self.shell.preferences.grid_origin_lon = format!("{}", self.shell.grid.origin_lon);
        self.shell.preferences.grid_engineering = self.shell.grid.engineering;
        self.shell.preferences.grid_spacing_m = format!("{}", self.shell.grid.spacing_m);
        self.shell.preferences.grid_rotation = format!("{}", self.shell.grid.rotation_deg);
        self.shell.preferences.font_size = format!("{}", self.shell.font_size);
    }

    /// Opens the tabbed Preferences window (F12), JOSM's `PreferencesAction`.
    pub fn open_preferences(&mut self) {
        self.shell.preferences.open = true;
        self.shell.preferences.error = None;
        self.shell.preferences.message = None;
        self.sync_preferences_drafts();
        // Cancel restores this snapshot; every change applies and saves as it
        // is made, so the dialog needs its own copy of the opening state.
        self.shell.preferences.snapshot = Some(self.saved_settings());
        self.shell.set_status(self.shell.t("Preferences"));
    }

    /// Closes Preferences keeping the changes (they already applied and were
    /// saved): the dialog's Close is JOSM's OK in a dialog without staged
    /// values.
    pub fn close_preferences(&mut self) {
        self.shell.preferences.open = false;
        self.shell.preferences.snapshot = None;
    }

    /// Closes Preferences and discards everything changed since it opened
    /// (JOSM's Cancel): the snapshot is applied back to the running app and
    /// persisted, so a restart does not resurrect the discarded values.
    pub fn cancel_preferences(&mut self) {
        let snapshot = self.shell.preferences.snapshot.take();
        self.shell.preferences.open = false;
        if let Some(saved) = snapshot {
            self.apply_saved_settings(&saved);
            self.remember_ui_settings();
        }
        self.sync_preferences_drafts();
        self.shell.preferences.rebinding = None;
        self.shell.preferences.error = None;
        self.shell.preferences.message = Some(self.shell.t("Changes discarded").to_owned());
        self.shell.set_status(self.shell.t("Preferences cancelled"));
    }

    /// Edit → Merge selection: choose another data layer for the selected
    /// objects, JOSM's `MergeSelectionAction`.
    pub fn open_merge_selection_dialog(&mut self) {
        if self.shell.selection.is_empty() {
            self.shell.set_status(self.shell.t("Select the objects to merge first"));
            return;
        }
        if self.data_layers.len() < 2 {
            self.shell.set_status(self.shell.t("Add another data layer before merging the selection"));
            return;
        }
        self.shell.merge_selection_target = Some(if self.data_layers.active == 0 {
            1
        } else {
            0
        });
        self.shell.merge_selection_error = None;
        self.shell.merge_selection_dialog = true;
        self.shell.set_status(self.shell.t("Merge the selection into another data layer"));
    }

    /// Applies the Merge selection dialog's chosen target layer.
    pub fn merge_selection_into(&mut self, target: usize) {
        match self.merge_selection_into_layer(target) {
            Ok(message) => {
                self.shell.merge_selection_dialog = false;
                self.shell.merge_selection_error = None;
                self.shell.set_status(message);
            }
            Err(error) => {
                self.shell.merge_selection_error = Some(error.clone());
                self.shell.set_status(self.shell.tf("Merge selection failed: {0}", &[&error]));
            }
        }
    }

    /// Starts recording a new key combination in the Shortcuts tab.
    pub fn start_shortcut_rebind(&mut self, command: Command) {
        self.shell.preferences.rebinding = Some(command);
        self.shell.preferences.error = None;
        self.shell.preferences.message = Some(self.shell.tf(
            "Press the new keys for {0} (Esc cancels)",
            &[&self.shell.t(command.title())],
        ));
        self.shell.set_status(self.shell.tf("Press the new keys for {0}...", &[&self.shell.t(command.title())]));
    }

    /// Finishes recording: validates the conflict, stores and persists it.
    pub fn finish_shortcut_rebind(
        &mut self,
        command: Command,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        if key == egui::Key::Escape {
            self.shell.preferences.rebinding = None;
            self.shell.preferences.message = Some("Shortcut rebinding cancelled".to_owned());
            self.shell.set_status(self.shell.t("Shortcut rebinding cancelled"));
            return;
        }
        let binding = KeyBinding::new(modifiers.ctrl, modifiers.alt, modifiers.shift, key);
        if let Some(other) = self.shell.shortcuts.conflict(command, binding) {
            self.shell.preferences.error = Some(self.shell.tf(
                "{0} is already used by {1}; press another combination",
                &[&binding.label(), &self.shell.t(other.title())],
            ));
            return;
        }
        self.shell.shortcuts.set(command, binding);
        self.shell.preferences.rebinding = None;
        self.shell.preferences.error = None;
        self.shell.preferences.message = Some(self.shell.tf(
            "{0} is now {1}",
            &[&self.shell.t(command.title()), &binding.label()],
        ));
        self.shell.set_status(self.shell.tf(
            "{0}: {1}",
            &[&self.shell.t(command.title()), &binding.label()],
        ));
        self.persist_shortcut_settings();
    }

    /// Restores one command's default binding.
    pub fn reset_shortcut(&mut self, command: Command) {
        self.shell.shortcuts.reset(command);
        self.shell.preferences.message = Some(self.shell.tf(
            "{0} is back to {1}",
            &[&self.shell.t(command.title()), &self.shell.shortcuts.label(command)],
        ));
        self.persist_shortcut_settings();
    }

    /// Restores every default binding.
    pub fn reset_all_shortcuts(&mut self) {
        self.shell.shortcuts.reset_all();
        self.shell.preferences.message =
            Some("Every shortcut is back to its default".to_owned());
        self.persist_shortcut_settings();
    }

    fn persist_shortcut_settings(&mut self) {
        if let Err(error) = self.persist_settings() {
            self.shell.preferences.error = Some(error);
        }
        // A rebound key can collide with (or free) a plugin map-mode shortcut.
        self.refresh_plugin_modes();
    }

    pub fn run_command(&mut self, command: Command, ctx: &egui::Context) {
        match command {
            Command::Open => {
                self.pick_open_file();
                self.shell.set_status(self.shell.t("Choose an OSM file to open"));
            }
            Command::Save => {
                let _ = self.save();
            }
            Command::DownloadReferrers => self.download_referrers(),
            Command::UpdateSelection => self.update_selection(),
            Command::UpdateModified => self.update_modified(),
            Command::Quit => self.quit(ctx),
            Command::Undo => self.undo(),
            Command::Redo => self.redo(),
            Command::SelectAll => self.select_all(),
            Command::InvertSelection => self.invert_selection(),
            Command::SelectNonBranchingWaySequences => {
                self.extend_non_branching_way_sequences()
            }
            Command::SelectionList => self.open_selection_list(),
            Command::ZoomToSelection => self.fit_selection(),
            Command::ZoomToLayer => self.fit_layer(),
            Command::ZoomToConflict => self.fit_conflict(),
            Command::ZoomToDownload => self.fit_download(),
            Command::ZoomToProblem => self.fit_problem(),
            Command::ZoomPrevious => self.zoom_previous(),
            Command::ZoomNext => self.zoom_next(),
            Command::JumpToPosition => self.open_jump_dialog(),
            Command::Fullscreen => self.toggle_fullscreen(ctx),
            Command::ToggleDialogs => {
                // Tab belongs to a text field or to the modal window on top;
                // only the plain map shell toggles the panel.
                if !self.modal_open() {
                    self.shell.toggle_dialogs();
                    self.remember_ui_settings();
                }
            }
            Command::Copy => self.copy_selection(),
            Command::CopyCoordinates => self.copy_coordinates(ctx),
            Command::CopyUrl => self.copy_urls(ctx),
            Command::Paste => self.paste_clipboard(),
            Command::PasteAtSource => self.paste_clipboard_at_source(),
            Command::PasteTags => self.paste_tags_to_selection(),
            Command::Duplicate => self.duplicate_selection(),
            Command::Delete => self.delete_selection(),
            Command::DeleteWithReferences => self.delete_selection_with_references(),
            Command::Purge => self.purge_deleted(),
            Command::SplitWay => self.split_selected_way(),
            Command::CombineWays => self.combine_selected_ways(),
            Command::ReverseWay => self.reverse_selected_ways(),
            Command::MergeNodes => self.merge_selected_nodes(),
            Command::MergeSelection => self.open_merge_selection_dialog(),
            Command::JoinNodeToWay => self.join_selected_node_to_way(false),
            Command::MoveNodeOntoWay => self.join_selected_node_to_way(true),
            Command::UnglueNode => self.unglue_selected_node(),
            Command::UnjoinNodeFromWay => self.unjoin_selected_nodes(),
            Command::Search => self.open_search(),
            Command::FollowLine => self.follow_line(),
            Command::AlignInLine => self.align_selected_nodes(true),
            Command::AlignInCircle => self.align_selected_nodes(false),
            Command::CreateCircle => self.create_circle_from_selection(),
            Command::Orthogonalize => self.orthogonalize_selected_ways(),
            Command::CreateMultipolygon => self.create_multipolygon_from_selection(),
            Command::UpdateMultipolygon => self.update_multipolygon_from_selection(),
            Command::JoinAreas => self.join_areas_from_selection(),
            Command::SimplifyWay => self.open_simplify_dialog(),
            Command::DistributeNodes => self.distribute_selection(),
            Command::Mirror => self.mirror_selection(),
            Command::History => self.open_history(),
            Command::ObjectHistory => self.open_object_history(),
            Command::Inspect => self.open_inspect(),
            Command::InfoWeb => self.open_info_web(),
            Command::HistoryWeb => self.open_history_web(),
            Command::Filter => self.open_filter(),
            Command::FilterEnable => self.start_filter_multikey(crate::filter::FilterAction::Enable),
            Command::FilterHide => self.start_filter_multikey(crate::filter::FilterAction::Hide),
            Command::CloseWay => self.close_selected_way(),
            Command::Presets => self.open_presets(),
            Command::PresetsSearchObjects => {
                self.open_presets();
                self.shell.preset_select_objects = true;
            }
            Command::Preferences => self.open_preferences(),
            Command::ToolbarPreferences => self.open_toolbar_preferences(),
            Command::MenuSearch => self.open_menu_search(),
            Command::Help => self.open_help(),
            Command::Fit => self.request_fit(),
            Command::ZoomIn => self.zoom_in(),
            Command::ZoomOut => self.zoom_out(),
            Command::Finish => {
                if !self.commit_imagery_adjust()
                    && self.shell.tool == crate::ui::Tool::Add
                {
                    self.finish_way();
                }
            }
            Command::ToolSelect => self.activate_tool(crate::ui::Tool::Select),
            Command::ToolAdd => self.activate_tool(crate::ui::Tool::Add),
            Command::ToolImprove => self.activate_tool(crate::ui::Tool::Improve),
            Command::ToolSplit => self.activate_tool(crate::ui::Tool::Split),
            Command::ToolExtrude => self.activate_tool(crate::ui::Tool::Extrude),
            Command::Escape => {
                // Esc ends any repeated-click cycle, even when it also closes
                // a dialog or clears the selection below.
                self.click_cycle.reset();
                if !self.close_dialog() && !self.cancel_imagery_adjust() {
                    if self.playhead.cancel(&mut self.media, std::time::Instant::now()) {
                        self.shell.set_status(self.shell.t("Play head position restored"));
                    } else if self.lasso.is_active() {
                        self.lasso_cancel();
                    } else if self.shell.tool == crate::ui::Tool::Add || self.draft.is_active() {
                        self.end_draw_gracefully();
                    } else if self.shell.selection.is_empty() {
                        self.shell.set_status(self.shell.t("Ready"));
                    } else {
                        self.clear_selection();
                    }
                }
            }
        }
    }

    /// Whether a modal window is on top of the shell. Tab must not hide the
    /// dialogs panel behind one; this mirrors the dialogs [`Self::close_dialog`]
    /// closes, plus the file selector.
    pub fn modal_open(&self) -> bool {
        self.shell.confirm_close
            || self.shell.restart_dialog
            || self.gpx_export.open
            || self.preset_form.is_some()
            || self.history.open
            || self.shell.relation_editor.is_open()
            || self.shell.delete_confirm.is_some()
            || self.media.viewer.is_some()
            || self.shell.help.open
            || self.shell.presets_dialog
            || self.shell.search_dialog
            || self.services.download.open
            || self.services.upload.open
            || self.services.notes.detail_open
            || self.services.notes.open
            || self.services.changesets.open
            || self.services.conflicts.open
            || self.session.dialog
            || self.validator.open
            || self.validator.management_open
            || self.shell.open_dialog
            || self.shell.save_dialog
            || self.shell.save_layers_dialog
            || self.shell.move_dialog
            || self.shell.jump_dialog
            || self.shell.simplify_dialog
            || self.shell.about_dialog
            || self.shell.shortcuts_dialog
            || self.shell.history_dialog
            || self.shell.inspect_dialog
            || self.shell.selection_list
            || self.shell.menu_search
            || self.shell.user_list
            || self.filters.open
            || self.shell.preferences.open
            || self.remote_control.dialog
            || self.file_dialog.state() == &egui_file_dialog::DialogState::Open
    }

    /// Closes the top-most shell dialog; returns whether one was open.
    fn close_dialog(&mut self) -> bool {
        if self.shell.confirm_close {
            self.shell.cancel_close();
            return true;
        }
        if self.shell.restart_dialog {
            self.cancel_restart();
            return true;
        }
        if self.gpx_export.open {
            self.gpx_export.open = false;
            return true;
        }
        if self.preset_form.take().is_some() {
            return true;
        }
        if self.history.open {
            self.history.close();
            return true;
        }
        if self.shell.relation_editor.is_open() {
            self.shell.relation_editor.close();
            return true;
        }
        if self.shell.delete_confirm.take().is_some() {
            self.shell.set_status(self.shell.t("Delete cancelled"));
            return true;
        }
        if self.media.viewer.take().is_some() {
            self.media.viewer_texture = None;
            return true;
        }
        if self.shell.help.open {
            self.shell.help.open = false;
            return true;
        }
        let shell = &mut self.shell;
        let services = &mut self.services;
        let session = &mut self.session;
        let validator = &mut self.validator;
        for open in [
            &mut shell.presets_dialog,
            &mut shell.search_dialog,
            &mut services.download.open,
            &mut services.upload.open,
            &mut services.notes.detail_open,
            &mut services.notes.open,
            &mut services.changesets.open,
            &mut services.conflicts.open,
            &mut session.dialog,
            &mut validator.open,
            &mut validator.management_open,
            &mut shell.open_dialog,
            &mut shell.save_dialog,
            &mut shell.save_layers_dialog,
            &mut shell.move_dialog,
            &mut shell.jump_dialog,
            &mut shell.simplify_dialog,
            &mut shell.about_dialog,
            &mut shell.shortcuts_dialog,
            &mut shell.history_dialog,
            &mut shell.inspect_dialog,
            &mut shell.selection_list,
            &mut shell.menu_search,
            &mut shell.user_list,
            &mut self.filters.open,
        ] {
            if *open {
                *open = false;
                return true;
            }
        }
        // Esc cancels Preferences (restoring the opening snapshot) instead of
        // only closing it; every other dialog just closes.
        if self.shell.preferences.open {
            self.cancel_preferences();
            return true;
        }
        if self.remote_control.dialog {
            self.remote_control.dialog = false;
            return true;
        }
        false
    }

    /// Closes the frontmost modal exactly like Esc; returns whether one was
    /// open. The script runner uses it to open and dismiss real dialogs.
    pub fn dismiss_top_dialog(&mut self) -> bool {
        self.close_dialog()
    }

    /// Draws one frame of the whole shell.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        // The text boundary uses the same direction as the layout: a forced
        // preference overrides the language for both.
        let direction_preference =
            crate::i18n::DirectionPreference::from_setting(&self.shell.preferences.direction);
        crate::bidi::set_base_direction(match direction_preference {
            crate::i18n::DirectionPreference::Auto => None,
            forced => Some(forced.resolve(self.shell.language)),
        });
        crate::bidi::set_current_direction(direction_preference.resolve(self.shell.language));
        if self.applied_theme != Some(self.shell.theme)
            || self.applied_font_size != Some(self.shell.font_size)
        {
            theme::apply(ui.ctx(), self.shell.theme, self.shell.font_size);
            self.applied_theme = Some(self.shell.theme);
            self.applied_font_size = Some(self.shell.font_size);
        }
        // The interface scale multiplies the monitor's own scale factor:
        // pixels_per_point is points per logical point times the native
        // scale, so a 2x display is not flattened back to 1x here.
        ui.ctx().set_pixels_per_point(theme::pixels_per_point(
            self.shell.ui_scale,
            ui.ctx().native_pixels_per_point(),
        ));
        let title = if self.dirty {
            "ROSM • unsaved changes"
        } else {
            "ROSM"
        };
        if self.applied_title.as_deref() != Some(title) {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Title(title.to_owned()));
            self.applied_title = Some(title.to_owned());
        }
        // While the side panels are hidden nothing in them may keep keyboard
        // focus: a stray focus would make the next Tab look like typing.
        if self.shell.dialogs_hidden && !self.modal_open() {
            ui.ctx().memory_mut(|memory| {
                if let Some(id) = memory.focused() {
                    memory.surrender_focus(id);
                }
            });
        }
        shortcuts::handle(self, ui.ctx());
        drop_target::handle_dropped(self, ui.ctx());
        self.handle_close_request(ui.ctx());
        self.autosave_tick();
        self.poll_autosave();
        self.poll_remote_control();
        self.poll_oauth_redirect();
        // A catalogue fetch runs on its own thread; pick up a finished one
        // and keep repainting while it is still running.
        if self.layers.imagery_catalogue.poll() {
            ui.ctx().request_repaint();
        }
        if self.layers.imagery_catalogue.fetching || self.layers.imagery_catalogue.loading {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(500));
        }
        self.collect_plugin_log();
        menu::show(self, ui);
        toolbar::show(self, ui);
        status::show(self, ui);
        // Tab hides both side panels (JOSM's dialogs panel) so the map gets
        // the whole window.
        if !self.shell.dialogs_hidden {
            tool_strip::show(self, ui);
            docks::show_right(self, ui);
        }
        crate::ui::media::prepare(self, ui.ctx());
        canvas::show(self, ui);
        // After the canvas, so a floating window already knows the map area.
        toolbar::preferences_window(self, ui);
        menu::windows(self, ui);
        crate::ui::plugin_log::windows(self, ui);
        preferences::windows(self, ui);
        crate::ui::help::windows(self, ui);
        crate::ui::inspect::windows(self, ui);
        crate::ui::filters::windows(self, ui);
        crate::ui::selection::windows(self, ui);
        crate::ui::minimap::windows(self, ui);
        crate::ui::palette::windows(self, ui);
        crate::ui::navigation::windows(self, ui);
        crate::ui::users::windows(self, ui);
        services::windows(self, ui);
        crate::ui::layers::windows(self, ui);
        crate::ui::imagery::windows(self, ui);
        crate::ui::session::windows(self, ui);
        crate::ui::recovery::windows(self, ui);
        crate::ui::validator::windows(self, ui);
        relations::windows(self, ui);
        restart::windows(self, ui);
        gpx_export::windows(self, ui);
        presets::windows(self, ui);
        crate::ui::history::windows(self, ui);
        crate::ui::media::windows(self, ui);
        remote::windows(self, ui);
        cheatsheet::windows(self, ui);
        drop_target::show_hint(self, ui);
        crate::ui::windows::collect(self, ui.ctx());
        self.poll_file_dialog(ui.ctx());
    }
}

impl eframe::App for RosmApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let start = std::time::Instant::now();
        let policy = self.shell.performance.policy();
        if self.perf.tick(start, &policy) {
            // A level change invalidates the pan cache; draw the next frame at
            // the new level even if the user has stopped moving.
            ui.ctx().request_repaint();
        }
        self.map.set_adaptive_level(self.perf.level());
        self.show(ui);
        // egui queues browser requests as output commands; the native eframe
        // backend does not act on them, so the app opens them itself.
        for url in crate::links::take_open_urls(ui.ctx()) {
            self.open_external_url(&url);
        }
        self.perf
            .finish(start.elapsed(), self.map.last_stats().estimated_vertices());
    }

    fn on_exit(&mut self) {
        self.finish_session();
        if let Err(error) = self.persist_settings() {
            eprintln!("warning: could not save the window geometry: {error}");
        }
    }
}

/// A safe file-name stem for a layer name: letters, digits, `-` and `_` kept,
/// everything else replaced by `_`.
fn save_file_stem(name: &str) -> String {
    let stem: String = name
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if stem.is_empty() {
        "layer".to_owned()
    } else {
        stem
    }
}

/// Reads an OSM file: the compression comes from the magic bytes and the
/// payload (OSM XML or PBF) from the content, so a wrong extension is fine.
pub fn read_osm_file(path: &Path) -> io::Result<DataSet> {
    rosm_core::formats::read_osm_file(path)
}

/// JOSM's `###0.0######` decimal-degrees format: seven decimals at most and
/// at least one, so a whole-number latitude still carries its `.0`.
/// A plugin overlay colour as an egui colour, keeping its alpha.
fn plugin_color([red, green, blue, alpha]: [u8; 4]) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(red, green, blue, alpha)
}

/// The parts of the hook context that affect a guest's answer, so the overlay
/// cache rebuilds when the selection or the viewport moves. Coordinates are
/// rounded to six decimals (about 0.1 m) to avoid a rebuild per sub-pixel pan.
fn plugin_context_signature(context: &rosm_core::plugin::PluginContext<'_>) -> String {
    let ids: Vec<String> = context
        .selection
        .iter()
        .map(|selected| {
            let kind = match selected.primitive {
                rosm_core::Primitive::Node(_) => "node",
                rosm_core::Primitive::Way(_) => "way",
                rosm_core::Primitive::Relation(_) => "relation",
            };
            format!("{kind}:{}", selected.primitive.id())
        })
        .collect();
    let viewport = context.viewport.map_or_else(
        || "none".to_owned(),
        |bounds| {
            format!(
                "{:.6},{:.6},{:.6},{:.6}",
                bounds.min_lat, bounds.min_lon, bounds.max_lat, bounds.max_lon
            )
        },
    );
    let layer = context.active_layer.as_ref().map_or_else(
        || "none".to_owned(),
        |layer| {
            let extent = layer.extent.map_or_else(
                || "none".to_owned(),
                |bounds| {
                    format!(
                        "{:.6},{:.6},{:.6},{:.6}",
                        bounds.min_lat, bounds.min_lon, bounds.max_lat, bounds.max_lon
                    )
                },
            );
            format!("{}:{extent}", layer.name)
        },
    );
    format!("{}|{viewport}|{layer}", ids.join(","))
}

fn format_decimal_degrees(value: f64) -> String {
    let mut text = format!("{value:.7}");
    while text.ends_with('0') && !text.ends_with(".0") {
        text.pop();
    }
    text
}

/// Writes an OSM file: PBF for a `.pbf` name, OSM XML otherwise, and
/// gzip-compressed when the chosen name ends in `.gz` (`map.osm.gz`).
pub fn write_osm_file(path: &Path, data: &DataSet) -> io::Result<()> {
    rosm_core::formats::write_osm_file(path, data)
}

/// Whether a relation's tags make it a route (or route master/superroute),
/// where added member roles are numbered.
fn is_route_relation(tags: &rosm_core::model::Tags) -> bool {
    matches!(
        tags.get("type"),
        Some("route" | "route_master" | "superroute")
    )
}

/// Whether one primitive is a closed way (at least a triangle).
fn is_closed_way(data: &DataSet, primitive: PrimitiveRef) -> bool {
    match primitive {
        PrimitiveRef::Way(id) => data.way(id).is_some_and(|way| {
            way.nodes.len() >= 3 && way.nodes.first() == way.nodes.last()
        }),
        _ => false,
    }
}

/// The `type` a new relation from `selection` starts with: a multipolygon
/// when closed ways are selected, a route for nodes and open ways, and a
/// collection for relations or node-only selections.
/// The JOSM preset type of a primitive: a closed way is `closedway` and a
/// multipolygon relation is `multipolygon`, distinct from a plain way or
/// relation, exactly like `TaggingPresetType.forPrimitive`.
pub(crate) fn preset_kind_of(data: &DataSet, primitive: PrimitiveRef) -> rosm_core::preset::PresetKind {
    use rosm_core::preset::PresetKind;
    match primitive {
        PrimitiveRef::Node(_) => PresetKind::Node,
        PrimitiveRef::Way(_) if is_closed_way(data, primitive) => PresetKind::ClosedWay,
        PrimitiveRef::Way(_) => PresetKind::Way,
        PrimitiveRef::Relation(id)
            if data
                .relation(id)
                .is_some_and(|relation| relation.tags.get("type") == Some("multipolygon")) =>
        {
            PresetKind::Multipolygon
        }
        PrimitiveRef::Relation(_) => PresetKind::Relation,
    }
}

fn suggested_relation_type(data: &DataSet, selection: &[PrimitiveRef]) -> &'static str {
    if selection
        .iter()
        .any(|primitive| matches!(primitive, PrimitiveRef::Relation(_)))
        || selection
            .iter()
            .all(|primitive| matches!(primitive, PrimitiveRef::Node(_)))
    {
        return "collection";
    }
    if selection
        .iter()
        .any(|primitive| is_closed_way(data, *primitive))
    {
        return "multipolygon";
    }
    "route"
}

/// Whether a preset member type accepts one primitive. Closed-way and
/// multipolygon roles also accept a closed way.
fn preset_kind_accepts(
    kind: rosm_core::preset::PresetKind,
    primitive: PrimitiveRef,
    data: &DataSet,
) -> bool {
    use rosm_core::preset::PresetKind;
    match kind {
        PresetKind::Node => matches!(primitive, PrimitiveRef::Node(_)),
        PresetKind::Way => matches!(primitive, PrimitiveRef::Way(_)),
        PresetKind::ClosedWay | PresetKind::Multipolygon => {
            is_closed_way(data, primitive)
        }
        PresetKind::Relation => matches!(primitive, PrimitiveRef::Relation(_)),
    }
}

/// Adds a dashed polyline to `painter`, walking it in screen space so the dash
/// pattern stays even across segment boundaries.
pub(crate) fn dashed_polyline(
    painter: &egui::Painter,
    points: &[egui::Pos2],
    stroke: egui::Stroke,
    dash: f32,
    gap: f32,
) {
    if points.len() < 2 {
        return;
    }
    let clip = painter.clip_rect();
    let mut drawing = true;
    let mut left = dash;
    for pair in points.windows(2) {
        // Clip before stepping: a line that crosses the whole viewport at a
        // high zoom has millions of dashes off screen, and an unbounded loop
        // here would hang the frame.
        let Some((clipped_start, clipped_end)) =
            clip_segment(pair[0], pair[1], clip)
        else {
            continue;
        };
        let (mut start, end) = (clipped_start, clipped_end);
        let mut remaining = start.distance(end);
        while remaining > 1e-4 {
            let direction = (end - start).normalized();
            let step = left.min(remaining);
            let next = start + direction * step;
            if drawing {
                painter.line_segment([start, next], stroke);
            }
            start = next;
            remaining -= step;
            left -= step;
            if left <= 1e-4 {
                drawing = !drawing;
                left = if drawing { dash } else { gap };
            }
        }
    }
}

/// Clips the segment `start`-`end` to `rect` (Liang-Barsky). `None` when the
/// segment misses the rectangle entirely; a non-finite coordinate yields a
/// degenerate segment the dash loop skips.
fn clip_segment(
    start: egui::Pos2,
    end: egui::Pos2,
    rect: egui::Rect,
) -> Option<(egui::Pos2, egui::Pos2)> {
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    let delta = end - start;
    for (p, q) in [
        (-delta.x, start.x - rect.min.x),
        (delta.x, rect.max.x - start.x),
        (-delta.y, start.y - rect.min.y),
        (delta.y, rect.max.y - start.y),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    Some((start + delta * t0, start + delta * t1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> RosmApp {
        RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'><tag k='name' v='A'/></node>
              <node id='2' lat='52.91' lon='8.41'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
            </osm>"#,
        ))
    }

    #[test]
    fn preferences_cancel_restores_the_opening_snapshot_and_close_keeps_changes() {
        let mut app = app();
        app.map.show_nodes = true;
        let theme = app.shell.theme;
        app.open_preferences();
        assert!(app.shell.preferences.snapshot.is_some());
        app.map.show_nodes = false;
        app.shell.theme = crate::ui::ThemeMode::Dark;
        app.cancel_preferences();
        assert!(app.map.show_nodes, "Cancel restores the opening value");
        assert_eq!(app.shell.theme, theme, "Cancel restores the theme");
        assert!(!app.shell.preferences.open);
        assert_eq!(app.shell.preferences.snapshot, None);

        app.open_preferences();
        app.map.show_nodes = false;
        app.close_preferences();
        assert!(!app.map.show_nodes, "Close keeps the change");
        assert!(!app.shell.preferences.open);
        assert_eq!(app.shell.preferences.snapshot, None);
    }

    #[test]
    fn escape_cancels_preferences_but_other_dialogs_only_close() {
        let mut app = app();
        app.open_preferences();
        app.map.show_nodes = false;
        assert!(app.close_dialog(), "Esc closes Preferences");
        assert!(app.map.show_nodes, "Esc is Cancel, so the change is discarded");
        assert!(!app.shell.preferences.open);

        app.shell.about_dialog = true;
        assert!(app.close_dialog());
        assert!(!app.shell.about_dialog);
    }

    #[test]
    fn the_language_choice_switches_in_place_and_resolves_system() {
        let mut app = app();
        assert_eq!(app.shell.language.code(), "en");
        app.set_language("de");
        assert_eq!(app.shell.preferences.language, "de");
        assert_eq!(app.shell.language.code(), "de");
        assert_eq!(app.shell.language.t("Preferences"), "Einstellungen");
        assert!(
            app.file_dialog
                .labels_mut()
                .title_select_file
                .contains("Datei öffnen"),
            "{:?}",
            app.file_dialog.labels_mut().title_select_file
        );
        assert_eq!(
            app.shell.language.t("A string no catalog carries"),
            "A string no catalog carries"
        );
        app.set_language("nonsense");
        assert_eq!(app.shell.language.code(), "en");
        app.set_language("");
        assert_eq!(app.shell.preferences.language, crate::i18n::SYSTEM_SETTING);
        assert_eq!(
            app.shell.language.code(),
            crate::i18n::Language::from_setting(crate::i18n::SYSTEM_SETTING).code()
        );
    }

    #[test]
    fn switching_the_language_relocalizes_preset_names_in_place() {
        let mut app = app();
        app.presets = rosm_core::preset::PresetCatalog::parse(
            r#"<presets><item name="Parking" name_context="car" /></presets>"#,
        );
        app.presets_full = true;
        let item = app.presets.items[0].clone();
        let name = |app: &RosmApp| crate::preset_text::PresetTr::new(app.shell.language).item_name(&item);
        assert_eq!(name(&app), "Parking");
        app.set_language("de");
        assert_eq!(name(&app), "Parken");
        app.set_language("ja");
        let japanese = name(&app);
        assert_ne!(japanese, "Parking");
        app.set_language("ar");
        let arabic = name(&app);
        assert!(
            arabic.chars().any(|ch| ('\u{0600}'..='\u{06FF}').contains(&ch)),
            "{arabic}"
        );
        app.set_language("en");
        assert_eq!(name(&app), "Parking");
    }

    #[test]
    fn the_language_picker_lists_russian_and_switches_to_it() {
        let mut app = app();
        // The Preferences picker iterates Language::all(), so the Russian
        // entry is present with its own display name and its coverage.
        let ru = crate::i18n::Language::all()
            .find(|language| language.code() == "ru")
            .expect("the language picker lists Russian");
        assert_eq!(ru.name(), "Русский");
        assert!(
            ru.label().starts_with("Русский (ru, 100%)"),
            "{}",
            ru.label()
        );
        // Selecting it switches the UI strings immediately.
        app.set_language("ru");
        assert_eq!(app.shell.language.code(), "ru");
        assert_eq!(app.shell.language.t("Preferences"), "Настройки");
        assert_eq!(app.shell.language.t("File"), "Файл");
        assert_eq!(app.shell.language.t("Edit"), "Правка");
        assert_eq!(app.shell.language.t("View"), "Вид");
        assert_eq!(app.shell.language.t("Help"), "Справка");
        assert_eq!(app.shell.language.t("Layers"), "Слои");
        assert_eq!(app.shell.language.t("Tags"), "Теги");
    }

    #[test]
    fn the_language_picker_lists_chinese_and_japanese_and_switches_to_them() {
        let mut app = app();
        for (code, name) in [("zh_CN", "简体中文"), ("zh_TW", "繁體中文"), ("ja", "日本語")] {
            let language = crate::i18n::Language::all()
                .find(|language| language.code() == code)
                .unwrap_or_else(|| panic!("the language picker lists {code}"));
            assert_eq!(language.name(), name);
            assert!(!language.is_rtl(), "{code} is left to right");
        }
        // Selecting a CJK catalog switches the UI and inserts the invisible
        // break opportunities the wrapper uses inside Chinese/Japanese text.
        app.set_language("zh_CN");
        assert_eq!(app.shell.language.code(), "zh_CN");
        let preferences = app.shell.language.t("Preferences");
        assert_ne!(preferences, "Preferences");
        assert!(
            preferences.replace('\u{200B}', "") != "Preferences",
            "the Chinese catalog translates Preferences"
        );
        app.set_language("ja");
        assert_eq!(app.shell.language.code(), "ja");
        assert_ne!(app.shell.language.t("Preferences"), "Preferences");
        app.set_language("en");
    }

    #[test]
    fn an_untrusted_guest_is_disabled_until_its_hash_is_trusted() {
        const GUEST: &str =
            include_str!("../../rosm-core/tests/plugins/selection-info.wat");
        let dir = std::env::temp_dir().join(format!(
            "rosm-gui-plugin-trust-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let module = dir.join("selection-info.wat");
        std::fs::write(&module, GUEST).unwrap();

        let mut app = app();
        app.load_wasm_plugins_from(&dir);
        let hash = app
            .plugins
            .plugin("selection-info")
            .expect("the guest is listed")
            .content_hash()
            .expect("a disk module has a hash")
            .to_owned();
        assert!(!app.plugins.plugin("selection-info").unwrap().is_trusted());
        assert!(app
            .plugins
            .plugin("selection-info")
            .unwrap()
            .trust_reason()
            .unwrap()
            .contains("allow-list"));

        // The checkbox cannot start it while untrusted.
        app.plugins.set_preference("selection-info", true);
        app.plugins.apply_preferences();
        assert!(!app.plugins.is_active("selection-info"));

        // Trusting the exact hash is the only way in.
        app.trust_plugin(&module, &hash);
        app.plugins.set_preference("selection-info", true);
        app.plugins.apply_preferences();
        assert!(app.plugins.is_active("selection-info"));

        // The hook context carries selection and viewport to the guest.
        let mut node = rosm_core::model::Node::new(7, 52.5, 13.4);
        node.tags.put("amenity", "bench");
        app.editor.data.insert_node(node);
        app.shell.selection.set(PrimitiveRef::Node(7));
        app.last_map_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 600.0),
        ));
        let overlays = app.plugin_overlays();
        assert!(matches!(
            overlays.as_slice(),
            [rosm_core::plugin::MapOverlay::Text { text, .. }] if text == "Selection active"
        ));
        drop(overlays);

        // Changing the bytes at the trusted path drops the trust.
        std::fs::write(&module, GUEST.replace("Selection info", "Changed info")).unwrap();
        app.load_wasm_plugins_from(&dir);
        assert!(!app.plugins.plugin("selection-info").unwrap().is_trusted());
        assert!(app
            .plugins
            .plugin("selection-info")
            .unwrap()
            .trust_reason()
            .unwrap()
            .contains("changed since it was trusted"));
        assert!(app.plugin_trust.trusted_hash(&module).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_restores_a_trusted_guest_enable_choice() {
        let dir = std::env::temp_dir().join(format!(
            "rosm-gui-plugin-startup-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let guest = r#"
        (module
          (memory (export "memory") 1)
          (data (i32.const 1024) "startup")
          (data (i32.const 1032) "Startup plugin")
          (func (export "alloc") (param i32) (result i32) (i32.const 512))
          (func (export "plugin_id") (result i64) (i64.const 0x040000000007))
          (func (export "plugin_name") (result i64) (i64.const 0x04080000000E))
          (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
          (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
        )"#;
        let module = dir.join("startup.wat");
        std::fs::write(&module, guest).unwrap();
        let hash = rosm_core::plugin::trust::sha256_hex(guest.as_bytes());

        // Startup order: settings (with the allow-list) load first, then the
        // module scan, then the saved enable choices are applied.
        let mut app = app();
        app.plugin_trust.trust(&module, &hash);
        app.load_wasm_plugins_from(&dir);

        let config = dir.join("settings.toml");
        let mut saved = crate::settings::SavedSettings::default();
        saved.plugins.insert("startup".to_owned(), true);
        saved.plugin_trust.insert(module.display().to_string(), hash);
        saved.save(&config).unwrap();
        app.settings_path = Some(config);

        assert!(!app.plugins.is_active("startup"));
        app.restore_plugin_choices();
        assert!(app.plugins.is_active("startup"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plugin_overlays_follow_the_document_and_the_active_set() {
        let mut app = app();
        app.plugins.set_preference("fixme-checker", true);
        app.plugins.apply_preferences();
        assert!(app.plugin_overlays().is_empty());

        let mut node = rosm_core::model::Node::new(99, 52.9, 8.4);
        node.tags.put("fixme", "survey");
        app.editor.data.insert_node(node);
        app.invalidate_caches();
        {
            let overlays = app.plugin_overlays();
            assert_eq!(overlays.len(), 1);
            assert!(matches!(
                overlays[0],
                rosm_core::plugin::MapOverlay::Marker { lat, lon, .. }
                    if (lat - 52.9).abs() < 1e-12 && (lon - 8.4).abs() < 1e-12
            ));
        }

        app.plugins.set_preference("fixme-checker", false);
        app.plugins.apply_preferences();
        assert!(app.plugin_overlays().is_empty());
    }

    #[test]
    fn plugin_commands_apply_host_actions_and_keep_their_settings() {
        let guest = include_str!("../../rosm-core/tests/plugins/settings-commands.wat");
        let mut app = app();
        let plugin =
            rosm_core::plugin::wasm::WasmPlugin::from_bytes(guest.as_bytes(), Default::default())
                .expect("loads");
        app.plugins = rosm_core::plugin::Registry::with_builtins_and(vec![Box::new(plugin)]);
        assert!(app.plugins.set_preference("settings-commands", true));
        app.plugins.apply_preferences();

        let commands = app.plugins.commands();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].1.id, "greet");

        app.run_plugin_command("settings-commands", "greet");
        assert_eq!(app.shell.status, "Greeted from WAT");
        assert_eq!(
            app.shell.plugin_message.as_deref(),
            Some("Hello from the WAT guest")
        );
        assert!(!app.plugin_log.borrow().is_empty());
        let settings = app.plugins.plugin_settings();
        assert_eq!(
            settings["settings-commands"]["last-command"], "greet",
            "the guest wrote a setting"
        );

        // An unknown command is a no-op, not an error in the UI.
        app.shell.status.clear();
        app.run_plugin_command("settings-commands", "missing");
        assert!(app.shell.status.is_empty());
    }

    /// Registers one WAT guest, enables it, and refreshes the map modes.
    fn app_with_guest(guest: &str) -> (RosmApp, String) {
        let mut app = app();
        let plugin =
            rosm_core::plugin::wasm::WasmPlugin::from_bytes(guest.as_bytes(), Default::default())
                .expect("loads");
        app.plugins = rosm_core::plugin::Registry::with_builtins_and(vec![Box::new(plugin)]);
        let id = app.plugins.all().last().unwrap().id().to_owned();
        assert!(app.plugins.set_preference(&id, true));
        app.plugins.apply_preferences();
        app.refresh_plugin_modes();
        (app, id)
    }

    /// A v2 guest with the given `map_modes` JSON and `map_mode_event` answer.
    fn v2_guest(modes: &str, answer: &str) -> String {
        let (modes_len, answer_len) = (modes.len(), answer.len());
        let escape = |text: &str| text.replace('\\', "\\\\").replace('"', "\\\"");
        format!(
            r#"
(module
  (memory (export "memory") 1)
  (data (i32.const 1024) "probe")
  (data (i32.const 1032) "Probe plugin")
  (data (i32.const 2048) "{modes}")
  (data (i32.const 4096) "{answer}")
  (func (export "alloc") (param i32) (result i32) (i32.const 512))
  (func (export "plugin_id") (result i64) (i64.const 0x040000000005))
  (func (export "plugin_name") (result i64) (i64.const 0x04080000000C))
  (func (export "abi_version") (result i32) (i32.const 2))
  (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
  (func (export "map_modes") (result i64) (i64.const 0x00000800{modes_len:08X}))
  (func (export "map_mode_event") (param i32 i32) (result i64) (i64.const 0x00001000{answer_len:08X}))
)"#,
            modes = escape(modes),
            answer = escape(answer),
        )
    }

    #[test]
    fn a_plugin_map_mode_toggles_from_its_shortcut_and_escape_leaves_it() {
        let guest = include_str!("../../rosm-core/tests/plugins/example.wat");
        let (mut app, id) = app_with_guest(guest);
        assert_eq!(id, "example");
        assert_eq!(app.plugin_map_modes.len(), 1);
        assert_eq!(app.plugin_map_modes[0].1.name, "Buildings");
        assert_eq!(app.plugin_map_modes[0].1.shortcut.as_deref(), Some("B"));

        // B selects the mode.
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: egui::Key::B,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut output =
            ctx.run_ui(input, |ui| crate::ui::shortcuts::handle(&mut app, ui.ctx()));
        output.textures_delta.clear();
        assert_eq!(
            app.plugin_mode.as_ref().map(|active| active.mode.id.as_str()),
            Some("buildings")
        );
        // The status line names the mode while it is active.
        assert!(app.shell.status.contains("Buildings"), "{}", app.shell.status);

        // Escape leaves it.
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut output =
            ctx.run_ui(input, |ui| crate::ui::shortcuts::handle(&mut app, ui.ctx()));
        output.textures_delta.clear();
        assert!(app.plugin_mode.is_none());
    }

    #[test]
    fn alt_z_reaches_the_active_plugin_map_mode_and_switches_shape() {
        let mut app = app_with_bundled_buildings_tools();
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        app.last_map_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(800.0, 600.0),
        ));
        let ctx = egui::Context::default();
        let key = |app: &mut RosmApp, key, modifiers| {
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            });
            let mut output =
                ctx.run_ui(input, |ui| crate::ui::shortcuts::handle(app, ui.ctx()));
            output.textures_delta.clear();
        };
        key(&mut app, egui::Key::Z, egui::Modifiers::ALT);
        assert!(
            app.shell.status.contains("Circle mode"),
            "Alt+Z switched the shape: {}",
            app.shell.status
        );
        key(&mut app, egui::Key::R, egui::Modifiers::ALT);
        assert!(
            app.shell.status.contains("Rectangle mode"),
            "Alt+R switched it back: {}",
            app.shell.status
        );
    }


    #[test]
    fn a_plugin_map_mode_edit_is_one_undo_step_with_tags_and_geometry() {
        let guest = include_str!("../../rosm-core/tests/plugins/example.wat");
        let (mut app, _) = app_with_guest(guest);
        app.toggle_plugin_map_mode("example", "buildings");
        assert!(app.plugin_mode.is_some());
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        let undo_before = app.editor.undo_len();

        app.dispatch_plugin_map_mode_event(
            rosm_core::plugin::MapModeEventKind::Press,
            Some((400.0, 300.0)),
            rect,
            1,
            rosm_core::plugin::Modifiers::default(),
        );
        app.dispatch_plugin_map_mode_event(
            rosm_core::plugin::MapModeEventKind::Drag,
            Some((410.0, 310.0)),
            rect,
            1,
            rosm_core::plugin::Modifiers::default(),
        );
        app.dispatch_plugin_map_mode_event(
            rosm_core::plugin::MapModeEventKind::Release,
            Some((410.0, 310.0)),
            rect,
            0,
            rosm_core::plugin::Modifiers::default(),
        );
        assert_eq!(app.editor.undo_len(), undo_before + 1, "one undo step");
        assert!(app.dirty, "the active layer is dirty");
        assert_eq!(app.shell.status, "added a WAT shed");
        let way_id = app
            .editor
            .data
            .ways
            .values()
            .find(|way| way.tags.get("building") == Some("yes"))
            .map(|way| way.id)
            .expect("the guest's way");
        let way = app.editor.data.way(way_id).unwrap().clone();
        assert_eq!(way.tags.get("name"), Some("WAT shed"));
        assert_eq!(way.nodes.len(), 3);
        assert_eq!(way.nodes[0], way.nodes[2], "the way is closed");
        let first = app.editor.data.node(way.nodes[0]).unwrap();
        let second = app.editor.data.node(way.nodes[1]).unwrap();
        assert!((first.lat - 52.5).abs() < 1e-9 && (first.lon - 13.4).abs() < 1e-9);
        assert!((second.lat - 52.51).abs() < 1e-9 && (second.lon - 13.41).abs() < 1e-9);

        // Undo removes the way and the nodes it created.
        app.editor.undo();
        assert!(app.editor.data.way(way_id).is_none());
        assert!(app.editor.data.node(way.nodes[0]).is_none());
    }

    fn app_with_bundled_buildings_tools() -> RosmApp {
        let mut app = app();
        let bytes = crate::bundled_plugins::BUNDLED
            .iter()
            .find(|(name, _)| name.starts_with("buildings_tools"))
            .map(|(_, bytes)| *bytes)
            .expect("the bundled buildings tools module");
        let plugin = rosm_core::plugin::wasm::WasmPlugin::from_bytes(bytes, Default::default())
            .expect("the bundled guest loads");
        app.plugins = rosm_core::plugin::Registry::with_builtins_and(vec![Box::new(plugin)]);
        assert!(app.plugins.set_preference("buildings-tools", true));
        app.plugins.apply_preferences();
        app.refresh_plugin_modes();
        app
    }

    #[test]
    fn the_bundled_buildings_tools_draws_a_selected_building_in_one_undo_step() {
        use rosm_core::plugin::{MapModeEventKind, Modifiers};

        let mut app = app_with_bundled_buildings_tools();
        assert_eq!(app.plugin_map_modes.len(), 1, "{:?}", app.plugin_mode_errors);
        assert_eq!(app.plugin_map_modes[0].0, "buildings-tools");
        assert_eq!(app.plugin_map_modes[0].1.shortcut.as_deref(), Some("B"));
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        assert!(app.plugin_mode.is_some());
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        let (undo_before, ways_before) = (app.editor.undo_len(), app.editor.data.ways.len());
        let existing: std::collections::BTreeSet<i64> =
            app.editor.data.ways.keys().copied().collect();

        // Drag one wall, release, then click on the opposite side.
        for (kind, position, buttons) in [
            (MapModeEventKind::Press, (400.0, 300.0), 1),
            (MapModeEventKind::Drag, (480.0, 300.0), 1),
            (MapModeEventKind::Release, (480.0, 300.0), 0),
            (MapModeEventKind::Press, (440.0, 340.0), 1),
        ] {
            app.dispatch_plugin_map_mode_event(
                kind,
                Some(position),
                rect,
                buttons,
                Modifiers::default(),
            );
        }
        assert_eq!(app.editor.data.ways.len(), ways_before + 1);
        assert_eq!(app.editor.undo_len(), undo_before + 1, "one undo step");
        assert!(app.dirty);
        let way = app
            .editor
            .data
            .ways
            .values()
            .find(|way| !existing.contains(&way.id))
            .expect("the new way")
            .clone();
        assert_eq!(way.tags.get("building"), Some("yes"));
        assert_eq!(way.nodes.len(), 5);
        assert_eq!(way.nodes[0], way.nodes[4], "the ring is closed");
        assert!(
            app.shell
                .selection
                .items()
                .contains(&PrimitiveRef::Way(way.id)),
            "auto-select returns the new building"
        );
        assert!(app.shell.status.starts_with("Building added: "), "{}", app.shell.status);

        // Undo removes the way and the four nodes it created.
        let nodes: Vec<i64> = way.nodes.clone();
        app.editor.undo();
        assert!(app.editor.data.way(way.id).is_none());
        assert!(nodes.iter().all(|id| app.editor.data.node(*id).is_none()));
    }

    #[test]
    fn a_plugin_map_mode_reports_hover_and_previews_every_stage() {
        use rosm_core::plugin::{HoverTarget, MapModeEventKind, Modifiers};

        let mut app = app_with_bundled_buildings_tools();
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        app.map.fit_bounds(rect, 52.895, 8.395, 52.915, 8.415);

        // The host hit test under the pointer: an existing node first, then a
        // way segment with the pointer projected onto it.
        let node_pos = app.map.screen_pos(rect, 52.90, 8.40);
        assert_eq!(
            app.plugin_hover(rect, node_pos),
            Some(HoverTarget::Node {
                id: 1,
                lat: 52.90,
                lon: 8.40
            })
        );
        let a = app.map.screen_pos(rect, 52.90, 8.40);
        let b = app.map.screen_pos(rect, 52.91, 8.41);
        let on_way = a + (b - a) * 0.5;
        let hover = app.plugin_hover(rect, on_way).expect("the way under the pointer");
        let HoverTarget::Way {
            id,
            segment,
            lat,
            lon,
        } = hover
        else {
            panic!("expected a way, got {hover:?}");
        };
        assert_eq!((id, segment), (10, 0));
        assert!(
            app.map.screen_pos(rect, lat, lon).distance(on_way) < 2.0,
            "the reported point is on the segment"
        );

        let wall_end = node_pos + egui::vec2(120.0, 0.0);
        let depth = wall_end + egui::vec2(0.0, -140.0);
        let dispatch = |app: &mut RosmApp, kind, pos: egui::Pos2| {
            let buttons = if kind == MapModeEventKind::Press { 1 } else { 0 };
            app.dispatch_plugin_map_mode_event(
                kind,
                Some((pos.x, pos.y)),
                rect,
                buttons,
                Modifiers::default(),
            );
        };

        // Click 1: the corner; the wall preview follows the pointer.
        dispatch(&mut app, MapModeEventKind::Press, node_pos);
        assert!(app.plugin_preview.is_some(), "wall preview after corner 1");
        dispatch(&mut app, MapModeEventKind::Move, wall_end);
        assert!(app.shell.status.starts_with("Wall "), "{}", app.shell.status);
        assert!(app.shell.status.ends_with("- click to set"), "{}", app.shell.status);
        assert!(
            (app.plugin_cursor_angle - 90.0).abs() < 1.0,
            "the eastward wall turns the crosshair, got {}",
            app.plugin_cursor_angle
        );
        // Click 2: the wall; the rectangle preview follows the pointer.
        dispatch(&mut app, MapModeEventKind::Press, wall_end);
        dispatch(&mut app, MapModeEventKind::Move, depth);
        let preview = app.plugin_preview.as_ref().expect("the rectangle preview");
        assert_eq!(preview.nodes.len(), 4, "all four corners are drawn");
        assert_eq!(preview.polylines[0].len(), 5, "the preview ring is closed");
        // Click 3: the building; the preview is gone and one undo step exists.
        let undo_before = app.editor.undo_len();
        dispatch(&mut app, MapModeEventKind::Press, depth);
        assert!(app.plugin_preview.is_none(), "the last click clears the preview");
        assert_eq!(app.editor.undo_len(), undo_before + 1);
        let way = app
            .editor
            .data
            .ways
            .values()
            .find(|way| way.tags.get("building") == Some("yes"))
            .expect("the building")
            .clone();
        assert_eq!(way.nodes[0], 1, "the clicked node was reused");
        assert_eq!(way.nodes[4], 1, "the ring closes on the same node");
        assert!(
            app.shell
                .selection
                .items()
                .contains(&PrimitiveRef::Way(way.id)),
            "auto-select returns the building"
        );
        app.editor.undo();
        assert!(app.editor.data.way(way.id).is_none());
        assert_eq!(app.editor.data.way(10).unwrap().nodes, vec![1, 2]);
    }

    #[test]
    fn starting_a_building_on_a_way_inserts_a_node_and_undo_removes_both() {
        use rosm_core::plugin::{MapModeEventKind, Modifiers};

        let mut app = app_with_bundled_buildings_tools();
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        app.map.fit_bounds(rect, 52.895, 8.395, 52.915, 8.415);
        let a = app.map.screen_pos(rect, 52.90, 8.40);
        let b = app.map.screen_pos(rect, 52.91, 8.41);
        let on_way = a + (b - a) * 0.5;
        let wall_end = on_way + egui::vec2(-120.0, 60.0);
        let depth = wall_end + egui::vec2(0.0, -140.0);
        for (kind, position, buttons) in [
            (MapModeEventKind::Press, on_way, 1),
            (MapModeEventKind::Press, wall_end, 1),
            (MapModeEventKind::Press, depth, 1),
        ] {
            app.dispatch_plugin_map_mode_event(
                kind,
                Some((position.x, position.y)),
                rect,
                buttons,
                Modifiers::default(),
            );
        }
        let nodes = app.editor.data.way(10).unwrap().nodes.clone();
        assert_eq!(nodes.len(), 3, "the way gained the clicked node");
        let inserted = nodes[1];
        let way = app
            .editor
            .data
            .ways
            .values()
            .find(|way| !way.nodes.is_empty() && way.nodes[0] == inserted && way.id != 10)
            .expect("the building starts at the inserted node")
            .clone();
        assert_eq!(way.nodes[4], inserted, "the ring closes on it");

        assert!(app.editor.undo());
        assert_eq!(app.editor.data.way(10).unwrap().nodes, vec![1, 2]);
        assert!(app.editor.data.node(inserted).is_none());
        assert!(app.editor.data.way(way.id).is_none());
    }

    #[test]
    fn escaping_a_half_drawn_building_leaves_no_edit_and_starts_over() {
        use rosm_core::plugin::{MapModeEventKind, Modifiers};

        let mut app = app_with_bundled_buildings_tools();
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        let (undo_before, ways_before) = (app.editor.undo_len(), app.editor.data.ways.len());
        for (kind, position, buttons) in [
            (MapModeEventKind::Press, (400.0, 300.0), 1),
            (MapModeEventKind::Drag, (480.0, 300.0), 1),
        ] {
            app.dispatch_plugin_map_mode_event(
                kind,
                Some(position),
                rect,
                buttons,
                Modifiers::default(),
            );
        }
        app.escape_plugin_map_mode();
        assert!(app.plugin_mode.is_none(), "Escape leaves the mode");
        assert_eq!(app.editor.undo_len(), undo_before);
        assert_eq!(app.editor.data.ways.len(), ways_before);

        // A later activation starts a fresh gesture: one click draws nothing.
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        app.dispatch_plugin_map_mode_event(
            MapModeEventKind::Press,
            Some((440.0, 340.0)),
            rect,
            1,
            Modifiers::default(),
        );
        assert_eq!(app.editor.data.ways.len(), ways_before);
    }

    #[test]
    fn the_buildings_tools_settings_change_the_next_building() {
        use rosm_core::plugin::{MapModeEventKind, Modifiers};

        let mut app = app_with_bundled_buildings_tools();
        assert!(app.plugins.set_plugin_setting(
            "buildings-tools",
            "tags",
            r#"{"building":"garage","garage":"yes"}"#
        ));
        assert!(app
            .plugins
            .set_plugin_setting("buildings-tools", "auto_select", "false"));
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        let ways_before = app.editor.data.ways.len();
        let existing: std::collections::BTreeSet<i64> =
            app.editor.data.ways.keys().copied().collect();
        for (kind, position, buttons) in [
            (MapModeEventKind::Press, (400.0, 300.0), 1),
            (MapModeEventKind::Drag, (480.0, 300.0), 1),
            (MapModeEventKind::Release, (480.0, 300.0), 0),
            (MapModeEventKind::Press, (440.0, 340.0), 1),
        ] {
            app.dispatch_plugin_map_mode_event(
                kind,
                Some(position),
                rect,
                buttons,
                Modifiers::default(),
            );
        }
        assert_eq!(app.editor.data.ways.len(), ways_before + 1);
        let way = app
            .editor
            .data
            .ways
            .values()
            .find(|way| !existing.contains(&way.id))
            .unwrap();
        assert_eq!(way.tags.get("building"), Some("garage"));
        assert_eq!(way.tags.get("garage"), Some("yes"));
        assert!(
            !app.shell.selection.items().contains(&PrimitiveRef::Way(way.id)),
            "auto-select is off"
        );
    }

    #[test]
    fn the_buildings_tools_address_settings_tag_and_step_the_next_building() {
        use rosm_core::plugin::{MapModeEventKind, Modifiers};

        let mut app = app_with_bundled_buildings_tools();
        // The next house number is written back by the guest; keep the test
        // from saving it into the real config file.
        app.persist_ui_settings = false;
        for (key, value) in [
            ("use_address", "true"),
            ("street", "Main Street"),
            ("next_house_number", "12a"),
        ] {
            assert!(app.plugins.set_plugin_setting("buildings-tools", key, value));
        }
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        let existing: std::collections::BTreeSet<i64> =
            app.editor.data.ways.keys().copied().collect();
        for (kind, position, buttons) in [
            (MapModeEventKind::Press, (400.0, 300.0), 1),
            (MapModeEventKind::Drag, (480.0, 300.0), 1),
            (MapModeEventKind::Release, (480.0, 300.0), 0),
            (MapModeEventKind::Press, (440.0, 340.0), 1),
        ] {
            app.dispatch_plugin_map_mode_event(
                kind,
                Some(position),
                rect,
                buttons,
                Modifiers::default(),
            );
        }
        let way = app
            .editor
            .data
            .ways
            .values()
            .find(|way| !existing.contains(&way.id))
            .expect("the new building")
            .clone();
        assert_eq!(way.tags.get("addr:street"), Some("Main Street"));
        assert_eq!(way.tags.get("addr:housenumber"), Some("12a"));
        // The guest stepped the number and the host kept it in the store.
        let settings = app
            .plugins
            .plugin("buildings-tools")
            .expect("the guest")
            .plugin_settings();
        assert_eq!(
            settings.get("next_house_number").map(String::as_str),
            Some("14a")
        );
    }

    #[test]
    fn the_bundled_buildings_merges_an_address_node_in_one_undo_step() {
        use rosm_core::plugin::{MapModeEventKind, Modifiers};

        let mut app = app_with_bundled_buildings_tools();
        app.persist_ui_settings = false;
        assert!(app.plugins.set_plugin_setting(
            "buildings-tools",
            "use_address_nodes",
            "true"
        ));
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        app.map.fit_bounds(rect, 52.895, 8.395, 52.915, 8.415);

        // An address node inside the rectangle to draw, in a relation.
        let mut node = rosm_core::model::Node::new(100, 52.902, 8.402);
        node.tags.put("addr:street", "Node Street");
        node.tags.put("addr:housenumber", "99");
        node.tags.put("addr:city", "Berlin");
        app.editor.data.insert_node(node);
        let relation = app
            .editor
            .add_relation(
                &[rosm_core::model::Member {
                    kind: "node".to_owned(),
                    id: 100,
                    role: "label".to_owned(),
                }],
                &rosm_core::model::Tags::new(),
            )
            .unwrap();

        let a = app.map.screen_pos(rect, 52.90, 8.40);
        let b = app.map.screen_pos(rect, 52.90, 8.405);
        let c = app.map.screen_pos(rect, 52.905, 8.405);
        let undo_before = app.editor.undo_len();
        for position in [a, b, c] {
            app.dispatch_plugin_map_mode_event(
                MapModeEventKind::Press,
                Some((position.x, position.y)),
                rect,
                1,
                Modifiers::default(),
            );
        }
        assert_eq!(app.editor.undo_len(), undo_before + 1, "one undo step");
        let way = app
            .editor
            .data
            .ways
            .values()
            .find(|way| way.tags.get("building") == Some("yes"))
            .expect("the building")
            .clone();
        assert_eq!(way.tags.get("addr:street"), Some("Node Street"));
        assert_eq!(way.tags.get("addr:housenumber"), Some("99"));
        assert_eq!(way.tags.get("addr:city"), Some("Berlin"));
        let members = &app.editor.data.relation(relation).unwrap().members;
        assert_eq!(members.len(), 1);
        assert_eq!((members[0].kind.as_str(), members[0].id), ("way", way.id));
        assert_eq!(members[0].role, "label");
        assert!(app.editor.data.node(100).unwrap().deleted);

        // One undo restores the node, its membership and removes the building.
        assert!(app.editor.undo());
        assert!(!app.editor.data.node(100).unwrap().deleted);
        let members = &app.editor.data.relation(relation).unwrap().members;
        assert_eq!((members[0].kind.as_str(), members[0].id), ("node", 100));
        assert!(app.editor.data.way(way.id).is_none());
    }

    #[test]
    fn the_bundled_buildings_merges_none_of_two_address_nodes() {
        use rosm_core::plugin::{MapModeEventKind, Modifiers};

        let mut app = app_with_bundled_buildings_tools();
        app.persist_ui_settings = false;
        assert!(app.plugins.set_plugin_setting(
            "buildings-tools",
            "use_address_nodes",
            "true"
        ));
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        app.map.fit_bounds(rect, 52.895, 8.395, 52.915, 8.415);
        for (id, lat, lon) in [(100, 52.902, 8.402), (101, 52.903, 8.403)] {
            let mut node = rosm_core::model::Node::new(id, lat, lon);
            node.tags.put("addr:housenumber", id.to_string());
            app.editor.data.insert_node(node);
        }
        let a = app.map.screen_pos(rect, 52.90, 8.40);
        let b = app.map.screen_pos(rect, 52.90, 8.405);
        let c = app.map.screen_pos(rect, 52.905, 8.405);
        for position in [a, b, c] {
            app.dispatch_plugin_map_mode_event(
                MapModeEventKind::Press,
                Some((position.x, position.y)),
                rect,
                1,
                Modifiers::default(),
            );
        }
        let way = app
            .editor
            .data
            .ways
            .values()
            .find(|way| way.tags.get("building") == Some("yes"))
            .expect("the building");
        assert!(!way.tags.contains_key("addr:housenumber"));
        assert!(
            app.shell
                .status
                .contains("2 address nodes under the building; nothing merged"),
            "{}",
            app.shell.status
        );
        assert!(!app.editor.data.node(100).unwrap().deleted);
        assert!(!app.editor.data.node(101).unwrap().deleted);
    }

    #[test]
    fn the_bundled_buildings_circle_mode_previews_and_creates_a_circle() {
        use rosm_core::plugin::{MapModeEventKind, Modifiers};

        let mut app = app_with_bundled_buildings_tools();
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        let existing: std::collections::BTreeSet<i64> =
            app.editor.data.ways.keys().copied().collect();

        // Alt+Z reaches the guest and switches the shape.
        app.dispatch_plugin_map_mode_key("z", Modifiers::new(false, false, true), false);
        assert!(
            app.shell.status.contains("Circle mode"),
            "{}",
            app.shell.status
        );

        // Click 1 is the centre, the move previews the circle shape itself.
        app.dispatch_plugin_map_mode_event(
            MapModeEventKind::Press,
            Some((400.0, 300.0)),
            rect,
            1,
            Modifiers::default(),
        );
        app.dispatch_plugin_map_mode_event(
            MapModeEventKind::Move,
            Some((480.0, 300.0)),
            rect,
            0,
            Modifiers::default(),
        );
        let preview = app.plugin_preview.as_ref().expect("the circle preview");
        assert!(preview.polylines.is_empty(), "not a polyline imitation");
        let circle = preview.circle.expect("the circle field");
        assert!(circle.radius_m > 0.0);
        assert!(
            app.shell.status.contains("Circle diameter"),
            "{}",
            app.shell.status
        );
        assert_eq!(app.plugin_cursor_angle, 0.0, "a circle does not rotate the crosshair");

        // Click 2 creates the closed ring, tagged like a rectangle.
        let undo_before = app.editor.undo_len();
        app.dispatch_plugin_map_mode_event(
            MapModeEventKind::Press,
            Some((480.0, 300.0)),
            rect,
            1,
            Modifiers::default(),
        );
        assert!(app.plugin_preview.is_none(), "the final click clears the preview");
        assert_eq!(app.editor.undo_len(), undo_before + 1);
        let way = app
            .editor
            .data
            .ways
            .values()
            .find(|way| !existing.contains(&way.id))
            .expect("the circle")
            .clone();
        assert!(
            (17..=33).contains(&way.nodes.len()),
            "16..=32 segments plus the closing node, got {}",
            way.nodes.len()
        );
        assert_eq!(way.nodes[0], way.nodes[way.nodes.len() - 1]);
        assert_eq!(way.tags.get("building"), Some("yes"));
    }

    #[test]
    fn the_bundled_buildings_big_mode_finishes_from_a_diagonal() {
        use rosm_core::plugin::{MapModeEventKind, Modifiers};

        let mut app = app_with_bundled_buildings_tools();
        assert!(app.plugins.set_plugin_setting(
            "buildings-tools",
            "big_buildings",
            "true"
        ));
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        let existing: std::collections::BTreeSet<i64> =
            app.editor.data.ways.keys().copied().collect();
        let undo_before = app.editor.undo_len();

        let mut shift = Modifiers::default();
        shift.shift = true;
        app.dispatch_plugin_map_mode_event(
            MapModeEventKind::Press,
            Some((400.0, 300.0)),
            rect,
            1,
            Modifiers::default(),
        );
        app.dispatch_plugin_map_mode_event(
            MapModeEventKind::Move,
            Some((480.0, 340.0)),
            rect,
            0,
            shift,
        );
        let preview = app.plugin_preview.as_ref().expect("the diagonal preview");
        assert_eq!(preview.nodes.len(), 4, "the rotated outline");
        assert!(
            app.shell.status.contains("Diagonal"),
            "{}",
            app.shell.status
        );
        // The second click is the opposite corner: no depth click.
        app.dispatch_plugin_map_mode_event(
            MapModeEventKind::Press,
            Some((480.0, 340.0)),
            rect,
            1,
            shift,
        );
        assert_eq!(app.editor.undo_len(), undo_before + 1);
        let way = app
            .editor
            .data
            .ways
            .values()
            .find(|way| !existing.contains(&way.id))
            .expect("the diagonal building")
            .clone();
        assert_eq!(way.nodes.len(), 5);
        assert_eq!(way.nodes[0], way.nodes[4]);
        assert_eq!(way.tags.get("building"), Some("yes"));
        assert!(app.plugin_preview.is_none());

        // Escape still cancels a new half-drawn gesture.
        app.dispatch_plugin_map_mode_event(
            MapModeEventKind::Press,
            Some((400.0, 300.0)),
            rect,
            1,
            Modifiers::default(),
        );
        app.escape_plugin_map_mode();
        assert!(app.plugin_mode.is_none());
    }

    #[test]
    fn a_cursor_angle_from_a_guest_reaches_the_app_and_absent_means_zero() {
        use rosm_core::plugin::{MapModeEventKind, Modifiers};

        let modes = r#"[{"id":"m","name":"M","icon":"buildings"}]"#;
        let angled = r#"{"ops":[],"preview":{"nodes":[[52.5,13.4]]},"cursor_angle":12.3,"consumed":true}"#;
        let (mut app, _) = app_with_guest(&v2_guest(modes, angled));
        app.toggle_plugin_map_mode("probe", "m");
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.dispatch_plugin_map_mode_event(
            MapModeEventKind::Press,
            Some((10.0, 10.0)),
            rect,
            1,
            Modifiers::default(),
        );
        assert!(app.plugin_preview.is_some());
        assert_eq!(app.plugin_cursor_angle, 12.3);

        let plain = r#"{"ops":[],"preview":{"nodes":[[52.5,13.4]]},"consumed":true}"#;
        let (mut app, _) = app_with_guest(&v2_guest(modes, plain));
        app.toggle_plugin_map_mode("probe", "m");
        app.dispatch_plugin_map_mode_event(
            MapModeEventKind::Press,
            Some((10.0, 10.0)),
            rect,
            1,
            Modifiers::default(),
        );
        assert!(app.plugin_preview.is_some());
        assert_eq!(app.plugin_cursor_angle, 0.0, "no field leaves it unrotated");
    }

    #[test]
    fn unknown_icons_and_conflicting_shortcuts_are_reported_not_fatal() {
        let modes = r#"[{"id":"bad-icon","name":"Bad icon","icon":"nope"},{"id":"conflict","name":"Conflict","icon":"buildings","shortcut":"S"}]"#;
        let (app, _) = app_with_guest(&v2_guest(modes, r#"{"ops":[],"consumed":true}"#));
        assert!(app.plugin_map_modes.is_empty());
        // The unknown icon is dropped by the core host and reported as a
        // plugin problem; the shortcut conflict is a GUI-level problem.
        assert!(
            app.plugins
                .plugin_problems()
                .iter()
                .any(|(_, problem)| problem.contains("unknown icon")),
            "{:?}",
            app.plugins.plugin_problems()
        );
        assert!(
            app.plugin_mode_errors
                .iter()
                .any(|error| error.contains("already used by")),
            "{:?}",
            app.plugin_mode_errors
        );
        // The app still runs normally with no mode registered.
        assert!(app.plugin_mode.is_none());
    }

    #[test]
    fn a_refused_plugin_edit_leaves_no_partial_change() {
        let modes = r#"[{"id":"m","name":"M","icon":"buildings"}]"#;
        let answer = r#"{"ops":[{"op":"add_node","lat":1,"lon":2},{"op":"set_tags","type":"way","id":999,"tags":{}}],"consumed":true}"#;
        let (mut app, _) = app_with_guest(&v2_guest(modes, answer));
        app.toggle_plugin_map_mode("probe", "m");
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let (nodes, undo) = (app.editor.data.nodes.len(), app.editor.undo_len());
        app.dispatch_plugin_map_mode_event(
            rosm_core::plugin::MapModeEventKind::Press,
            Some((10.0, 10.0)),
            rect,
            1,
            rosm_core::plugin::Modifiers::default(),
        );
        assert_eq!(app.editor.data.nodes.len(), nodes, "no partial edit");
        assert_eq!(app.editor.undo_len(), undo, "no undo entry");
        assert!(
            app.shell.status.contains("refused"),
            "{}",
            app.shell.status
        );
    }

    #[test]
    fn garbage_from_a_plugin_map_mode_disables_the_guest() {
        let modes = r#"[{"id":"m","name":"M","icon":"buildings"}]"#;
        let (mut app, _) = app_with_guest(&v2_guest(modes, "not json"));
        app.toggle_plugin_map_mode("probe", "m");
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.dispatch_plugin_map_mode_event(
            rosm_core::plugin::MapModeEventKind::Press,
            Some((10.0, 10.0)),
            rect,
            1,
            rosm_core::plugin::Modifiers::default(),
        );
        assert!(app.plugin_mode.is_none(), "the mode closes");
        assert!(
            app.shell.status.contains("disabled"),
            "{}",
            app.shell.status
        );
        let plugin = app.plugins.plugin("probe").unwrap();
        assert!(plugin.disabled_reason().is_some());
        // The app keeps running: another event is a no-op, not a panic.
        app.dispatch_plugin_map_mode_event(
            rosm_core::plugin::MapModeEventKind::Press,
            Some((10.0, 10.0)),
            rect,
            1,
            rosm_core::plugin::Modifiers::default(),
        );
    }

    #[test]
    fn auto_scale_modes_frame_layers_downloads_and_conflicts() {
        let mut app = app();
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        app.map.center_lat = 0.0;
        app.map.center_lon = 0.0;
        app.map.zoom = 1000.0;
        app.fit_layer();
        app.fit_if_needed(rect);
        assert!((app.map.center_lat - 52.905).abs() < 0.01, "{}", app.map.center_lat);

        app.remember_download_source(rosm_core::api::Bounds::new(
            (10.0, 20.0),
            (10.2, 20.4),
        ));
        app.fit_download();
        assert!((app.map.center_lat - 10.1).abs() < 0.01);
        assert!((app.map.center_lon - 20.2).abs() < 0.01);
        app.fit_download();
        assert!(
            app.shell.status.contains("downloaded area"),
            "{}",
            app.shell.status
        );

        app.services.conflicts.items.push(crate::services::ConflictItem::new(
            PrimitiveRef::Way(10),
            None,
            2,
            1,
        ));
        app.fit_conflict();
        assert!((app.map.center_lat - 52.905).abs() < 0.01);
        assert!(
            app.shell.status.contains("selected object"),
            "{}",
            app.shell.status
        );
    }

    #[test]
    fn deleting_a_relation_member_asks_before_removing_the_membership() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/>\
               <node id='2' lat='2' lon='2'/>\
               <way id='10'><nd ref='1'/><nd ref='2'/></way>\
               <relation id='20'><member type='way' ref='10' role='outer'/>\
                 <tag k='type' v='multipolygon'/><tag k='name' v='Park'/></relation>\
             </osm>",
        ));
        app.select_primitive(PrimitiveRef::Way(10));
        app.delete_selection();
        let confirm = app.shell.delete_confirm.clone().expect("confirmation is open");
        assert_eq!(confirm.relations, vec![(20, "Park".to_owned())]);
        assert!(app.editor.data.way(10).is_some_and(|way| !way.deleted));
        assert_eq!(app.parent_relations(&[PrimitiveRef::Way(10)]).len(), 1);
        app.confirm_delete_relations();
        assert!(app.shell.delete_confirm.is_none());
        assert!(app.editor.data.way(10).is_none_or(|way| way.deleted));
        assert!(
            app.editor.data.relation(20).unwrap().members.is_empty(),
            "the member was removed"
        );
        app.undo();
        assert!(app.editor.data.way(10).is_some_and(|way| !way.deleted));
        assert_eq!(app.editor.data.relation(20).unwrap().members.len(), 1);
    }

    #[test]
    fn removing_a_member_from_relations_keeps_the_object() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/>\
               <node id='2' lat='2' lon='2'/>\
               <way id='10'><nd ref='1'/><nd ref='2'/></way>\
               <relation id='20'><member type='way' ref='10' role='outer'/></relation>\
             </osm>",
        ));
        app.select_primitive(PrimitiveRef::Way(10));
        app.delete_selection();
        app.remove_pending_from_relations();
        assert!(app.shell.delete_confirm.is_none());
        assert!(app.editor.data.way(10).is_some_and(|way| !way.deleted));
        assert!(app.editor.data.relation(20).unwrap().members.is_empty());
        assert!(app.shell.status.contains("membership"));
        app.undo();
        assert_eq!(app.editor.data.relation(20).unwrap().members.len(), 1);
    }

    #[test]
    fn fullscreen_toggles_and_reports_the_state() {
        let ctx = egui::Context::default();
        let mut app = app();
        assert!(!app.shell.fullscreen);
        app.toggle_fullscreen(&ctx);
        assert!(app.shell.fullscreen);
        assert!(app.shell.status.contains("Fullscreen on"));
        app.toggle_fullscreen(&ctx);
        assert!(!app.shell.fullscreen);
        assert!(app.shell.status.contains("Fullscreen off"));
    }

    #[test]
    fn paste_at_source_keeps_the_copied_coordinates() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Node(1));
        app.copy_selection();
        app.cursor = Some((10.0, 20.0));
        app.paste_clipboard();
        let moved = app
            .shell
            .selection
            .single()
            .and_then(|primitive| match primitive {
                PrimitiveRef::Node(id) => app.editor.data.node(id),
                _ => None,
            })
            .unwrap();
        assert!((moved.lat - 10.0).abs() < 1e-9 && (moved.lon - 20.0).abs() < 1e-9);
        app.undo();
        app.paste_clipboard_at_source();
        let source = app
            .shell
            .selection
            .single()
            .and_then(|primitive| match primitive {
                PrimitiveRef::Node(id) => app.editor.data.node(id),
                _ => None,
            })
            .unwrap();
        assert!((source.lat - 52.90).abs() < 1e-9 && (source.lon - 8.40).abs() < 1e-9);
        assert!(app.shell.status.contains("source position"));
    }

    #[test]
    fn purge_removes_deleted_objects_and_is_undoable() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Way(10));
        app.delete_selection();
        assert!(app.editor.data.way(10).is_some_and(|way| way.deleted));
        app.purge_deleted();
        assert!(app.editor.data.way(10).is_none());
        assert!(app.shell.status.contains("Purged"), "{}", app.shell.status);
        app.undo();
        assert!(app.editor.data.way(10).is_some_and(|way| way.deleted));
        app.purge_deleted();
        app.purge_deleted();
        assert!(app.shell.status.contains("Nothing to purge"));
    }

    #[test]
    fn wheel_and_pan_gestures_enter_the_zoom_history() {
        let mut app = app();
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        app.map.zoom = 1000.0;
        app.wheel_zoom(rect, rect.center(), 10.0, 100.0);
        assert_eq!(app.zoom_undo.len(), 1);
        app.wheel_zoom(rect, rect.center(), 10.0, 100.2);
        assert_eq!(app.zoom_undo.len(), 1, "one wheel gesture, one entry");
        app.wheel_zoom(rect, rect.center(), -10.0, 101.0);
        assert_eq!(app.zoom_undo.len(), 2, "a pause starts a new gesture");
        app.remember_pan_zoom();
        app.remember_pan_zoom();
        assert_eq!(app.zoom_undo.len(), 3, "one pan gesture, one entry");
        app.finish_pan();
        app.remember_pan_zoom();
        assert_eq!(app.zoom_undo.len(), 4);
    }

    #[test]
    fn viewport_follow_pans_toward_the_pointer_only_in_the_margin() {
        let mut app = app();
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.shell.viewport_follow = true;
        let (lat, lon) = (app.map.center_lat, app.map.center_lon);
        // Centre: no movement.
        assert!(!app.follow_pointer_step(rect, Some(rect.center()), false, 0.1));
        assert_eq!((app.map.center_lat, app.map.center_lon), (lat, lon));
        // Right edge: the view moves east, the pointer is to the east.
        assert!(app.follow_pointer_step(
            rect,
            Some(egui::pos2(rect.right() - 1.0, rect.center().y)),
            false,
            0.1
        ));
        assert!(app.map.center_lon > lon);
        assert_eq!(app.map.center_lat, lat);
        // Left edge: west.
        let lon = app.map.center_lon;
        assert!(app.follow_pointer_step(
            rect,
            Some(egui::pos2(rect.left() + 1.0, rect.center().y)),
            false,
            0.1
        ));
        assert!(app.map.center_lon < lon);
        // Bottom edge: south, so the centre latitude decreases.
        let lat = app.map.center_lat;
        assert!(app.follow_pointer_step(
            rect,
            Some(egui::pos2(rect.center().x, rect.bottom() - 1.0)),
            false,
            0.1
        ));
        assert!(app.map.center_lat < lat);
        // Following is a view gesture, not an edit or a zoom-history entry.
        assert!(app.zoom_undo.is_empty());
        assert!(!app.editor.can_undo());
    }

    #[test]
    fn viewport_follow_speed_grows_with_the_depth_in_the_margin() {
        let mut app = app();
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.shell.viewport_follow = true;
        let start = app.map.center_lon;
        // One pixel inside the right edge.
        app.follow_pointer_step(
            rect,
            Some(egui::pos2(rect.right() - 1.0, rect.center().y)),
            false,
            0.01,
        );
        let at_edge = app.map.center_lon - start;
        // Halfway through the margin is slower.
        let start = app.map.center_lon;
        app.follow_pointer_step(
            rect,
            Some(egui::pos2(
                rect.right() - RosmApp::VIEWPORT_FOLLOW_MARGIN / 2.0,
                rect.center().y,
            )),
            false,
            0.01,
        );
        let halfway = app.map.center_lon - start;
        assert!(at_edge > 0.0);
        assert!(halfway > 0.0);
        assert!(at_edge > halfway, "{at_edge} vs {halfway}");
    }

    #[test]
    fn viewport_follow_is_inert_without_hover_a_drag_or_the_toggle() {
        let mut app = app();
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let edge = egui::pos2(rect.right() - 1.0, rect.center().y);
        let (lat, lon) = (app.map.center_lat, app.map.center_lon);
        // Off by default.
        assert!(!app.shell.viewport_follow);
        assert!(!app.follow_pointer_step(rect, Some(edge), false, 0.1));
        app.shell.viewport_follow = true;
        // Not hovered.
        assert!(!app.follow_pointer_step(rect, None, false, 0.1));
        // A drag owns the view, whether it is a tool drag or a manual pan.
        assert!(!app.follow_pointer_step(rect, Some(edge), true, 0.1));
        assert_eq!((app.map.center_lat, app.map.center_lon), (lat, lon));
    }

    #[test]
    fn auto_scale_previous_and_next_undo_zoom_actions() {
        let mut app = app();
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        app.map.center_lat = 0.0;
        app.map.center_lon = 0.0;
        app.map.zoom = 1000.0;
        app.zoom_in();
        assert!((app.map.zoom - 1500.0).abs() < 1e-6);
        app.zoom_previous();
        assert!((app.map.zoom - 1000.0).abs() < 1e-6);
        app.zoom_next();
        assert!((app.map.zoom - 1500.0).abs() < 1e-6);
        app.zoom_next();
        assert!(app.shell.status.contains("No next zoom"));
        app.zoom_previous();
        app.zoom_previous();
        assert!(app.shell.status.contains("No previous zoom"));
    }

    #[test]
    fn copy_coordinates_lists_selected_nodes_in_josm_format() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Node(1));
        assert_eq!(app.copy_coordinates_text().as_deref(), Some("52.9, 8.4"));
        app.add_to_selection(PrimitiveRef::Node(2));
        assert_eq!(
            app.copy_coordinates_text().as_deref(),
            Some("52.9, 8.4\n52.91, 8.41")
        );
        app.select_primitive(PrimitiveRef::Way(10));
        assert_eq!(app.copy_coordinates_text(), None);
        assert_eq!(format_decimal_degrees(52.0), "52.0");
        assert_eq!(format_decimal_degrees(-8.405_060_0), "-8.40506");
    }

    #[test]
    fn copy_urls_skips_new_primitives_and_includes_the_selected_note() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Way(10));
        app.add_to_selection(PrimitiveRef::Node(1));
        assert_eq!(
            app.copy_urls_text().as_deref(),
            Some(
                "https://www.openstreetmap.org/way/10\n\
                 https://www.openstreetmap.org/node/1"
            )
        );
        app.shell.selection.set(PrimitiveRef::Node(-1));
        assert_eq!(app.copy_urls_text(), None);
        app.shell.selection.set(PrimitiveRef::Way(10));
        app.services.notes.selected = Some(101);
        assert_eq!(
            app.copy_urls_text().as_deref(),
            Some(
                "https://www.openstreetmap.org/way/10\n\
                 https://www.openstreetmap.org/note/101"
            )
        );
    }

    #[test]
    fn info_and_history_web_urls_follow_the_selection() {
        let mut app = app();
        app.shell.selection.set(PrimitiveRef::Way(10));
        let info = app.info_web_urls().unwrap();
        assert_eq!(info, vec!["https://www.openstreetmap.org/way/10"]);
        let history = app.history_web_urls().unwrap();
        assert_eq!(
            history,
            vec!["https://www.openstreetmap.org/way/10/history"]
        );

        app.shell.selection.set(PrimitiveRef::Node(-1));
        assert!(app.info_web_urls().is_err(), "new objects have no page");
        assert!(app.history_web_urls().is_err());

        // With no selection, Advanced info (web) falls back to the location.
        app.clear_selection();
        app.map.center_lat = 52.9;
        app.map.center_lon = 8.4;
        let info = app.info_web_urls().unwrap();
        assert_eq!(info.len(), 1);
        assert!(info[0].contains("#map="), "{}", info[0]);
        assert!(app.history_web_urls().is_err());
    }

    #[test]
    fn web_links_follow_the_selected_api_server() {
        let mut app = app();
        app.shell.selection.set(PrimitiveRef::Way(10));
        app.apply_api_url("https://master.apis.dev.openstreetmap.org/api")
            .unwrap();
        assert_eq!(
            app.info_web_urls().unwrap(),
            vec!["https://master.apis.dev.openstreetmap.org/way/10"]
        );
        assert_eq!(
            app.history_web_urls().unwrap(),
            vec!["https://master.apis.dev.openstreetmap.org/way/10/history"]
        );
        assert_eq!(
            app.copy_urls_text().as_deref(),
            Some("https://master.apis.dev.openstreetmap.org/way/10")
        );
        app.apply_api_url("https://api.openstreetmap.org/api")
            .unwrap();
        assert_eq!(
            app.info_web_urls().unwrap(),
            vec!["https://www.openstreetmap.org/way/10"]
        );
    }

    #[test]
    fn a_config_without_map_background_keeps_the_default() {
        let dir = std::env::temp_dir().join("rosm-background-default-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[display]\ngrid_visible = true\n").expect("initial config");

        let mut app = app();
        app.load_settings_from(&path).expect("settings load");
        assert_eq!(app.map.background, crate::map::MAP_BACKGROUND);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_old_default_map_background_is_ignored() {
        let dir = std::env::temp_dir().join("rosm-background-legacy-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("config.toml");
        // The old default was persisted by an earlier Preferences session.
        std::fs::write(&path, "[display]\nmap_background = \"#181c24\"\n")
            .expect("initial config");

        let mut app = app();
        app.load_settings_from(&path).expect("settings load");
        assert_eq!(app.map.background, crate::map::MAP_BACKGROUND);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_scripted_run_does_not_write_map_background() {
        let dir = std::env::temp_dir().join("rosm-background-script-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[display]\ngrid_visible = false\n").expect("initial config");

        let mut app = app();
        app.settings_path = Some(path.clone());
        app.persist_ui_settings = false;
        app.map.background = egui::Color32::from_rgb(1, 2, 3);
        app.remember_ui_settings();

        let saved = std::fs::read_to_string(&path).expect("config still readable");
        assert!(!saved.contains("map_background"), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_chosen_tile_bounds_toggle_is_persisted() {
        let dir = std::env::temp_dir().join("rosm-tile-bounds-persist-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "").expect("initial config");

        let mut editor = app();
        editor.settings_path = Some(path.clone());
        assert!(!editor.layers.tile_bounds_visible, "off by default");
        assert!(
            !std::fs::read_to_string(&path).unwrap().contains("tile_bounds"),
            "the default stays out of the config"
        );
        editor.set_tile_bounds_visible(true);
        let saved = std::fs::read_to_string(&path).expect("config written");
        assert!(saved.contains("tile_bounds = true"), "{saved}");

        let mut loaded = app();
        loaded.load_settings_from(&path).expect("settings load");
        assert!(loaded.layers.tile_bounds_visible);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_chosen_map_background_is_persisted() {
        let dir = std::env::temp_dir().join("rosm-background-persist-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "").expect("initial config");

        let mut app = app();
        app.settings_path = Some(path.clone());
        app.map.background = egui::Color32::from_rgb(255, 0, 0);
        app.remember_ui_settings();

        let saved = std::fs::read_to_string(&path).expect("config written");
        assert!(saved.contains("map_background = \"#ff0000\""), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_chosen_tile_info_toggle_is_persisted() {
        let dir = std::env::temp_dir().join("rosm-tile-info-persist-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "").expect("initial config");

        let mut editor = app();
        editor.settings_path = Some(path.clone());
        assert!(!editor.layers.tile_info_visible, "off by default");
        editor.set_tile_info_visible(true);
        let saved = std::fs::read_to_string(&path).expect("config written");
        assert!(saved.contains("tile_info = true"), "{saved}");

        let mut loaded = app();
        loaded.load_settings_from(&path).expect("settings load");
        assert!(loaded.layers.tile_info_visible);

        loaded.settings_path = Some(path.clone());
        loaded.set_tile_info_visible(false);
        let saved = std::fs::read_to_string(&path).expect("config written");
        assert!(!saved.contains("tile_info"), "the default stays out: {saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_rendering_settings_round_trip_through_the_config() {
        let dir = std::env::temp_dir().join("rosm-rendering-settings-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "[display]\nframe_hud = true\nadaptive_detail = false\n\
             adaptive_drop_ms = 40\nadaptive_drop_frames = 12\n\
             adaptive_recover_ms = 18.5\nadaptive_recover_frames = 70\n",
        )
        .expect("initial config");

        let mut app = app();
        app.load_settings_from(&path).expect("settings load");
        assert!(app.shell.performance.hud);
        assert!(!app.shell.performance.adaptive);
        assert_eq!(app.shell.performance.drop_ms, 40.0);
        assert_eq!(app.shell.performance.drop_frames, 12);
        assert_eq!(app.shell.performance.recover_ms, 18.5);
        assert_eq!(app.shell.performance.recover_frames, 70);
        assert_eq!(
            app.map.adaptive_level(),
            crate::adaptive::Level::Full,
            "Off keeps the map at full level"
        );

        // The defaults are not written back, so a later default change is not
        // overridden by a stale value.
        app.shell.performance = crate::adaptive::Settings::default();
        app.remember_ui_settings();
        let saved = std::fs::read_to_string(&path).expect("config written");
        assert!(!saved.contains("frame_hud"), "{saved}");
        assert!(!saved.contains("adaptive_"), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_map_cursor_preference_round_trips_through_the_config() {
        let dir = std::env::temp_dir().join("rosm-map-cursor-settings-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[display]\nmap_cursor = \"system\"\n").expect("initial config");

        let mut app = app();
        app.load_settings_from(&path).expect("settings load");
        assert_eq!(
            app.map_cursor.preference,
            Some(crate::cursor::MapCursorMode::System)
        );
        app.map_cursor.preference = Some(crate::cursor::MapCursorMode::Custom);
        app.remember_ui_settings();
        let saved = std::fs::read_to_string(&path).expect("config written");
        assert!(saved.contains("map_cursor = \"custom\""), "{saved}");

        // An unknown spelling is ignored and leaves the default in place.
        std::fs::write(&path, "[display]\nmap_cursor = \"sideways\"\n").expect("bad config");
        app.load_settings_from(&path).expect("bad value still loads");
        assert_eq!(app.map_cursor.preference, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_torn_config_falls_back_to_safe_values() {
        let dir = std::env::temp_dir().join("rosm-torn-config-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("config.toml");
        // A truncated write: zero spacing, non-finite origin, an unterminated
        // string and a non-boolean.
        std::fs::write(
            &path,
            "[display]\ngrid_spacing = 0\ngrid_origin_lat = NaN\ngrid_origin_lon = inf\nmap_background = \"#12\ngrid_visible = maybe\n",
        )
        .expect("initial config");

        let mut app = app();
        app.load_settings_from(&path).expect("a torn config still loads");
        assert!(app.shell.grid.spacing_deg.is_finite());
        assert!(app.shell.grid.spacing_deg >= 1e-5);
        assert_eq!(app.shell.grid.origin_lat, 0.0);
        assert_eq!(app.shell.grid.origin_lon, 0.0);
        assert_eq!(app.map.background, crate::map::MAP_BACKGROUND);
        assert!(app.shell.grid.is_renderable());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_default_grid_is_axis_aligned() {
        let fresh = app();
        assert_eq!(fresh.shell.grid.rotation_deg, 0.0);
        assert!(!fresh.shell.grid.engineering);
        // Switching to the engineering grid must not inherit a rotation from
        // anywhere; only set_grid_rotation or align_grid_rotation turns it.
        let mut app = app();
        app.set_grid_engineering(true);
        assert_eq!(app.shell.grid.rotation_deg, 0.0);
    }

    #[test]
    fn a_scripted_demo_does_not_persist_its_grid_state() {
        let dir = std::env::temp_dir().join("rosm-grid-script-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[display]\ngrid_rotation = 0\n").expect("initial config");

        let mut app = app();
        app.settings_path = Some(path.clone());
        app.persist_ui_settings = false;
        crate::script::run_script(
            &mut app,
            "grid on\ngrid-engineering on\ngrid-spacing-m 100\ngrid-rotation 20",
        )
        .expect("grid script runs");
        // The demo state is applied in memory...
        assert!((app.shell.grid.rotation_deg - 20.0).abs() < 1e-9);
        assert!(app.shell.grid.engineering);
        // ...but a docs/benchmark run leaves the user's config untouched.
        let saved = std::fs::read_to_string(&path).expect("config still readable");
        assert!(!saved.contains("grid_rotation = 20"), "{saved}");
        assert!(!saved.contains("grid_engineering"), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_interactive_grid_change_is_persisted() {
        let dir = std::env::temp_dir().join("rosm-grid-persist-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, "").expect("initial config");

        let mut app = app();
        app.settings_path = Some(path.clone());
        app.set_grid_rotation(7.5);
        let saved = std::fs::read_to_string(&path).expect("config written");
        assert!(saved.contains("grid_rotation = 7.5"), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn aligning_the_grid_rotation_uses_a_way_or_two_nodes() {
        let mut app = app();
        app.shell.selection.set(PrimitiveRef::Way(10));
        assert!(app.align_grid_rotation());
        assert!(app.shell.grid.engineering);
        assert!(app.shell.grid.visible);
        // The fixture way runs north-east; the Mercator y scale makes the
        // projected angle about 58.9 degrees, not the 45 of raw lat/lon.
        assert!(
            (app.shell.grid.rotation_deg - 58.9).abs() < 2.0,
            "{}",
            app.shell.grid.rotation_deg
        );

        app.shell.grid.rotation_deg = 0.0;
        app.shell.selection.set(PrimitiveRef::Node(1));
        app.add_to_selection(PrimitiveRef::Node(2));
        assert!(app.align_grid_rotation());
        assert!((app.shell.grid.rotation_deg - 58.9).abs() < 2.0);

        app.shell.selection.set(PrimitiveRef::Node(1));
        assert!(!app.align_grid_rotation());
        assert!(app.shell.status.contains("Select one way"));
    }

    #[test]
    fn tag_edits_are_undoable() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Node(1));
        app.apply_tag_edit(TagEdit {
            primitive: PrimitiveRef::Node(1),
            ops: vec![TagOp::Set {
                key: "name".to_owned(),
                value: "B".to_owned(),
            }],
        });
        assert_eq!(app.data().node(1).unwrap().tags.get("name"), Some("B"));
        assert!(app.dirty);
        assert!(app.editor.can_undo());
        app.undo();
        assert_eq!(app.data().node(1).unwrap().tags.get("name"), Some("A"));
    }

    #[test]
    fn applying_a_suggestion_to_a_multi_selection_is_one_undo_step() {
        let mut app = app();
        let selection = [PrimitiveRef::Node(1), PrimitiveRef::Node(2)];
        app.shell.selection.set_many(selection);
        app.ensure_multi_tags();
        let before = app.editor.undo_len();
        app.apply_multi_tag_edit(MultiTagEdit {
            primitives: selection.to_vec(),
            key: "amenity".to_owned(),
            value: Some("bench".to_owned()),
        });
        assert_eq!(app.editor.undo_len(), before + 1, "one command");
        assert_eq!(app.data().node(1).unwrap().tags.get("amenity"), Some("bench"));
        assert_eq!(app.data().node(2).unwrap().tags.get("amenity"), Some("bench"));
        app.undo();
        assert_eq!(app.data().node(1).unwrap().tags.get("amenity"), None);
        assert_eq!(app.data().node(2).unwrap().tags.get("amenity"), None);
    }

    #[test]
    fn tool_strip_actions_switch_the_active_tool() {
        let mut app = app();
        app.activate_tool(crate::ui::Tool::Select);
        assert_eq!(app.shell.tool, crate::ui::Tool::Select);
        assert!(
            app.shell.status.contains("Select/move tool active"),
            "{}",
            app.shell.status
        );
        app.activate_tool(crate::ui::Tool::Add);
        assert_eq!(app.shell.tool, crate::ui::Tool::Add);
    }

    #[test]
    fn unsaved_changes_block_quit_until_answered() {
        let mut app = app();
        assert_eq!(app.request_quit(), QuitDecision::CloseNow);
        assert!(!app.shell.confirm_close);

        app.move_node_to(1, 52.95, 8.45);
        assert!(app.dirty);
        assert_eq!(app.request_quit(), QuitDecision::Ask);
        assert!(app.shell.confirm_close);

        assert_eq!(app.confirm_quit_discard(), QuitDecision::CloseNow);
        assert!(!app.dirty);
        assert!(!app.shell.confirm_close);
        assert!(!app.shell.quit_after_save);
    }

    #[test]
    fn save_before_close_waits_for_a_save_path() {
        let mut app = app();
        app.move_node_to(1, 52.95, 8.45);
        app.request_quit();
        assert_eq!(app.confirm_quit_save(), QuitDecision::Ask);
        assert_eq!(
            app.file_dialog_target,
            Some(FileDialogTarget::SaveOsm),
            "the system save dialog is opened"
        );
        assert!(app.shell.quit_after_save);
        assert!(app.dirty, "the dialog did not save anything yet");

        app.shell.cancel_close();
        assert!(!app.shell.quit_after_save);
        assert_eq!(
            app.file_dialog_target,
            Some(FileDialogTarget::SaveOsm),
            "the save dialog remains for the user"
        );
    }

    #[test]
    fn file_path_fields_all_open_the_file_selector() {
        let mut app = app();
        app.pick_style_file();
        assert_eq!(app.file_dialog_target, Some(FileDialogTarget::StyleFile));
        app.pick_session_file();
        assert_eq!(app.file_dialog_target, Some(FileDialogTarget::SessionFile));
        app.pick_media_file();
        assert_eq!(app.file_dialog_target, Some(FileDialogTarget::MediaFile));
        app.pick_gpx_file();
        assert_eq!(app.file_dialog_target, Some(FileDialogTarget::ImportGpx));
        app.pick_save_layer_file(2);
        assert_eq!(
            app.file_dialog_target,
            Some(FileDialogTarget::SaveLayer(2))
        );
        app.pick_search_export_file();
        assert_eq!(
            app.file_dialog_target,
            Some(FileDialogTarget::ExportSearch)
        );
    }

    #[test]
    fn a_closed_file_selector_drops_its_target_and_focus() {
        let mut app = app();
        let ctx = egui::Context::default();
        // The next frame finds the selector closed (cancel or pick): neither
        // the pending target nor a focused field inside the vanished window
        // may survive, or the next keystrokes would go nowhere.
        app.prepare_file_dialog(FileDialogTarget::ImportGpx);
        app.file_dialog_was_open = true;
        let field = egui::Id::unique("selector-field");
        ctx.memory_mut(|memory| memory.request_focus(field));
        app.settle_file_dialog(&ctx);
        assert_eq!(app.file_dialog_target, None);
        assert_eq!(ctx.memory(|memory| memory.focused()), None);
        assert!(!app.file_dialog_was_open);

        // A selector that is still open keeps its pending target.
        app.open_in_app_file_dialog(
            crate::file_picker::PickerKind::Open,
            FileDialogTarget::ImportGpx,
        );
        app.poll_file_dialog(&ctx);
        assert!(app.file_dialog_was_open);
        assert_eq!(
            app.file_dialog_target,
            Some(FileDialogTarget::ImportGpx)
        );
    }

    #[test]
    fn the_system_file_chooser_is_opt_in() {
        let mut app = app();
        assert!(!app.allow_system_file_dialog);
        // Persisting settings is not enough: the interactive entry point must
        // enable the system chooser explicitly.
        app.persist_ui_settings = true;
        app.pick_open_file();
        assert_eq!(app.file_dialog_target, Some(FileDialogTarget::OpenOsm));
        // A headless run keeps the in-app selector even if a caller flipped it.
        app.allow_system_file_dialog = true;
        app.headless = true;
        app.pick_save_file();
        assert_eq!(app.file_dialog_target, Some(FileDialogTarget::SaveOsm));
    }

    #[test]
    fn history_window_jumps_between_commands() {
        let mut app = app();
        app.open_history();
        assert!(app.shell.history_dialog);
        app.move_node_to(1, 52.95, 8.45);
        app.move_node_to(1, 52.96, 8.46);
        let total = app.editor.history_position();
        assert_eq!(total, 2);
        assert_eq!(app.editor.history().len(), 2);

        app.go_to_history(0);
        assert_eq!(app.editor.history_position(), 0);
        assert_eq!(app.data().node(1).unwrap().lat, 52.90);
        assert!(app.editor.can_redo());
        assert!(app.shell.status.contains("0 command"), "{}", app.shell.status);

        app.go_to_history(total);
        assert_eq!(app.data().node(1).unwrap().lat, 52.96);
        assert!(!app.editor.can_redo());
    }

    fn history_version(
        kind: rosm_core::api::gui::PrimitiveKind,
        id: i64,
        number: u32,
        tags: &[(&str, &str)],
        geometry: rosm_core::api::gui::HistoryGeometry,
    ) -> rosm_core::api::gui::HistoryVersion {
        let mut tag_map = rosm_core::model::Tags::new();
        for (key, value) in tags {
            tag_map.put(*key, *value);
        }
        rosm_core::api::gui::HistoryVersion {
            kind,
            id,
            version: number,
            visible: true,
            timestamp: None,
            user: None,
            uid: None,
            changeset: None,
            tags: tag_map,
            geometry,
        }
    }

    #[test]
    fn object_history_needs_exactly_one_primitive() {
        let mut app = app();
        app.open_object_history();
        assert!(!app.history.open, "no history window without a selection");
        assert!(
            app.shell.status.contains("Select one primitive"),
            "{}",
            app.shell.status
        );
    }

    #[test]
    fn history_window_reverts_to_an_old_version() {
        use rosm_core::api::gui::{HistoryGeometry, PrimitiveKind};
        let mut app = app();
        app.select_primitive(PrimitiveRef::Node(1));
        app.history.open_for(PrimitiveRef::Node(1));
        app.history.set_versions(vec![
            history_version(
                PrimitiveKind::Node,
                1,
                1,
                &[("name", "old")],
                HistoryGeometry::Node {
                    lat: 1.0,
                    lon: 2.0,
                },
            ),
            history_version(
                PrimitiveKind::Node,
                1,
                2,
                &[("name", "A")],
                HistoryGeometry::Node {
                    lat: 52.90,
                    lon: 8.40,
                },
            ),
        ]);
        app.history.selected = Some(0);
        app.revert_history_version();
        let node = app.data().node(1).unwrap();
        assert_eq!(node.tags.get("name"), Some("old"));
        assert_eq!((node.lat, node.lon), (1.0, 2.0));
        assert!(app.dirty);
        assert!(app.history.status.as_deref().unwrap().contains("version 1"));
        app.undo();
        assert_eq!(app.data().node(1).unwrap().tags.get("name"), Some("A"));
    }

    #[test]
    fn media_markers_are_picked_before_osm_primitives() {
        use crate::media::{MediaEntry, MediaKind};
        let mut app = app();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        app.fit_if_needed(rect);
        app.media.visible = true;
        app.media.entries.push(MediaEntry {
            path: std::path::PathBuf::from("photo.jpg"),
            kind: MediaKind::Photo,
            time: None,
            position: Some((52.90, 8.40)),
            track_position: None,
            offset: None,
            duration: None,
            sync_offset: 0.0,
        });
        let pos = app.map.screen_pos(rect, 52.90, 8.40);
        app.canvas_click(rect, pos, false, false);
        assert_eq!(app.media.selected, Some(0));
        assert!(app.shell.selection.is_empty(), "the marker wins over the node");
        assert!(app.shell.status.contains("photo.jpg"), "{}", app.shell.status);
    }

    #[test]
    fn the_play_head_tool_moves_the_clock_and_esc_restores_it() {
        use crate::media::{MediaEntry, MediaKind};
        let mut app = app();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        app.fit_if_needed(rect);
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/audio-track.gpx");
        app.layers.import_gpx(&path).unwrap();
        let gpx = app
            .layers
            .items
            .iter()
            .find_map(|layer| match layer {
                crate::layers::Layer::Gpx(gpx) => Some(gpx.gpx.clone()),
                _ => None,
            })
            .expect("the fixture GPX imported");
        app.media.entries.push(MediaEntry {
            path: std::path::PathBuf::from("rec.wav"),
            kind: MediaKind::Audio,
            time: rosm_core::gpx::parse_time("2026-12-07T14:29:55Z"),
            position: None,
            track_position: None,
            offset: None,
            duration: Some(20.0),
            sync_offset: 0.0,
        });
        app.media.correlate(&gpx);
        app.media.select_audio(0);
        app.shell.tool = crate::ui::Tool::PlayHead;
        // Click halfway along the track: the play head seeks there.
        let pos = app.map.screen_pos(rect, 52.9005, 8.4055);
        app.canvas_click(rect, pos, false, false);
        let now = std::time::Instant::now();
        let moved = app.media.position_at(now);
        assert!(moved > 4.0 && moved < 6.0, "{moved}");
        assert!(app.shell.status.contains("Play head"), "{}", app.shell.status);

        // A drag captures the position; Esc puts it back.
        app.playhead.begin(&app.media, now);
        app.move_playhead_to(52.9015, 8.4065);
        assert!(app.media.position_at(now) > moved);
        app.run_command(Command::Escape, &egui::Context::default());
        assert!((app.media.position_at(now) - moved).abs() < 1e-9);
        assert!(!app.playhead.is_active());
    }

    #[test]
    fn escape_closes_the_object_history_window() {
        let mut app = app();
        app.history.open_for(PrimitiveRef::Node(1));
        app.run_command(Command::Escape, &egui::Context::default());
        assert!(!app.history.open);
    }

    #[test]
    fn draw_way_creates_nodes_and_a_selected_way() {
        let mut app = app();
        app.shell.tool = crate::ui::Tool::Add;
        app.draw_way_add(52.92, 8.42, None);
        app.draw_way_add(52.93, 8.43, None);
        app.draw_way_add(52.94, 8.44, None);
        app.finish_way();
        let Some(PrimitiveRef::Way(id)) = app.shell.selection.single() else {
            panic!("the new way is selected: {:?}", app.shell.selection);
        };
        assert_eq!(app.data().way(id).unwrap().nodes.len(), 3);
        assert!(app.dirty);
    }

    #[test]
    fn drawing_closes_a_new_way_on_its_first_node() {
        let mut app = app();
        app.shell.tool = crate::ui::Tool::Add;
        app.draw_way_add(52.92, 8.42, None);
        app.draw_way_add(52.93, 8.43, None);
        let first = app.draft.nodes[0];
        app.draw_way_add(52.92, 8.42, Some(first));
        assert!(!app.draft.is_active());
        let Some(PrimitiveRef::Way(id)) = app.shell.selection.single() else {
            panic!("the closed way is selected");
        };
        let way = app.data().way(id).unwrap();
        assert!(way.is_closed());
        assert_eq!(way.nodes.first(), way.nodes.last());
    }

    #[test]
    fn clicking_the_last_node_again_finishes_the_way() {
        let mut app = app();
        app.shell.tool = crate::ui::Tool::Add;
        app.draw_way_add(52.92, 8.42, None);
        app.draw_way_add(52.93, 8.43, None);
        let last = *app.draft.nodes.last().unwrap();
        app.draw_way_add(52.93, 8.43, Some(last));
        assert!(!app.draft.is_active());
        assert!(matches!(
            app.shell.selection.single(),
            Some(PrimitiveRef::Way(_))
        ));
    }

    fn canvas_rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))
    }

    #[test]
    fn the_selection_box_takes_only_fully_inside_ways() {
        let mut app = app();
        let rect = canvas_rect();
        app.fit_if_needed(rect);
        let first = app.map.screen_pos(rect, 52.90, 8.40);
        let second = app.map.screen_pos(rect, 52.91, 8.41);
        // A box around one endpoint takes the node but not the way.
        let mut select_box =
            crate::tools::SelectBox::new(first - egui::vec2(5.0, 5.0), false, false);
        select_box.update(first + egui::vec2(5.0, 5.0));
        app.select_box = Some(select_box);
        app.finish_select_box(rect);
        assert!(app.shell.selection.contains(PrimitiveRef::Node(1)));
        assert!(
            !app.shell.selection.contains(PrimitiveRef::Way(10)),
            "a partially inside way is not selected"
        );
        // A box around both endpoints takes the whole way.
        let min = egui::pos2(first.x.min(second.x) - 5.0, first.y.min(second.y) - 5.0);
        let max = egui::pos2(first.x.max(second.x) + 5.0, first.y.max(second.y) + 5.0);
        let mut select_box = crate::tools::SelectBox::new(min, false, false);
        select_box.update(max);
        app.select_box = Some(select_box);
        app.finish_select_box(rect);
        assert!(app.shell.selection.contains(PrimitiveRef::Way(10)));
    }

    #[test]
    fn dragging_a_way_moves_its_nodes_as_one_undo_step() {
        let mut app = app();
        let rect = canvas_rect();
        app.fit_if_needed(rect);
        app.shell.selection.set(PrimitiveRef::Way(10));
        let before = {
            let first = app.data().node(1).unwrap();
            let second = app.data().node(2).unwrap();
            (first.lat, first.lon, second.lat, second.lon)
        };
        let start = app.map.screen_pos(rect, before.0, before.1);
        let mut drag = MoveDrag::new(1, start);
        drag.update(start + egui::vec2(20.0, 20.0));
        app.drag = Some(drag);
        let undo_before = app.editor.undo_len();
        app.commit_drag(rect);

        let first = app.data().node(1).unwrap();
        let second = app.data().node(2).unwrap();
        let moved = (first.lat, first.lon, second.lat, second.lon);
        assert!(moved != before, "the way moved");
        assert!((moved.0 - before.0 - (moved.2 - before.2)).abs() < 1e-12);
        assert!((moved.1 - before.1 - (moved.3 - before.3)).abs() < 1e-12);
        assert_eq!(app.editor.undo_len(), undo_before + 1);
        app.undo();
        let first = app.data().node(1).unwrap();
        let second = app.data().node(2).unwrap();
        assert_eq!((first.lat, first.lon, second.lat, second.lon), before);
    }

    #[test]
    fn panning_the_map_does_not_change_the_selection() {
        let mut app = app();
        app.shell.selection.set(PrimitiveRef::Node(1));
        let center = (app.map.center_lat, app.map.center_lon);
        app.pan_by(20.0, 10.0);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Node(1)));
        assert_ne!((app.map.center_lat, app.map.center_lon), center);
    }

    #[test]
    fn middle_click_opens_properties_for_the_object_under_it() {
        let mut app = app();
        let rect = canvas_rect();
        app.fit_if_needed(rect);
        let pos = app.map.screen_pos(rect, 52.90, 8.40);
        app.open_properties_at(rect, pos);
        assert!(app.shell.inspect_dialog);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Node(1)));
    }

    #[test]
    fn drawing_on_a_segment_inserts_a_node_and_continues_from_it() {
        let mut app = app();
        app.shell.tool = crate::ui::Tool::Add;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        app.fit_if_needed(rect);
        let pos = app.map.screen_pos(rect, 52.905, 8.405);
        app.canvas_click(rect, pos, false, false);
        assert_eq!(app.data().way(10).unwrap().nodes.len(), 3);
        assert_eq!(app.draft.nodes.len(), 1);
        let inserted = app.draft.nodes[0];
        assert!(app.data().way(10).unwrap().nodes.contains(&inserted));
        // The insertion is the nearest point on the segment, not the nearest
        // existing node (which are the segment's endpoints).
        let node = app.data().node(inserted).unwrap();
        assert!(
            (node.lat - 52.905).abs() < 1e-6 && (node.lon - 8.405).abs() < 1e-6,
            "inserted at {} {}",
            node.lat,
            node.lon
        );
        assert!(app.shell.status.contains("Inserted node"), "{}", app.shell.status);
    }

    #[test]
    fn drawing_extends_a_selected_way_at_its_end() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Way(10));
        app.shell.tool = crate::ui::Tool::Add;
        app.draw_way_add(52.92, 8.42, None);
        app.draw_way_add(52.93, 8.43, None);
        app.finish_way();
        let way = app.data().way(10).unwrap();
        assert_eq!(way.nodes.len(), 4);
        assert_eq!(way.nodes[..2], [1, 2]);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Way(10)));
        app.undo();
        assert_eq!(app.data().way(10).unwrap().nodes.len(), 2);
    }

    #[test]
    fn drawing_extends_a_way_at_its_start() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Way(10));
        app.draw_way_add(0.0, 0.0, Some(1));
        assert!(app.draft.extension().unwrap().at_start);
        app.draw_way_add(52.92, 8.42, None);
        app.finish_way();
        let way = app.data().way(10).unwrap();
        assert_eq!(way.nodes.len(), 3);
        assert_eq!(way.nodes[1..], [1, 2]);
    }

    #[test]
    fn clicking_a_way_end_node_continues_that_way() {
        use crate::tools::WayExtension;
        use crate::ui::Tool;
        let mut app = way_app();
        app.shell.tool = Tool::Add;
        // Node 4 is the end of way 11; no way is selected.
        app.draw_way_add(52.93, 8.43, Some(4));
        assert_eq!(
            app.draft.extension(),
            Some(WayExtension {
                way: 11,
                at_start: false
            }),
            "the click continued the way ending at node 4"
        );
        assert_eq!(app.draft.nodes, vec![4], "the endpoint seeds the draft");

        app.draw_way_add(52.94, 8.44, None);
        app.finish_way();
        let way = app.data().way(11).unwrap();
        assert_eq!(way.nodes.len(), 3);
        assert_eq!(way.nodes[..2], [3, 4], "nodes were appended to way 11");
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Way(11)));
        assert_eq!(
            app.data().ways.len(),
            2,
            "no new way was created for the continuation"
        );
    }

    #[test]
    fn clicking_a_way_start_node_continues_it_at_the_start() {
        use crate::tools::WayExtension;
        use crate::ui::Tool;
        let mut app = way_app();
        app.shell.tool = Tool::Add;
        // Node 1 is the first node of way 10.
        app.draw_way_add(52.90, 8.40, Some(1));
        assert_eq!(
            app.draft.extension(),
            Some(WayExtension {
                way: 10,
                at_start: true
            })
        );
        app.draw_way_add(52.89, 8.39, None);
        app.finish_way();
        let way = app.data().way(10).unwrap();
        assert_eq!(way.nodes.len(), 4);
        assert_eq!(way.nodes[1..], [1, 2, 3]);
    }

    #[test]
    fn each_draw_click_adds_a_node_to_the_data_immediately() {
        use crate::ui::Tool;
        let mut app = app();
        app.shell.tool = Tool::Add;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        app.fit_if_needed(rect);
        let nodes_before = app.data().nodes.len();

        let first = app.map.screen_pos(rect, 52.92, 8.42);
        app.canvas_click(rect, first, false, false);
        assert_eq!(
            app.data().nodes.len(),
            nodes_before + 1,
            "the click created the node at once"
        );
        assert_eq!(app.draft.nodes.len(), 1, "the click is in the draft at once");

        let second = app.map.screen_pos(rect, 52.93, 8.43);
        app.canvas_click(rect, second, false, false);
        assert_eq!(app.data().nodes.len(), nodes_before + 2);
        assert_eq!(app.draft.nodes.len(), 2);
    }

    #[test]
    fn enter_finishes_and_escape_keeps_the_drawn_way() {
        use crate::ui::Tool;
        let mut app = app();
        app.shell.tool = Tool::Add;
        app.draw_way_add(52.92, 8.42, None);
        app.draw_way_add(52.93, 8.43, None);
        app.run_command(Command::Finish, &egui::Context::default());
        assert!(!app.draft.is_active());
        assert!(
            matches!(app.shell.selection.single(), Some(PrimitiveRef::Way(_))),
            "the finished way is selected"
        );

        let ways_before = app.data().ways.len();
        app.clear_selection();
        app.draw_way_add(52.94, 8.44, None);
        let draft_node = app.draft.nodes[0];
        app.draw_way_add(52.95, 8.45, None);
        app.run_command(Command::Escape, &egui::Context::default());
        assert!(!app.draft.is_active(), "Esc ended the draft");
        assert_eq!(
            app.data().ways.len(),
            ways_before + 1,
            "Esc kept the drawn way"
        );
        assert!(
            app.data().ways.values().any(|way| way.nodes.contains(&draft_node)),
            "the nodes stay part of the new way"
        );
    }

    #[test]
    fn escape_with_one_draft_node_keeps_the_node_without_a_way() {
        use crate::ui::Tool;
        let mut app = app();
        app.shell.tool = Tool::Add;
        let ways_before = app.data().ways.len();
        app.draw_way_add(52.96, 8.46, None);
        let node = app.draft.nodes[0];
        app.run_command(Command::Escape, &egui::Context::default());
        assert!(!app.draft.is_active());
        assert!(app.data().node(node).is_some());
        assert_eq!(app.data().ways.len(), ways_before, "one node cannot form a way");
    }

    #[test]
    fn escape_keeps_the_way_and_the_next_click_starts_a_new_one() {
        use crate::ui::Tool;
        let mut app = app();
        app.activate_tool(Tool::Add);
        app.draw_way_add(52.92, 8.42, None);
        app.draw_way_add(52.93, 8.43, None);
        app.draw_way_add(52.94, 8.44, None);
        let node_count = app.data().nodes.len();
        let way_count = app.data().ways.len();
        app.run_command(Command::Escape, &egui::Context::default());
        assert!(!app.draft.is_active(), "Esc ended the draft");
        assert_eq!(app.data().nodes.len(), node_count, "the nodes stay");
        assert_eq!(app.data().ways.len(), way_count + 1, "the open way stays");
        let Some(PrimitiveRef::Way(finished)) = app.shell.selection.single() else {
            panic!("the finished way is selected");
        };
        assert_eq!(app.data().way(finished).unwrap().nodes.len(), 3);
        // A second Esc is a no-op and keeps that selection.
        app.run_command(Command::Escape, &egui::Context::default());
        assert_eq!(
            app.shell.selection.single(),
            Some(PrimitiveRef::Way(finished))
        );
        // The next click starts a fresh way instead of extending it again.
        app.draw_way_add(52.95, 8.45, None);
        assert_eq!(app.draft.extension(), None, "no continuation anchor");
        assert_eq!(app.draft.nodes.len(), 1);
        assert_eq!(app.data().way(finished).unwrap().nodes.len(), 3);
    }

    #[test]
    fn switching_tools_abandons_the_draft_preview_but_keeps_the_data() {
        use crate::ui::Tool;
        let mut app = app();
        app.activate_tool(Tool::Add);
        app.draw_way_add(52.92, 8.42, None);
        app.draw_way_add(52.93, 8.43, None);
        let nodes = app.data().nodes.len();
        let ways = app.data().ways.len();
        app.run_command(Command::ToolSelect, &egui::Context::default());
        assert_eq!(app.shell.tool, Tool::Select);
        assert!(!app.draft.is_active(), "the green preview is gone");
        assert_eq!(app.data().nodes.len(), nodes, "no node was deleted");
        assert_eq!(app.data().ways.len(), ways, "no way was deleted");
        // activate_tool is the same path the tool strip uses.
        app.activate_tool(Tool::Add);
        app.draw_way_add(52.94, 8.44, None);
        app.activate_tool(Tool::Extrude);
        assert!(!app.draft.is_active());
        assert_eq!(app.data().nodes.len(), nodes + 1);
    }

    #[test]
    fn switching_layers_mid_draw_abandons_the_preview() {
        use crate::ui::Tool;
        let mut app = app();
        app.activate_tool(Tool::Add);
        app.add_data_layer();
        app.draw_way_add(52.92, 8.42, None);
        assert!(app.draft.is_active());
        app.switch_data_layer(0);
        assert!(!app.draft.is_active(), "the draft belongs to the old layer");
    }

    /// A segment midpoint, its unit normal and the canvas for the extrude tests.
    fn extrude_setup() -> (RosmApp, egui::Rect, egui::Pos2, egui::Pos2, egui::Vec2) {
        let mut app = way_app();
        let rect = canvas_rect();
        app.fit_if_needed(rect);
        let (a, b) = app.extrude_segment_points(rect, 10, 0).unwrap();
        let normal = app.extrude_segment_normal(rect, 10, 0).unwrap();
        let start = a + (b - a) * 0.5;
        (app, rect, start, a, normal)
    }

    #[test]
    fn extrude_drag_is_perpendicular_by_default_toward_the_pointer() {
        let (mut app, rect, start, a, normal) = extrude_setup();
        let b = app.extrude_segment_points(rect, 10, 0).unwrap().1;
        // A press on the segment starts the drag even without an interact pos.
        assert!(app.begin_extrude(rect, None, Some(start)));
        let mut drag = app.extrude.expect("the drag started on the segment");
        drag.update(start + normal * 40.0);
        app.extrude = Some(drag);
        let undo_before = app.editor.undo_len();
        let nodes_before = app.data().way(10).unwrap().nodes.len();
        // No modifier: the angle stays locked to the perpendicular.
        app.commit_extrude(rect, ExtrudeDrag::locks_angle(false, false));
        assert_eq!(app.editor.undo_len(), undo_before + 1, "one undo step");
        assert_eq!(
            app.shell.selection.single(),
            Some(PrimitiveRef::Way(10)),
            "the extruded way is selected"
        );
        let way = app.data().way(10).unwrap().clone();
        assert_eq!(way.nodes.len(), nodes_before + 2);
        for (index, original) in [(1, a), (2, b)] {
            let node = app.data().node(way.nodes[index]).unwrap();
            let offset = app.map.screen_pos(rect, node.lat, node.lon) - original;
            assert!(offset.dot(b - a).abs() < 0.5, "right angle: {offset:?}");
            assert!(
                (offset.dot(normal) - 40.0).abs() < 0.5,
                "40 px along the pointer's normal: {offset:?}"
            );
        }
        app.undo();
        assert_eq!(app.data().way(10).unwrap().nodes.len(), nodes_before);
    }

    #[test]
    fn ctrl_extrude_keeps_the_free_drag_angle() {
        let (mut app, rect, start, a, normal) = extrude_setup();
        let b = app.extrude_segment_points(rect, 10, 0).unwrap().1;
        let tangent = (b - a).normalized();
        let delta = (normal + tangent).normalized() * 40.0;
        let mut drag = ExtrudeDrag::new(10, 0, start);
        drag.update(start + delta);
        app.extrude = Some(drag);
        // Ctrl (like Shift) frees the angle.
        app.commit_extrude(rect, ExtrudeDrag::locks_angle(true, false));
        let way = app.data().way(10).unwrap().clone();
        let node = app.data().node(way.nodes[1]).unwrap();
        let offset = app.map.screen_pos(rect, node.lat, node.lon) - a;
        assert!(
            (offset - delta).length() < 0.5,
            "the drag direction is kept: {offset:?} vs {delta:?}"
        );
        assert!(
            offset.dot(b - a).abs() > 5.0,
            "a 45 degree drag is not perpendicular: {offset:?}"
        );
    }

    #[test]
    fn extrude_commits_with_the_pointer_outside_the_map_rect() {
        let (mut app, rect, start, _, normal) = extrude_setup();
        let mut drag = ExtrudeDrag::new(10, 0, start);
        drag.update(egui::pos2(rect.max.x + 50.0, rect.center().y + normal.y * 40.0));
        app.extrude = Some(drag);
        let undo_before = app.editor.undo_len();
        let nodes_before = app.data().way(10).unwrap().nodes.len();
        app.commit_extrude(rect, true);
        assert_eq!(app.editor.undo_len(), undo_before + 1);
        assert_eq!(app.data().way(10).unwrap().nodes.len(), nodes_before + 2);
    }

    #[test]
    fn a_one_pixel_extrude_drag_does_not_edit() {
        let (mut app, rect, start, _, _) = extrude_setup();
        let mut drag = ExtrudeDrag::new(10, 0, start);
        drag.update(start + egui::vec2(1.0, 0.0));
        app.extrude = Some(drag);
        let undo_before = app.editor.undo_len();
        let nodes_before = app.data().way(10).unwrap().nodes.len();
        app.commit_extrude(rect, true);
        assert_eq!(app.editor.undo_len(), undo_before);
        assert_eq!(app.data().way(10).unwrap().nodes.len(), nodes_before);
        assert!(app.extrude.is_none(), "the tiny drag is dropped");
        assert!(
            app.shell.status.contains("Ctrl or Shift"),
            "the hint says what frees the angle: {}",
            app.shell.status
        );
    }

    #[test]
    fn extrude_starts_from_the_hover_when_the_press_has_no_interact_position() {
        let (mut app, rect, start, _, _) = extrude_setup();
        assert!(
            app.begin_extrude(rect, None, Some(start)),
            "the hover position starts the drag"
        );
        assert!(app.extrude.is_some());
        app.extrude = None;
        assert!(!app.begin_extrude(rect, None, None));
        assert!(!app.begin_extrude(
            rect,
            Some(egui::pos2(rect.max.x - 1.0, rect.max.y - 1.0)),
            None
        ));
    }

    #[test]
    fn x_activates_the_extrude_tool() {
        use crate::ui::Tool;
        let mut app = app();
        app.run_command(Command::ToolExtrude, &egui::Context::default());
        assert_eq!(app.shell.tool, Tool::Extrude);
    }

    #[test]
    fn a_scripted_extrude_drag_resolves_against_the_canvas() {
        let (mut app, rect, start, _, normal) = extrude_setup();
        app.queue_extrude_drag(10, 0, normal * 40.0, false, false);
        app.run_pending_extrude(rect);
        let drag = app.extrude.expect("the preview drag");
        assert_eq!(drag.start, start);
        assert_eq!(drag.current, start + normal * 40.0);
        assert!(drag.angle_lock, "perpendicular unless `free`");
        // The commit form runs the real one-undo-step edit.
        app.queue_extrude_drag(10, 0, egui::vec2(40.0, 0.0), true, true);
        let undo = app.editor.undo_len();
        app.run_pending_extrude(rect);
        assert_eq!(app.editor.undo_len(), undo + 1);
        assert!(app.extrude.is_none(), "the committed drag is consumed");
    }

    #[test]
    fn escape_leaves_a_focused_tag_editor_before_ending_the_draw() {
        use crate::ui::Tool;
        fn press_escape(ctx: &egui::Context) {
            ctx.input_mut(|input| {
                input.events.push(egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            });
        }
        let mut app = app();
        app.activate_tool(Tool::Add);
        app.draw_way_add(52.92, 8.42, None);
        app.draw_way_add(52.93, 8.43, None);
        let ctx = egui::Context::default();
        let field = egui::Id::unique("inline-tag-editor");
        ctx.memory_mut(|memory| memory.request_focus(field));
        // The first Esc only leaves the focused field.
        press_escape(&ctx);
        crate::ui::shortcuts::handle(&mut app, &ctx);
        assert_eq!(ctx.memory(|memory| memory.focused()), None);
        assert!(app.draft.is_active(), "the draw survives the first Esc");
        // The second Esc reaches the map and ends the draw.
        press_escape(&ctx);
        crate::ui::shortcuts::handle(&mut app, &ctx);
        assert!(!app.draft.is_active());
    }

    #[test]
    fn deleting_a_selection_is_undoable() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Way(10));
        app.delete_selection();
        assert!(app.data().way(10).unwrap().deleted);
        assert!(app.shell.selection.is_empty());
        app.undo();
        assert!(!app.data().way(10).unwrap().deleted);
    }

    #[test]
    fn deleting_a_node_updates_its_ways() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Node(1));
        app.delete_selection();
        assert!(app.data().node(1).unwrap().deleted);
        assert!(
            app.data().way(10).unwrap().deleted,
            "a way with one remaining node is deleted too"
        );
        assert!(app.shell.selection.is_empty());
        app.undo();
        assert!(!app.data().way(10).unwrap().deleted);
        assert_eq!(app.data().way(10).unwrap().nodes.len(), 2);
    }

    #[test]
    fn reference_delete_cascades_to_ways_and_relations() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'/>
              <node id='2' lat='52.91' lon='8.41'/>
              <node id='3' lat='52.92' lon='8.42'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/></way>
              <relation id='20'>
                <member type='way' ref='10' role='outer'/>
                <member type='node' ref='1' role=''/>
              </relation>
            </osm>"#,
        ));
        app.select_primitive(PrimitiveRef::Node(1));
        app.delete_selection();
        app.confirm_delete_relations();
        assert!(!app.data().way(10).unwrap().deleted);
        assert_eq!(app.data().way(10).unwrap().nodes, vec![2, 3]);
        assert_eq!(app.data().relation(20).unwrap().members.len(), 1);

        app.undo();
        app.select_primitive(PrimitiveRef::Node(1));
        app.delete_selection_with_references();
        assert!(app.data().way(10).unwrap().deleted);
        assert!(app.data().relation(20).unwrap().deleted);
    }

    fn way_app() -> RosmApp {
        RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'/>
              <node id='2' lat='52.91' lon='8.41'/>
              <node id='3' lat='52.92' lon='8.42'/>
              <node id='4' lat='52.93' lon='8.43'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/></way>
              <way id='11'><nd ref='3'/><nd ref='4'/></way>
            </osm>"#,
        ))
    }

    #[test]
    fn splitting_a_way_at_a_selected_node() {
        let mut app = way_app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Node(2)]);
        app.split_selected_way();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2]);
        let chunk = app
            .data()
            .ways
            .values()
            .find(|way| !way.deleted && way.id != 10 && way.id != 11)
            .expect("a new chunk way");
        assert_eq!(chunk.nodes, vec![2, 3]);
        assert_eq!(app.shell.selection.len(), 2);
        app.undo();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2, 3]);
    }

    #[test]
    fn splitting_needs_a_node_on_the_way() {
        let mut app = way_app();
        app.select_primitive(PrimitiveRef::Way(10));
        app.split_selected_way();
        assert!(app.shell.status.contains("split at"));
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2, 3]);
    }

    #[test]
    fn combining_two_ways() {
        let mut app = way_app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Way(11)]);
        app.combine_selected_ways();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2, 3, 4]);
        assert!(app.data().way(11).unwrap().deleted);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Way(10)));
        app.undo();
        assert!(!app.data().way(11).unwrap().deleted);
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2, 3]);
    }

    #[test]
    fn reversing_a_way() {
        let mut app = way_app();
        app.select_primitive(PrimitiveRef::Way(10));
        app.reverse_selected_ways();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![3, 2, 1]);
        app.undo();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2, 3]);
    }

    #[test]
    fn merging_selected_nodes() {
        let mut app = way_app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(2), PrimitiveRef::Node(4)]);
        app.merge_selected_nodes();
        assert!(app.data().node(4).unwrap().deleted);
        assert_eq!(app.data().way(11).unwrap().nodes, vec![3, 2]);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Node(2)));
        app.undo();
        assert!(!app.data().node(4).unwrap().deleted);
    }

    #[test]
    fn saving_writes_the_core_xml() {
        let dir = std::env::temp_dir().join("rosm-gui-save-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("saved.osm");
        let mut app = app();
        app.select_primitive(PrimitiveRef::Node(1));
        app.apply_tag_edit(TagEdit {
            primitive: PrimitiveRef::Node(1),
            ops: vec![TagOp::Set {
                key: "amenity".to_owned(),
                value: "bench".to_owned(),
            }],
        });
        app.save_as(&path).unwrap();
        assert!(!app.dirty);
        let reopened = rosm_core::xml::read_file(&path).unwrap();
        assert_eq!(reopened.node(1).unwrap().tags.get("amenity"), Some("bench"));
    }

    #[test]
    fn opens_and_saves_pbf_files() {
        let dir = std::env::temp_dir().join("rosm-gui-pbf-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("roundtrip.osm.pbf");
        let original = app();
        rosm_core::pbf::write_file(&path, original.data()).unwrap();

        // The startup path and the open dialog both detect the format by
        // content now, so the .pbf extension is not what makes this work.
        let opened = RosmApp::open(&path).unwrap();
        assert_eq!(opened.data().node(1).unwrap().tags.get("name"), Some("A"));
        assert_eq!(opened.source.as_deref(), Some(path.as_path()));

        let mut app = app();
        app.open_path(&path).unwrap();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2]);
        assert!(app.shell.status.contains("Opened"), "{}", app.shell.status);

        // Saving back to a .pbf keeps it a PBF, readable by the core reader.
        app.move_node_to(1, 52.5, 8.5);
        app.save_as(&path).unwrap();
        let reread = rosm_core::pbf::read_file(&path).unwrap();
        assert_eq!(reread.node(1).unwrap().lat, 52.5);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn opens_compressed_and_mislabelled_files_by_content() {
        let dir = std::env::temp_dir().join("rosm-gui-format-test");
        std::fs::create_dir_all(&dir).unwrap();
        let original = app();
        let xml = rosm_core::xml::write_string(original.data());

        // Gzipped OSM XML with no .gz in the name.
        let gz_named_osm = dir.join("zipped.osm");
        std::fs::write(&gz_named_osm, rosm_core::inflate::gzip_compress(xml.as_bytes())).unwrap();
        let opened = RosmApp::open(&gz_named_osm).unwrap();
        assert_eq!(opened.data().node(1).unwrap().tags.get("name"), Some("A"));

        // A PBF named like OSM XML.
        let pbf_named_osm = dir.join("extract.osm");
        rosm_core::pbf::write_file(&pbf_named_osm, original.data()).unwrap();
        let opened = RosmApp::open(&pbf_named_osm).unwrap();
        assert_eq!(opened.data().way(10).unwrap().nodes, vec![1, 2]);

        // Saving under a .gz name round-trips to the same data as the plain save.
        let mut app = app();
        app.move_node_to(1, 52.5, 8.5);
        let plain = dir.join("saved.osm");
        let gzipped = dir.join("saved.osm.gz");
        app.save_as(&plain).unwrap();
        app.save_as(&gzipped).unwrap();
        let plain_data = read_osm_file(&plain).unwrap();
        let gz_data = read_osm_file(&gzipped).unwrap();
        assert_eq!(
            rosm_core::xml::write_string(&plain_data),
            rosm_core::xml::write_string(&gz_data)
        );
        assert_eq!(gz_data.node(1).unwrap().lat, 52.5);
        assert_eq!(
            rosm_core::formats::compression(&std::fs::read(&gzipped).unwrap()),
            rosm_core::formats::Compression::Gzip
        );

        // A truncated gzip file is a clear error, not a panic.
        let truncated = dir.join("truncated.osm.gz");
        let bytes = std::fs::read(&gzipped).unwrap();
        std::fs::write(&truncated, &bytes[..bytes.len() / 2]).unwrap();
        let error = read_osm_file(&truncated).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("truncated.osm.gz"), "{error}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn open_any_routes_gpx_to_a_gpx_layer_and_osm_to_data() {
        let dir = std::env::temp_dir().join("rosm-gui-open-any");
        std::fs::create_dir_all(&dir).unwrap();
        let gpx = dir.join("track.gpx");
        std::fs::write(
            &gpx,
            "<gpx><trk><trkseg><trkpt lat='1' lon='2'/></trkseg></trk></gpx>",
        )
        .unwrap();
        let app = RosmApp::open_any(&gpx).unwrap();
        assert!(
            app.layers
                .items
                .iter()
                .any(|layer| matches!(layer, crate::layers::Layer::Gpx(_)))
        );
        let osm = dir.join("map.osm");
        std::fs::write(
            &osm,
            "<osm version='0.6'><node id='1' lat='1' lon='2'/></osm>",
        )
        .unwrap();
        let app = RosmApp::open_any(&osm).unwrap();
        assert_eq!(app.data().node(1).unwrap().lat, 1.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn selection_click_and_escape() {
        let mut app = app();
        app.shell.tool = crate::ui::Tool::Select;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        app.fit_if_needed(rect);
        let pos = app.map.screen_pos(rect, 52.90, 8.40);
        app.canvas_click(rect, pos, false, false);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Node(1)));
        app.canvas_click(rect, egui::Pos2::new(1.0, 1.0), false, false);
        assert!(app.shell.selection.is_empty());
    }

    /// A node at the crossing of two ways: three overlapping candidates at
    /// one point (node 1, way 10, way 11).
    fn overlap_app() -> RosmApp {
        RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='10.0000' lon='20.0000'/>
              <node id='2' lat='10.0020' lon='20.0000'/>
              <node id='3' lat='9.9990' lon='19.9980'/>
              <node id='4' lat='10.0010' lon='20.0020'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
              <way id='11'><nd ref='3'/><nd ref='4'/></way>
            </osm>"#,
        ))
    }

    fn overlap_rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))
    }

    fn overlap_pos(app: &RosmApp, rect: egui::Rect) -> egui::Pos2 {
        app.map.screen_pos(rect, 10.0, 20.0)
    }

    #[test]
    fn repeated_clicks_cycle_through_overlapping_objects_and_wrap() {
        let mut app = overlap_app();
        let rect = overlap_rect();
        app.fit_if_needed(rect);
        let pos = overlap_pos(&app, rect);
        let undo = app.editor.undo_len();
        for expected in [
            PrimitiveRef::Node(1),
            PrimitiveRef::Way(10),
            PrimitiveRef::Way(11),
            PrimitiveRef::Node(1),
        ] {
            app.canvas_click(rect, pos, false, false);
            assert_eq!(app.shell.selection.single(), Some(expected));
            assert_eq!(app.tags.target, Some(expected), "the Tags panel follows");
        }
        assert_eq!(app.editor.undo_len(), undo, "cycling creates no undo step");
        assert!(
            app.shell.status.contains("1 of 3"),
            "the status shows the wrapped progress: {}",
            app.shell.status
        );
    }

    #[test]
    fn moving_the_pointer_six_pixels_restarts_the_cycle() {
        let mut app = overlap_app();
        let rect = overlap_rect();
        app.fit_if_needed(rect);
        let pos = overlap_pos(&app, rect);
        app.canvas_click(rect, pos, false, false);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Node(1)));
        // The next click 6 px away is a new spot: it selects the nearest
        // candidate again instead of advancing to the next one in the cycle.
        let moved = pos + egui::vec2(6.0, 0.0);
        let nearest = crate::tools::SelectCandidate::pick(&app.map, rect, moved, app.data())
            .expect("a candidate under the moved pointer")
            .primitive();
        assert_ne!(nearest, PrimitiveRef::Way(10), "the continued candidate");
        app.canvas_click(rect, moved, false, false);
        assert_eq!(app.shell.selection.single(), Some(nearest));
        assert!(app.shell.status.contains("1 of 3"), "{}", app.shell.status);
    }

    #[test]
    fn panning_and_zooming_restart_the_cycle() {
        let mut app = overlap_app();
        let rect = overlap_rect();
        app.fit_if_needed(rect);
        let pos = overlap_pos(&app, rect);
        app.canvas_click(rect, pos, false, false);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Node(1)));

        app.remember_pan_zoom();
        app.map.pan(egui::vec2(2.0, 0.0));
        app.finish_pan();
        let nearest = crate::tools::SelectCandidate::pick(&app.map, rect, pos, app.data())
            .expect("a candidate after the pan")
            .primitive();
        app.canvas_click(rect, pos, false, false);
        assert_eq!(
            app.shell.selection.single(),
            Some(nearest),
            "a pan restarts the cycle"
        );
        assert_eq!(
            app.click_cycle.progress().map(|(index, _)| index),
            Some(1),
            "the pan restarted the cycle at its first candidate"
        );

        // Advance the cycle, then zoom: the next click starts over.
        app.canvas_click(rect, pos, false, false);
        assert_eq!(
            app.click_cycle.progress().map(|(index, _)| index),
            Some(2)
        );
        app.last_map_rect = Some(rect);
        app.zoom_in();
        let pos = overlap_pos(&app, rect);
        let nearest = crate::tools::SelectCandidate::pick(&app.map, rect, pos, app.data())
            .expect("a candidate after the zoom")
            .primitive();
        app.canvas_click(rect, pos, false, false);
        assert_eq!(
            app.shell.selection.single(),
            Some(nearest),
            "a zoom restarts the cycle"
        );
        assert_eq!(
            app.click_cycle.progress().map(|(index, _)| index),
            Some(1),
            "the zoom restarted the cycle at its first candidate"
        );
    }

    #[test]
    fn shift_click_removes_and_never_cycles() {
        let mut app = overlap_app();
        let rect = overlap_rect();
        app.fit_if_needed(rect);
        let pos = overlap_pos(&app, rect);
        app.canvas_click(rect, pos, false, false);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Node(1)));
        app.canvas_click(rect, pos, true, false);
        assert!(
            app.shell.selection.is_empty(),
            "shift-click on the selected node removes it"
        );
        // The next plain click starts at the nearest candidate again.
        app.canvas_click(rect, pos, false, false);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Node(1)));
    }

    #[test]
    fn hidden_layers_and_filters_remove_cycle_candidates() {
        let mut app = overlap_app();
        let rect = overlap_rect();
        app.fit_if_needed(rect);
        let pos = overlap_pos(&app, rect);
        app.canvas_click(rect, pos, false, false);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Node(1)));

        app.set_data_layer_visible(0, false);
        app.canvas_click(rect, pos, false, false);
        assert!(
            app.shell.selection.is_empty(),
            "a primitive in a hidden layer is not a candidate"
        );

        app.set_data_layer_visible(0, true);
        app.filters.entries.push(crate::filter::FilterEntry::new(
            "type:node",
            crate::filter::FilterMode::Hide,
        ));
        app.sync_filters();
        for expected in [PrimitiveRef::Way(10), PrimitiveRef::Way(11), PrimitiveRef::Way(10)] {
            app.canvas_click(rect, pos, false, false);
            assert_eq!(app.shell.selection.single(), Some(expected));
        }
    }

    #[test]
    fn double_click_internal_point_selection_is_not_swallowed_by_cycling() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='10.0000' lon='20.0000'/>
              <node id='2' lat='10.0000' lon='20.0020'/>
              <node id='3' lat='10.0020' lon='20.0020'/>
              <node id='4' lat='10.0020' lon='20.0000'/>
              <way id='20'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='1'/></way>
            </osm>"#,
        ));
        let rect = overlap_rect();
        app.fit_if_needed(rect);
        // One cycle click at the corner, then the double-click path.
        let corner = app.map.screen_pos(rect, 10.0, 20.0);
        app.canvas_click(rect, corner, false, false);
        let inside = app.map.screen_pos(rect, 10.0005, 20.0005);
        app.select_by_internal_point_at(rect, inside, false, false);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Way(20)));
        assert_eq!(app.click_cycle.progress(), None, "the double-click ends the cycle");
    }

    #[test]
    fn select_all_and_invert_round_trip() {
        let mut app = app();
        app.select_all();
        assert_eq!(app.shell.selection.len(), 3, "two nodes and one way");
        app.invert_selection();
        assert!(app.shell.selection.is_empty());
        app.select_primitive(PrimitiveRef::Way(10));
        app.invert_selection();
        assert_eq!(
            app.shell.selection.items(),
            &[PrimitiveRef::Node(1), PrimitiveRef::Node(2)]
        );
        app.clear_selection();
        assert!(app.shell.selection.is_empty());
    }

    #[test]
    fn non_branching_sequence_command_extends_the_selection() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='1'/>
              <node id='2' lat='1' lon='2'/>
              <node id='3' lat='1' lon='3'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
              <way id='11'><nd ref='2'/><nd ref='3'/></way>
            </osm>"#,
        ));
        app.shell.selection.set(PrimitiveRef::Way(11));
        let undo_before = app.editor.undo_len();
        app.run_command(
            Command::SelectNonBranchingWaySequences,
            &egui::Context::default(),
        );
        assert_eq!(
            app.shell.selection.items(),
            &[PrimitiveRef::Way(11), PrimitiveRef::Way(10)]
        );
        assert!(app.shell.status.contains("Added 1 way"));
        assert_eq!(app.editor.undo_len(), undo_before, "selection has no undo entry");
    }

    #[test]
    fn selecting_an_area_by_an_internal_point() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='0.000' lon='0.000'/>
              <node id='2' lat='0.000' lon='0.004'/>
              <node id='3' lat='0.004' lon='0.004'/>
              <node id='4' lat='0.004' lon='0.000'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='1'/></way>
              <node id='5' lat='0.001' lon='0.001'/>
              <node id='6' lat='0.001' lon='0.003'/>
              <node id='7' lat='0.003' lon='0.003'/>
              <node id='8' lat='0.003' lon='0.001'/>
              <way id='11'><nd ref='5'/><nd ref='6'/><nd ref='7'/><nd ref='8'/><nd ref='5'/></way>
              <node id='9' lat='-0.001' lon='-0.001'/>
              <node id='12' lat='-0.001' lon='0.005'/>
              <node id='13' lat='0.005' lon='0.005'/>
              <node id='14' lat='0.005' lon='-0.001'/>
              <way id='15'><nd ref='9'/><nd ref='12'/><nd ref='13'/><nd ref='14'/><nd ref='9'/></way>
              <relation id='20'>
                <member type='way' ref='10' role='outer'/>
                <member type='way' ref='11' role='inner'/>
                <tag k='type' v='multipolygon'/>
              </relation>
            </osm>"#,
        ));
        app.select_by_internal_point(0.0005, 0.0005, false, false);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Relation(20)));
        app.select_by_internal_point(0.002, 0.002, false, false);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Way(11)));

        app.shell.selection.set(PrimitiveRef::Way(15));
        app.select_by_internal_point(0.0005, 0.0005, true, false);
        assert_eq!(
            app.shell.selection.items(),
            &[PrimitiveRef::Way(15), PrimitiveRef::Relation(20)]
        );
        app.select_by_internal_point(0.0005, 0.0005, false, true);
        assert!(app.shell.selection.is_empty());

        app.select_by_internal_point(0.01, 0.01, false, false);
        assert!(app.shell.status.contains("No closed way"));
    }

    #[test]
    fn shared_child_objects_replace_the_selection() {
        let mut app = way_app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Way(11)]);
        app.select_shared_child_objects();
        assert_eq!(app.shell.selection.items(), &[PrimitiveRef::Node(3)]);
        assert!(app.shell.status.contains("1 shared child"));
        assert_eq!(app.editor.undo_len(), 0, "selection has no undo entry");
    }

    #[test]
    fn dragging_a_selected_node_moves_the_whole_selection_once() {
        let mut app = app();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        app.fit_if_needed(rect);
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(1), PrimitiveRef::Node(2)]);
        let start = app.map.screen_pos(rect, 52.90, 8.40);
        let mut drag = crate::tools::MoveDrag::new(1, start);
        drag.update(start + egui::vec2(30.0, 0.0));
        app.drag = Some(drag);
        let before = (app.data().node(1).unwrap().clone(), app.data().node(2).unwrap().clone());
        let undo_before = app.editor.undo_len();
        app.commit_drag(rect);

        let after1 = app.data().node(1).unwrap();
        let after2 = app.data().node(2).unwrap();
        assert!(after1.lon > before.0.lon);
        assert!((after2.lat - before.1.lat - (after1.lat - before.0.lat)).abs() < 1e-12);
        assert!((after2.lon - before.1.lon - (after1.lon - before.0.lon)).abs() < 1e-12);
        assert_eq!(app.editor.undo_len(), undo_before + 1);
        app.undo();
        assert_eq!(app.data().node(1).unwrap().lat, before.0.lat);
        assert_eq!(app.data().node(2).unwrap().lat, before.1.lat);
    }

    #[test]
    fn exact_coordinates_move_the_first_node_and_keep_offsets() {
        let mut app = app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(1), PrimitiveRef::Node(2)]);
        let offset = (
            app.data().node(2).unwrap().lat - app.data().node(1).unwrap().lat,
            app.data().node(2).unwrap().lon - app.data().node(1).unwrap().lon,
        );
        app.set_selection_coordinates(53.0, 9.0);
        assert!((app.data().node(1).unwrap().lat - 53.0).abs() < 1e-12);
        assert!((app.data().node(1).unwrap().lon - 9.0).abs() < 1e-12);
        assert!(
            (app.data().node(2).unwrap().lat - (53.0 + offset.0)).abs() < 1e-12
        );
        assert!(
            (app.data().node(2).unwrap().lon - (9.0 + offset.1)).abs() < 1e-12
        );
        assert_eq!(app.editor.undo_len(), 1);
    }

    #[test]
    fn join_node_to_way_inserts_it() {
        let mut app = way_app();
        // Node 4 is the end of way 11; join it into way 10's last segment.
        app.join_node_to_way_at(4, 10, 1, false);
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2, 4, 3]);
        assert_eq!(app.data().way(11).unwrap().nodes, vec![3, 4]);
        app.undo();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2, 3]);
    }

    #[test]
    fn move_node_onto_way_moves_it_to_the_segment() {
        let mut app = way_app();
        let before = (app.data().node(4).unwrap().lat, app.data().node(4).unwrap().lon);
        app.join_node_to_way_at(4, 10, 1, true);
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2, 4, 3]);
        let node = app.data().node(4).unwrap();
        assert!(
            (node.lat - before.0).abs() > 1e-9 || (node.lon - before.1).abs() > 1e-9,
            "the node moved onto the segment"
        );
    }

    #[test]
    fn ungluing_a_shared_node_gives_each_way_its_own() {
        let mut app = way_app();
        app.select_primitive(PrimitiveRef::Node(3));
        app.unglue_selected_node();
        let kept = app.data().way(10).unwrap().nodes.clone();
        let other = app.data().way(11).unwrap().nodes.clone();
        assert_eq!(kept, vec![1, 2, 3], "the preferred way keeps the node");
        assert_ne!(other[0], 3);
        assert_eq!(
            app.shell.selection.single(),
            Some(PrimitiveRef::Node(other[0]))
        );
        app.undo();
        assert_eq!(app.data().way(11).unwrap().nodes, vec![3, 4]);
    }

    #[test]
    fn disconnecting_a_node_from_its_way() {
        let mut app = way_app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Node(2)]);
        app.unjoin_selected_nodes();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 3]);
        assert!(!app.data().node(2).unwrap().deleted);

        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Node(1)]);
        app.unjoin_selected_nodes();
        assert!(
            app.shell.status.contains("fewer than two"),
            "{}",
            app.shell.status
        );
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 3]);
    }

    #[test]
    fn copy_paste_and_duplicate_make_fresh_ids() {
        let mut app = way_app();
        app.select_primitive(PrimitiveRef::Way(10));
        app.copy_selection();
        assert_eq!(app.clipboard.ways.len(), 1);
        assert_eq!(app.clipboard.nodes.len(), 3);

        app.paste_clipboard();
        assert_eq!(app.shell.selection.len(), 4, "three nodes and the way");
        let Some(PrimitiveRef::Way(pasted)) = app
            .shell
            .selection
            .items()
            .iter()
            .find(|primitive| matches!(primitive, PrimitiveRef::Way(_)))
            .copied()
        else {
            panic!("the pasted way is selected");
        };
        assert_ne!(pasted, 10);
        assert_eq!(app.data().way(pasted).unwrap().nodes.len(), 3);
        for node in &app.data().way(pasted).unwrap().nodes {
            assert!(app.data().node(*node).is_some());
        }
        app.undo();
        assert!(app.data().way(pasted).is_none());

        // Duplicate does not replace the clipboard.
        app.select_primitive(PrimitiveRef::Node(1));
        app.duplicate_selection();
        assert_eq!(app.clipboard.ways.len(), 1);
        assert_eq!(app.clipboard.nodes.len(), 3);
    }

    #[test]
    fn pasting_tags_applies_the_clipboard_tags_to_the_selection() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='1'><tag k='amenity' v='bench'/></node>
              <node id='2' lat='2' lon='2'/>
              <node id='3' lat='3' lon='3'/>
            </osm>"#,
        ));
        app.select_primitive(PrimitiveRef::Node(1));
        app.copy_selection();
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(2), PrimitiveRef::Node(3)]);
        app.paste_tags_to_selection();
        assert_eq!(app.data().node(2).unwrap().tags.get("amenity"), Some("bench"));
        assert_eq!(app.data().node(3).unwrap().tags.get("amenity"), Some("bench"));
        app.undo();
        assert_eq!(app.data().node(2).unwrap().tags.get("amenity"), None);
    }

    #[test]
    fn pasting_lands_under_the_map_cursor() {
        let mut app = way_app();
        app.select_primitive(PrimitiveRef::Node(1));
        app.copy_selection();
        app.cursor = Some((53.0, 9.0));
        app.paste_clipboard();
        let Some(PrimitiveRef::Node(pasted)) = app.shell.selection.single() else {
            panic!("the pasted node is selected");
        };
        let node = app.data().node(pasted).unwrap();
        assert!((node.lat - 53.0).abs() < 1e-12);
        assert!((node.lon - 9.0).abs() < 1e-12);
    }

    #[test]
    fn lasso_selects_and_can_add_to_the_selection() {
        let mut app = way_app();
        for (lat, lon) in [
            (52.895, 8.395),
            (52.895, 8.425),
            (52.925, 8.425),
            (52.925, 8.395),
        ] {
            app.lasso_add(lat, lon);
        }
        app.lasso_finish(false);
        assert_eq!(
            app.shell.selection.items(),
            &[
                PrimitiveRef::Node(1),
                PrimitiveRef::Node(2),
                PrimitiveRef::Node(3),
                PrimitiveRef::Way(10)
            ]
        );

        // A second lasso around node 4 adds it with Shift.
        for (lat, lon) in [
            (52.928, 8.428),
            (52.928, 8.432),
            (52.932, 8.432),
            (52.932, 8.428),
        ] {
            app.lasso_add(lat, lon);
        }
        app.lasso_finish(true);
        assert!(app.shell.selection.contains(PrimitiveRef::Node(4)));
        assert_eq!(app.shell.selection.len(), 5);
    }

    #[test]
    fn shift_click_with_the_delete_tool_removes_one_segment() {
        let mut app = way_app();
        app.shell.tool = crate::ui::Tool::Delete;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        app.fit_if_needed(rect);
        // Middle of way 10's second segment (nodes 2 -> 3).
        let pos = app.map.screen_pos(rect, 52.915, 8.415);
        app.canvas_click(rect, pos, true, false);
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2]);
        assert!(app.shell.status.contains("segment"), "{}", app.shell.status);
        app.undo();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2, 3]);
    }

    #[test]
    fn close_way_action_and_toolbar_states() {
        let mut app = way_app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Node(2)]);
        assert!(app.can_split_way());
        assert!(!app.can_combine_ways());
        assert!(app.can_reverse_ways());
        assert!(app.can_mirror_selection());

        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Way(11)]);
        assert!(app.can_combine_ways());

        app.shell.selection.set(PrimitiveRef::Way(10));
        assert!(app.can_close_way());
        app.close_selected_way();
        assert!(app.data().way(10).unwrap().is_closed());
        assert!(!app.can_close_way());
        assert!(app.shell.status.contains("Closed way 10"), "{}", app.shell.status);
        app.undo();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2, 3]);
    }

    #[test]
    fn split_tool_splits_at_a_node_and_at_a_segment() {
        let mut app = way_app();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        app.fit_if_needed(rect);
        app.shell.tool = crate::ui::Tool::Split;

        // Node 2 is in the middle of way 10.
        let pos = app.map.screen_pos(rect, 52.91, 8.41);
        app.canvas_click(rect, pos, false, false);
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2]);
        assert_eq!(app.shell.selection.len(), 2, "both chunks are selected");
        app.undo();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2, 3]);

        // A click in the middle of the first segment inserts a node and splits.
        let pos = app.map.screen_pos(rect, 52.905, 8.405);
        app.canvas_click(rect, pos, false, false);
        assert_eq!(app.shell.selection.len(), 2);
        let chunks: Vec<_> = app
            .shell
            .selection
            .items()
            .iter()
            .filter_map(|primitive| match primitive {
                PrimitiveRef::Way(id) => app.data().way(*id).map(|way| way.nodes.len()),
                _ => None,
            })
            .collect();
        assert_eq!(chunks.iter().sum::<usize>(), 5, "3 original + 1 inserted + closure? no closure");
        app.undo();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2, 3]);
    }

    #[test]
    fn search_runs_josm_syntax_and_selects_the_results() {
        let mut app = app();
        app.shell.search_query = "type:node name=A".to_owned();
        app.open_search();
        assert_eq!(app.shell.search_results, vec![PrimitiveRef::Node(1)]);
        assert!(app.shell.search_error.is_none());

        app.select_search_results(false);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Node(1)));

        app.shell.search_query = "type:way".to_owned();
        app.refresh_search();
        app.select_search_results(true);
        assert_eq!(app.shell.selection.len(), 2);

        app.shell.search_query = "type:area".to_owned();
        app.refresh_search();
        assert!(app.shell.search_error.is_some());
        assert!(app.shell.search_results.is_empty());
    }

    #[test]
    fn search_results_can_be_removed_zoomed_copied_and_exported() {
        let mut app = app();
        app.shell.search_query = "type:node".to_owned();
        app.open_search();
        assert_eq!(
            app.shell.search_results,
            vec![PrimitiveRef::Node(1), PrimitiveRef::Node(2)]
        );
        assert_eq!(
            crate::search::result_counts(&app.shell.search_results),
            (2, 0, 0)
        );
        assert_eq!(app.search_ids_text(), Some("node/1\nnode/2".to_owned()));

        app.shell
            .selection
            .set_many([PrimitiveRef::Node(1), PrimitiveRef::Way(10)]);
        app.remove_search_results();
        assert_eq!(
            app.shell.selection.items().to_vec(),
            vec![PrimitiveRef::Way(10)]
        );

        app.zoom_to_search_results();
        assert!(app.shell.status.contains("map is not visible yet"));

        let path = std::env::temp_dir().join(format!(
            "rosm-search-export-{}-{}.tsv",
            std::process::id(),
            app.shell.search_results.len()
        ));
        app.export_search_results(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("type\tid\tname\n"));
        assert!(text.contains("node\t1\tA\n"), "{text}");
        assert!(text.contains("node\t2\t\n"), "{text}");
        let _ = std::fs::remove_file(&path);

        app.shell.search_results.clear();
        assert_eq!(app.search_ids_text(), None);
        assert!(app.export_search_results(&path).is_err());
    }

    #[test]
    fn search_errors_report_a_position_and_history_keeps_recent_expressions() {
        let mut app = app();
        app.shell.search_query = "type:node )".to_owned();
        app.open_search();
        assert!(app.shell.search_error.is_some());
        assert!(app.shell.search_error_position.is_some());

        app.shell.search_query = "type:node".to_owned();
        app.refresh_search();
        assert!(app.shell.search_error.is_none());
        assert!(app.shell.search_error_position.is_none());

        for expression in ["type:node", "type:way", "type:node"] {
            app.shell.search_query = expression.to_owned();
            app.refresh_search();
            app.remember_search();
        }
        assert_eq!(app.shell.search_history, vec!["type:node", "type:way"]);
        app.apply_search_history(1);
        assert_eq!(app.shell.search_query, "type:way");

        app.shell.search_query = "(".to_owned();
        app.refresh_search();
        app.remember_search();
        assert_eq!(app.shell.search_history.len(), 2, "invalid searches are not remembered");

        for index in 0..12 {
            app.shell.search_query = format!("id:{index}");
            app.refresh_search();
            app.remember_search();
        }
        assert_eq!(app.shell.search_history.len(), 10);
        assert_eq!(app.shell.search_history[0], "id:11");

        app.clear_search_history();
        assert!(app.shell.search_history.is_empty());
    }

    #[test]
    fn relation_editor_adds_moves_roles_and_removes_members() {
        let mut app = app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(1), PrimitiveRef::Node(2)]);
        app.create_relation_from_selection();
        let Some(PrimitiveRef::Relation(id)) = app.shell.selection.single() else {
            panic!("the new relation is selected");
        };
        assert_eq!(app.data().relation(id).unwrap().members.len(), 2);
        assert!(app.shell.relation_editor.is_open());

        app.shell.selection.set(PrimitiveRef::Way(10));
        app.shell.relation_editor.new_role = "outer".to_owned();
        app.add_selection_to_relation();
        let relation = app.data().relation(id).unwrap();
        assert_eq!(relation.members.len(), 3);
        assert_eq!(relation.members[2].role, "outer");

        app.set_relation_member_role(0, "label");
        assert_eq!(app.data().relation(id).unwrap().members[0].role, "label");

        app.move_relation_member(2, 0);
        assert_eq!(app.data().relation(id).unwrap().members[0].kind, "way");

        app.remove_relation_members(&[0]);
        assert_eq!(app.data().relation(id).unwrap().members.len(), 2);

        app.undo();
        assert_eq!(app.data().relation(id).unwrap().members.len(), 3);
        assert_eq!(app.shell.relation_editor.roles.len(), 3);
    }

    #[test]
    fn relation_member_type_sort_and_top_bottom_edits_are_undoable() {
        let mut app = app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(1), PrimitiveRef::Node(2)]);
        app.create_relation_from_selection();
        let Some(PrimitiveRef::Relation(id)) = app.shell.selection.single() else {
            panic!("the new relation is selected");
        };
        app.shell.selection.set(PrimitiveRef::Way(10));
        app.add_selection_to_relation();
        assert_eq!(app.data().relation(id).unwrap().members.len(), 3);

        // Changing the type of one member is one undo step.
        app.set_relation_member_type(0, "relation");
        assert_eq!(
            app.data().relation(id).unwrap().members[0].kind,
            "relation"
        );
        app.undo();
        assert_eq!(app.data().relation(id).unwrap().members[0].kind, "node");

        // Put the way first, then sort it back: the sort is one undo step.
        app.move_relation_member(2, 0);
        assert_eq!(app.data().relation(id).unwrap().members[0].kind, "way");
        app.sort_relation_members();
        let kinds: Vec<String> = app
            .data()
            .relation(id)
            .unwrap()
            .members
            .iter()
            .map(|member| member.kind.clone())
            .collect();
        assert_eq!(kinds, ["node", "node", "way"]);
        app.undo();
        assert_eq!(app.data().relation(id).unwrap().members[0].kind, "way");

        // Top and bottom are moves too.
        app.move_relation_member(0, 2);
        assert_eq!(app.data().relation(id).unwrap().members[2].kind, "way");
        app.move_relation_member(2, 0);
        assert_eq!(app.data().relation(id).unwrap().members[0].kind, "way");
    }

    #[test]
    fn relation_ordering_variants_are_one_undo_step_each() {
        use crate::relations::MemberOrder;
        let mut app = app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(1), PrimitiveRef::Node(2)]);
        app.create_relation_from_selection();
        let Some(PrimitiveRef::Relation(id)) = app.shell.selection.single() else {
            panic!("the new relation is selected");
        };
        app.shell.selection.set(PrimitiveRef::Way(10));
        app.shell.relation_editor.new_role = "outer".to_owned();
        app.add_selection_to_relation();
        let roles = |app: &RosmApp| -> Vec<String> {
            app.data()
                .relation(id)
                .unwrap()
                .members
                .iter()
                .map(|member| member.role.clone())
                .collect()
        };
        let before = roles(&app);
        assert_eq!(before, ["", "", "outer"]);

        // Put the way in front so both orderings have something to change.
        app.move_relation_member(2, 0);
        assert_eq!(roles(&app), ["outer", "", ""]);

        app.order_relation_members(MemberOrder::RoleId);
        assert_eq!(roles(&app), ["", "", "outer"]);
        app.undo();
        assert_eq!(roles(&app), ["outer", "", ""]);

        app.order_relation_members(MemberOrder::Id);
        assert_eq!(roles(&app), ["", "", "outer"]);
        app.undo();
        assert_eq!(roles(&app), ["outer", "", ""]);

        app.order_relation_members(MemberOrder::Reverse);
        assert_eq!(roles(&app), ["", "", "outer"]);
        app.undo();
        assert_eq!(roles(&app), ["outer", "", ""]);
        assert_eq!(
            app.shell.relation_editor.roles,
            ["outer", "", ""],
            "the role drafts follow the undo"
        );

        // An ordering that changes nothing is not an undo step.
        app.order_relation_members(MemberOrder::RoleId);
        let len = app.editor.undo_len();
        app.order_relation_members(MemberOrder::RoleId);
        assert_eq!(app.editor.undo_len(), len);
        app.undo();
        assert_eq!(roles(&app), ["outer", "", ""]);
    }

    #[test]
    fn the_relation_editor_switches_to_a_parent_relation() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/>\
               <relation id='20'><member type='node' ref='1' role=''/></relation>\
               <relation id='30'><member type='relation' ref='20' role=''/>\
                 <tag k='name' v='Parent'/></relation>\
             </osm>",
        ));
        app.open_relation_editor(20);
        assert_eq!(
            app.parent_relations(&[PrimitiveRef::Relation(20)]),
            vec![(30, "Parent".to_owned())]
        );
        // The parent row opens the referring relation in the same editor.
        app.open_relation_editor(30);
        assert_eq!(app.shell.relation_editor.target, Some(30));
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Relation(30)));
    }

    #[test]
    fn memberships_group_the_selection_by_parent_relation_and_role() {
        let app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/>\
               <node id='2' lat='2' lon='2'/>\
               <way id='10'><nd ref='1'/><nd ref='2'/></way>\
               <relation id='20'>\
                 <member type='node' ref='1' role='label'/>\
                 <member type='way' ref='10' role='outer'/>\
               </relation>\
               <relation id='30'><member type='node' ref='1' role='stop'/></relation>\
             </osm>",
        ));
        // One node in two relations: one row each, with its own role.
        let groups = app.parent_groups(&[PrimitiveRef::Node(1)]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].relation, 20);
        assert_eq!(groups[0].roles(), ["label"]);
        assert_eq!(groups[1].relation, 30);
        assert_eq!(groups[1].roles(), ["stop"]);

        // Several selected primitives in one relation group into one row.
        let groups =
            app.parent_groups(&[PrimitiveRef::Node(1), PrimitiveRef::Way(10)]);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].relation, 20);
        assert_eq!(groups[0].selected_count(), 2);
        assert_eq!(groups[0].roles(), ["label", "outer"]);
        assert_eq!(groups[1].relation, 30);
        assert_eq!(groups[1].selected_count(), 1);

        // And the selection summary the delete confirmation uses stays unique.
        assert_eq!(app.parent_relations(&[PrimitiveRef::Node(1), PrimitiveRef::Way(10)]).len(), 2);
    }

    #[test]
    fn a_membership_row_opens_the_editor_on_that_relation() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/>\
               <relation id='20'><member type='node' ref='1' role='label'/></relation>\
               <relation id='30'><member type='node' ref='1' role='stop'/>\
                 <tag k='name' v='Route'/></relation>\
             </osm>",
        ));
        let group = app.parent_groups(&[PrimitiveRef::Node(1)])[1].clone();
        // The row action is the editor's own open path.
        app.open_relation_editor(group.relation);
        assert_eq!(app.shell.relation_editor.target, Some(30));
        assert_eq!(app.relations_panel.target, Some(30));
        assert_eq!(
            app.shell.selection.single(),
            Some(PrimitiveRef::Relation(30))
        );
        assert_eq!(
            app.relation_summary(30).unwrap().name.as_deref(),
            Some("Route")
        );
    }

    #[test]
    fn the_panel_adds_and_removes_only_memberships_and_undo_restores() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='1'/>\
               <node id='2' lat='2' lon='2'/>\
               <relation id='20'><member type='node' ref='1' role='label'/></relation>\
             </osm>",
        ));
        app.shell.selection.set(PrimitiveRef::Node(2));
        assert!(app
            .editor
            .parents_of(rosm_core::Primitive::Node(2))
            .is_empty());
        assert!(app.add_selection_to_relation_id(20, "stop"));
        let parents = app.editor.parents_of(rosm_core::Primitive::Node(2));
        assert_eq!(parents.len(), 1);
        assert_eq!(parents[0].relation, 20);
        assert_eq!(parents[0].role, "stop");
        assert!(app.editor.data.node(2).is_some(), "the primitive stays");
        assert_eq!(app.editor.data.relation(20).unwrap().members.len(), 2);
        app.undo();
        assert_eq!(app.editor.data.relation(20).unwrap().members.len(), 1);
        assert!(app
            .editor
            .parents_of(rosm_core::Primitive::Node(2))
            .is_empty());

        app.shell.selection.set(PrimitiveRef::Node(1));
        assert_eq!(app.remove_selection_from_relation(20), 1);
        assert!(app.editor.data.relation(20).unwrap().members.is_empty());
        assert!(app.editor.data.node(1).is_some(), "the primitive stays");
        app.undo();
        assert_eq!(app.editor.data.relation(20).unwrap().members.len(), 1);

        // A role-aware remove takes only that membership.
        app.editor
            .add_relation_members(
                20,
                &[rosm_core::model::Member {
                    kind: "node".into(),
                    id: 1,
                    role: "stop".into(),
                }],
                None,
            )
            .unwrap();
        assert_eq!(
            app.remove_selection_memberships(20, Some("stop")),
            1
        );
        let members = &app.editor.data.relation(20).unwrap().members;
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].role, "label");
        assert!(app.editor.data.node(1).is_some());
    }

    #[test]
    fn quick_add_by_id_accepts_missing_members_and_is_undoable() {
        let mut app = app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(1), PrimitiveRef::Node(2)]);
        app.create_relation_from_selection();
        let Some(PrimitiveRef::Relation(id)) = app.shell.selection.single() else {
            panic!("the new relation is selected");
        };
        app.shell.relation_editor.new_role = "label".to_owned();
        app.shell.relation_editor.add_id = "n999".to_owned();
        app.add_relation_member_by_id();
        let relation = app.data().relation(id).unwrap();
        assert_eq!(relation.members.len(), 3);
        assert_eq!(relation.members[2].kind, "node");
        assert_eq!(relation.members[2].id, 999);
        assert_eq!(relation.members[2].role, "label");
        assert!(app.data().node(999).is_none(), "the member stays incomplete");
        assert!(app.shell.relation_editor.add_id.is_empty());
        assert!(app.shell.status.contains("not downloaded"));
        app.undo();
        assert_eq!(app.data().relation(id).unwrap().members.len(), 2);

        // The long form adds an existing object too.
        app.shell.relation_editor.add_id = "way 10".to_owned();
        app.add_relation_member_by_id();
        assert_eq!(
            app.data().relation(id).unwrap().members.last().unwrap().kind,
            "way"
        );
        app.undo();

        // A relation cannot contain itself.
        app.shell.relation_editor.add_id = format!("r{id}");
        app.add_relation_member_by_id();
        assert!(app.shell.status.contains("cannot contain itself"));
        assert_eq!(app.data().relation(id).unwrap().members.len(), 2);

        // Unparseable input reports instead of editing.
        app.shell.relation_editor.add_id = "x12".to_owned();
        app.add_relation_member_by_id();
        assert!(app.shell.status.contains("not a member id"));
        assert_eq!(app.data().relation(id).unwrap().members.len(), 2);
    }

    #[test]
    fn adding_a_selection_to_a_route_suggests_and_numbers_roles() {
        const ROUTE_PRESET_XML: &str = r#"<presets xmlns="http://josm.openstreetmap.de/tagging-preset-1.0">
              <item name="Bus Route" type="relation">
                <key key="type" value="route" />
                <key key="route" value="bus" />
                <roles>
                  <role key="stop" text="Stop" type="node" member_expression="public_transport=stop_position" />
                  <role key="platform" text="Platform" type="node,way,closedway" member_expression="public_transport=platform" />
                </roles>
              </item>
            </presets>"#;
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'><tag k='public_transport' v='stop_position'/></node>
               <node id='2' lat='2' lon='2'><tag k='public_transport' v='stop_position'/></node>
               <node id='3' lat='3' lon='3'><tag k='public_transport' v='platform'/></node>
               <relation id='20'>
                 <member type='node' ref='1' role='stop'/>
                 <tag k='type' v='route'/><tag k='route' v='bus'/>
               </relation>
             </osm>",
        ));
        app.presets = rosm_core::preset::PresetCatalog::parse(ROUTE_PRESET_XML);
        app.open_relation_editor(20);
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(2), PrimitiveRef::Node(3)]);
        app.add_selection_to_relation();
        let relation = app.data().relation(20).unwrap();
        assert_eq!(relation.members.len(), 3);
        assert_eq!(relation.members[1].role, "stop_2", "the stop role is numbered");
        assert_eq!(relation.members[2].role, "platform");
        assert_eq!(app.shell.relation_editor.roles, ["stop", "stop_2", "platform"]);
        // Several selected objects are one undo step.
        app.undo();
        assert_eq!(app.data().relation(20).unwrap().members.len(), 1);

        // A typed role wins over the suggestion, for every member.
        app.shell.relation_editor.new_role = "via".to_owned();
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(2), PrimitiveRef::Node(3)]);
        app.add_selection_to_relation();
        let relation = app.data().relation(20).unwrap();
        assert_eq!(relation.members[1].role, "via");
        assert_eq!(relation.members[2].role, "via");
    }

    #[test]
    fn a_relation_from_the_selection_gets_a_suggested_type_and_roles() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <node id='2' lat='2' lon='2'/>
               <node id='3' lat='3' lon='3'/>
               <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='1'/></way>
               <way id='11'><nd ref='1'/><nd ref='2'/></way>
             </osm>",
        ));
        let new_relation = |app: &RosmApp| -> rosm_core::model::Relation {
            let Some(PrimitiveRef::Relation(id)) = app.shell.selection.single() else {
                panic!("the new relation is selected");
            };
            app.data().relation(id).unwrap().clone()
        };

        // A closed way suggests a multipolygon with an outer ring.
        app.shell.selection.set(PrimitiveRef::Way(10));
        app.create_relation_from_selection();
        let relation = new_relation(&app);
        assert_eq!(relation.tags.get("type"), Some("multipolygon"));
        assert_eq!(relation.members[0].role, "outer");
        app.undo();

        // Nodes and open ways suggest a route.
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(3), PrimitiveRef::Way(11)]);
        app.create_relation_from_selection();
        let relation = new_relation(&app);
        assert_eq!(relation.tags.get("type"), Some("route"));
        assert_eq!(relation.members.len(), 2);
        app.undo();

        // A single node is a collection.
        app.shell.selection.set(PrimitiveRef::Node(1));
        app.create_relation_from_selection();
        assert_eq!(new_relation(&app).tags.get("type"), Some("collection"));
        assert_eq!(new_relation(&app).members.len(), 1);
    }

    #[test]
    fn relation_list_duplicates_deletes_and_tracks_recent_relations() {
        let mut app = app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(1), PrimitiveRef::Node(2)]);
        app.create_relation_from_selection();
        let Some(PrimitiveRef::Relation(id)) = app.shell.selection.single() else {
            panic!("the new relation is selected");
        };
        assert_eq!(app.shell.recent_relations.first(), Some(&id));
        app.editor
            .set_tag(
                rosm_core::editor::Primitive::Relation(id),
                "name",
                Some("Route"),
            )
            .unwrap();

        app.duplicate_relation(id);
        let Some(PrimitiveRef::Relation(copy)) = app.shell.selection.single() else {
            panic!("the copied relation is selected");
        };
        assert_ne!(copy, id);
        assert_eq!(
            app.data().relation(copy).unwrap().members,
            app.data().relation(id).unwrap().members
        );
        assert_eq!(app.data().relation(copy).unwrap().tags.get("name"), Some("Route"));
        assert_eq!(app.shell.recent_relations.first(), Some(&copy));
        assert!(app.shell.relation_editor.target == Some(copy));

        app.undo();
        assert!(app.data().relation(copy).is_none());
        assert!(!app.shell.relation_editor.is_open());

        app.delete_relation(id);
        assert!(app.data().relation(id).unwrap().deleted);
        assert!(!app.shell.recent_relations.contains(&id));
        app.undo();
        assert!(!app.data().relation(id).unwrap().deleted);

        app.delete_relation(999);
        assert!(app.shell.status.contains("not in the data"));
    }

    #[test]
    fn applying_a_preset_tags_the_selection_once() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Way(10));
        let preset = rosm_core::preset::search("Residential")
            .into_iter()
            .find(|preset| preset.group == "Highway")
            .copied()
            .unwrap();
        app.apply_preset(preset);
        assert_eq!(app.data().way(10).unwrap().tags.get("highway"), Some("residential"));
        assert_eq!(app.editor.undo_len(), 1);
        app.undo();
        assert_eq!(app.data().way(10).unwrap().tags.get("highway"), None);

        app.shell.selection.clear();
        app.apply_preset(preset);
        assert!(app.shell.status.contains("Select"));
    }

    #[test]
    fn applying_an_xml_preset_tags_the_selection_once() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Way(10));
        let item = app
            .presets
            .search("Residential")
            .into_iter()
            .find(|item| item.group == "Highway")
            .cloned()
            .unwrap();
        let mut values = std::collections::HashMap::new();
        values.insert("surface".to_owned(), "asphalt".to_owned());
        values.insert("lanes".to_owned(), "2".to_owned());
        app.apply_preset_item(&item, &values);
        let way = app.data().way(10).unwrap();
        assert_eq!(way.tags.get("highway"), Some("residential"));
        assert_eq!(way.tags.get("surface"), Some("asphalt"));
        assert_eq!(way.tags.get("lanes"), Some("2"));
        assert_eq!(app.editor.undo_len(), 1);
        app.undo();
        assert_eq!(app.data().way(10).unwrap().tags.get("highway"), None);
    }

    #[test]
    fn check_values_set_and_remove_tags_in_one_command() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Way(10));
        let item = app
            .presets
            .search("Residential")
            .into_iter()
            .find(|item| item.group == "Highway")
            .cloned()
            .unwrap();
        app.apply_preset_item(&item, &std::collections::HashMap::new());
        assert_eq!(app.data().way(10).unwrap().tags.get("highway"), Some("residential"));
        let mut values = std::collections::HashMap::new();
        values.insert("oneway".to_owned(), "yes".to_owned());
        let before = app.editor.undo_len();
        app.apply_preset_item(&item, &values);
        assert_eq!(app.data().way(10).unwrap().tags.get("oneway"), Some("yes"));
        assert_eq!(app.editor.undo_len(), before + 1);
        // Unchecking writes the off value, like JOSM's QuadStateCheckBox.
        values.insert("oneway".to_owned(), "no".to_owned());
        let before = app.editor.undo_len();
        app.apply_preset_item(&item, &values);
        assert_eq!(app.data().way(10).unwrap().tags.get("oneway"), Some("no"));
        assert_eq!(app.editor.undo_len(), before + 1);
        // The unset state removes the key in the same single undoable
        // command.
        values.insert("oneway".to_owned(), String::new());
        let before = app.editor.undo_len();
        app.apply_preset_item(&item, &values);
        assert_eq!(app.data().way(10).unwrap().tags.get("oneway"), None);
        assert_eq!(app.editor.undo_len(), before + 1);
    }

    #[test]
    fn clearing_a_text_field_removes_the_tag() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Way(10));
        let item = app
            .presets
            .search("Residential")
            .into_iter()
            .find(|item| item.group == "Highway")
            .cloned()
            .unwrap();
        app.editor
            .set_tags(rosm_core::Primitive::Way(10), &{
                let mut tags = rosm_core::model::Tags::new();
                tags.put("surface", "asphalt");
                tags
            })
            .unwrap();
        let mut values = std::collections::HashMap::new();
        values.insert("surface".to_owned(), String::new());
        app.apply_preset_item(&item, &values);
        assert_eq!(app.data().way(10).unwrap().tags.get("surface"), None);
    }

    #[test]
    fn a_mixed_preset_form_only_applies_edited_fields() {
        let mut app = app();
        app.presets = rosm_core::preset::PresetCatalog::parse(
            r#"<presets><item name="X" type="node">
                 <text key="name" />
                 <combo key="surface" values="asphalt,gravel" />
                 <check key="bridge" value_on="yes" value_off="no" />
               </item></presets>"#,
        );
        for (id, name, surface, bridge) in [
            (1, "First", "asphalt", "yes"),
            (2, "Second", "asphalt", "no"),
        ] {
            let mut tags = rosm_core::model::Tags::new();
            tags.put("name", name);
            tags.put("surface", surface);
            tags.put("bridge", bridge);
            app.editor
                .set_tags(rosm_core::Primitive::Node(id), &tags)
                .unwrap();
        }
        app.shell
            .selection
            .set_many([PrimitiveRef::Node(1), PrimitiveRef::Node(2)]);
        let item = app.presets.items[0].clone();
        let form = crate::ui::presets::PresetForm::new(&app, item.clone());
        assert_eq!(form.values["name"].value, rosm_core::preset::xml::DIFFERENT_VALUE);
        assert_eq!(form.values["bridge"].value, rosm_core::preset::xml::DIFFERENT_VALUE);
        let before = app.editor.undo_len();
        app.apply_preset_form(&form);
        assert_eq!(app.editor.undo_len(), before, "nothing changed, no undo step");
        assert_eq!(app.data().node(1).unwrap().tags.get("name"), Some("First"));
        assert_eq!(app.data().node(2).unwrap().tags.get("name"), Some("Second"));
        let mut form = crate::ui::presets::PresetForm::new(&app, item);
        form.values.get_mut("surface").unwrap().value = "gravel".to_owned();
        app.apply_preset_form(&form);
        assert_eq!(app.editor.undo_len(), before + 1);
        for id in [1, 2] {
            let tags = &app.data().node(id).unwrap().tags;
            assert_eq!(tags.get("surface"), Some("gravel"));
            assert_eq!(tags.get("bridge"), Some(if id == 1 { "yes" } else { "no" }));
        }
        assert_eq!(app.data().node(1).unwrap().tags.get("name"), Some("First"));
        assert_eq!(app.data().node(2).unwrap().tags.get("name"), Some("Second"));
    }

    #[test]
    fn applying_a_preset_remembers_last_values() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Way(10));
        app.presets = rosm_core::preset::PresetCatalog::parse(
            r#"<presets><item name="X" type="way">
                 <combo key="surface" values="a,b" use_last_as_default="true" />
                 <text key="level" auto_increment="-1,+1" />
               </item></presets>"#,
        );
        let item = app.presets.items[0].clone();
        let values: std::collections::HashMap<String, String> = [
            ("surface".to_owned(), "b".to_owned()),
            ("level".to_owned(), "3".to_owned()),
        ]
        .into_iter()
        .collect();
        app.apply_preset_item(&item, &values);
        assert_eq!(app.preset_last_values.get("surface").map(String::as_str), Some("b"));
        assert_eq!(app.preset_last_values.get("level").map(String::as_str), Some("3"));
    }

    #[test]
    fn a_preset_applies_to_the_whole_selection_in_one_undo_step() {
        let mut app = way_app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Way(11)]);
        let item = app
            .presets
            .search("Residential")
            .into_iter()
            .find(|item| item.group == "Highway")
            .cloned()
            .unwrap();
        let before = app.editor.undo_len();
        app.apply_preset_item(&item, &std::collections::HashMap::new());
        assert_eq!(app.editor.undo_len(), before + 1);
        assert_eq!(app.data().way(10).unwrap().tags.get("highway"), Some("residential"));
        assert_eq!(app.data().way(11).unwrap().tags.get("highway"), Some("residential"));
        app.undo();
        assert_eq!(app.data().way(10).unwrap().tags.get("highway"), None);
        assert_eq!(app.data().way(11).unwrap().tags.get("highway"), None);
    }

    #[test]
    fn a_preset_with_every_field_type_tags_a_multi_selection_and_skips_relations() {
        let mut app = app();
        app.presets = rosm_core::preset::PresetCatalog::parse(
            r#"<presets><group name="All fields">
                 <item name="Everything" type="node">
                   <key key="amenity" value="bench" />
                   <text key="name" />
                   <combo key="surface" values="asphalt,gravel" />
                   <multiselect key="cuisine" values="pizza;burger" />
                   <check key="oneway" value_on="yes" value_off="no" />
                 </item>
               </group></presets>"#,
        );
        let item = app.presets.items[0].clone();
        let mut relation_tags = rosm_core::model::Tags::new();
        relation_tags.put("type", "site");
        let relation = app
            .editor
            .add_relation(
                &[rosm_core::model::Member {
                    kind: "node".to_owned(),
                    id: 1,
                    role: String::new(),
                }],
                &relation_tags,
            )
            .unwrap();
        let before = app.data().relation(relation).unwrap().clone();
        app.shell.selection.set_many([
            PrimitiveRef::Node(1),
            PrimitiveRef::Node(2),
            PrimitiveRef::Relation(relation),
        ]);
        let mut values = std::collections::HashMap::new();
        values.insert("name".to_owned(), "Main".to_owned());
        values.insert("surface".to_owned(), "asphalt".to_owned());
        values.insert("cuisine".to_owned(), "pizza;burger".to_owned());
        values.insert("oneway".to_owned(), "yes".to_owned());
        app.apply_preset_item(&item, &values);
        for id in [1, 2] {
            let tags = &app.data().node(id).unwrap().tags;
            assert_eq!(tags.get("amenity"), Some("bench"));
            assert_eq!(tags.get("name"), Some("Main"));
            assert_eq!(tags.get("surface"), Some("asphalt"));
            assert_eq!(tags.get("cuisine"), Some("pizza;burger"));
            assert_eq!(tags.get("oneway"), Some("yes"));
        }
        let after = app.data().relation(relation).unwrap();
        assert_eq!(after.tags, before.tags, "the relation keeps its tags");
        assert_eq!(after.members, before.members, "the relation keeps its members");
    }

    #[test]
    fn create_from_selection_still_tags_the_new_relation() {
        let mut app = way_app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Way(11)]);
        app.create_relation_from_selection();
        let Some(PrimitiveRef::Relation(id)) = app.shell.selection.single() else {
            panic!("the new relation is selected");
        };
        let relation = app.data().relation(id).unwrap();
        assert_eq!(relation.tags.get("type"), Some("route"));
        assert_eq!(relation.members.len(), 2);
        assert!(app.shell.relation_editor.is_open());
    }

    #[test]
    fn the_preset_form_prefills_from_the_selected_primitive() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Way(10));
        let item = app
            .presets
            .search("Residential")
            .into_iter()
            .find(|item| item.group == "Highway")
            .cloned()
            .unwrap();
        let form = crate::ui::presets::PresetForm::new(&app, item);
        assert_eq!(
            form.values.get("surface").map(|value| value.value.as_str()),
            Some("")
        );
    }

    #[test]
    fn the_preset_form_reuses_last_values_and_auto_increment() {
        let mut app = app();
        app.select_primitive(PrimitiveRef::Way(10));
        app.presets = rosm_core::preset::PresetCatalog::parse(
            r#"<presets><item name="X" type="way">
                 <combo key="surface" values="a,b" use_last_as_default="force" />
                 <text key="level" auto_increment="-1,+1" />
               </item></presets>"#,
        );
        app.preset_last_values
            .insert("surface".to_owned(), "b".to_owned());
        app.preset_last_values
            .insert("level".to_owned(), "3".to_owned());
        app.preset_auto_increment = 1;
        let form = crate::ui::presets::PresetForm::new(&app, app.presets.items[0].clone());
        assert_eq!(form.values["surface"].value, "b");
        assert_eq!(form.values["level"].value, "4");
    }

    #[test]
    fn a_preset_xml_file_is_added_to_the_catalog() {
        let mut app = app();
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-presets-{}.xml",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"<presets><item name="Test bench" type="node"><key key="amenity" value="bench"/></item></presets>"#,
        )
        .unwrap();
        let before = app.presets.len();
        assert_eq!(app.load_preset_file(&path).unwrap(), 1);
        assert_eq!(app.presets.len(), before + 1);
        assert!(
            app.shell
                .preferences
                .message
                .as_deref()
                .unwrap()
                .contains("Test bench")
                || app.shell.preferences.message.as_deref().unwrap().contains("1 preset")
        );
        assert!(app.load_preset_file(&path.with_extension("missing")).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn remote_control_commands_edit_select_and_frame() {
        use crate::remote_control::{RemoteCommand, RemoteObject};
        let mut app = app();
        app.apply_remote_command(RemoteCommand::AddNode {
            lat: 1.0,
            lon: 2.0,
        });
        let Some(PrimitiveRef::Node(id)) = app.shell.selection.single() else {
            panic!("the new node is selected");
        };
        assert_eq!(app.data().node(id).unwrap().lat, 1.0);
        assert_eq!(app.data().node(id).unwrap().lon, 2.0);

        app.apply_remote_command(RemoteCommand::Select {
            objects: vec![RemoteObject::Way(10), RemoteObject::Node(999)],
        });
        assert_eq!(app.shell.selection.items(), &[PrimitiveRef::Way(10)]);
        // A request with only missing objects leaves the selection alone.
        app.apply_remote_command(RemoteCommand::Select {
            objects: vec![RemoteObject::Node(999)],
        });
        assert_eq!(app.shell.selection.items(), &[PrimitiveRef::Way(10)]);

        app.apply_remote_command(RemoteCommand::Imagery {
            url: "https://tiles.test/{z}/{x}/{y}.png".to_owned(),
        });
        assert_eq!(app.layers.items.len(), 1);
        app.apply_remote_command(RemoteCommand::Imagery {
            url: "https://tiles.test/plain.png".to_owned(),
        });
        assert_eq!(app.layers.items.len(), 1, "an invalid template is refused");

        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        app.apply_remote_command(RemoteCommand::Zoom {
            min_lat: 0.0,
            min_lon: 0.0,
            max_lat: 1.0,
            max_lon: 1.0,
            select: Vec::new(),
        });
        app.fit_if_needed(rect);
        assert!(app.map.center_lat > 0.0 && app.map.center_lat < 1.0);
        assert!(app.map.center_lon > 0.0 && app.map.center_lon < 1.0);
    }

    #[test]
    fn multi_selection_tag_editing_is_one_command() {
        let mut app = way_app();
        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Way(11)]);
        app.ensure_multi_tags();
        assert_eq!(app.multi_tags.total(), 2);
        app.apply_multi_tag_edit(crate::tags::MultiTagEdit {
            primitives: app.shell.selection.items().to_vec(),
            key: "surface".to_owned(),
            value: Some("asphalt".to_owned()),
        });
        assert_eq!(
            app.data().way(10).unwrap().tags.get("surface"),
            Some("asphalt")
        );
        assert_eq!(
            app.data().way(11).unwrap().tags.get("surface"),
            Some("asphalt")
        );
        assert_eq!(app.editor.undo_len(), 1);
        app.undo();
        assert_eq!(app.data().way(10).unwrap().tags.get("surface"), None);
    }

    #[test]
    fn extruding_a_segment_from_the_app_is_one_command() {
        let mut app = way_app();
        app.extrude_segment_at(10, 0, 0.001, 0.001);
        let nodes = app.data().way(10).unwrap().nodes.clone();
        assert_eq!(nodes.len(), 5, "two nodes inserted");
        assert!((app.data().node(nodes[1]).unwrap().lat - 52.901).abs() < 1e-9);
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Way(10)));
        app.undo();
        assert_eq!(app.data().way(10).unwrap().nodes.len(), 3);
    }

    #[test]
    fn accuracy_snaps_to_nodes_and_segments() {
        let mut app = way_app();
        // Within the tolerance of node 4 (52.93, 8.43): snaps onto it.
        app.accuracy_move_node(1, 52.930001, 8.430001);
        let node = app.data().node(1).unwrap();
        assert!((node.lat - 52.93).abs() < 1e-12);
        assert!((node.lon - 8.43).abs() < 1e-12);
        assert!(app.shell.status.contains("Node 4"), "{}", app.shell.status);
        app.undo();

        // Near the middle of way 10's first segment: lands on the segment.
        app.accuracy_move_node(4, 52.9051, 8.4051);
        let node = app.data().node(4).unwrap();
        let expected = crate::map::closest_point_on_segment(
            (52.90, 8.40),
            (52.91, 8.41),
            (52.9051, 8.4051),
        );
        assert!((node.lat - expected.0).abs() < 1e-12);
        assert!((node.lon - expected.1).abs() < 1e-12);
        app.undo();

        // Far from anything: the raw position is used.
        app.accuracy_move_node(4, 53.5, 9.5);
        assert_eq!(app.data().node(4).unwrap().lat, 53.5);
    }

    #[test]
    fn follow_line_appends_the_selected_way_to_the_draft() {
        let mut app = way_app();
        app.clear_selection();
        app.draft.cancel();
        app.draw_way_add(0.0, 0.0, Some(1));
        app.select_primitive(PrimitiveRef::Way(10));
        app.follow_line();
        assert_eq!(app.draft.nodes, vec![1, 2, 3]);
        assert!(app.shell.status.contains("Followed way 10"), "{}", app.shell.status);

        // The new end node 3 is the start of way 11, so it can follow on.
        app.select_primitive(PrimitiveRef::Way(11));
        app.follow_line();
        assert_eq!(app.draft.nodes, vec![1, 2, 3, 4]);
        app.draft.cancel();
    }

    #[test]
    fn follow_line_needs_an_open_way_at_the_draft_end() {
        let mut app = way_app();
        app.clear_selection();
        app.draft.cancel();
        app.draw_way_add(0.0, 0.0, Some(1));
        // The endpoint click now selects the continued way; follow_line wants
        // an explicit selection, so clear it first.
        app.clear_selection();
        app.follow_line();
        assert!(app.shell.status.contains("exactly one way"));
        // Way 10 does not end on node 1? It starts there, so node 2 is not accepted.
        app.select_primitive(PrimitiveRef::Node(2));
        app.follow_line();
        assert!(app.shell.status.contains("exactly one way"));
        app.select_primitive(PrimitiveRef::Way(10));
        app.draft.nodes = vec![2];
        app.follow_line();
        assert!(app.shell.status.contains("first or last node"), "{}", app.shell.status);
        app.draft.cancel();
    }

    #[test]
    fn aligning_selected_nodes_in_line_and_circle() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='0.000' lon='0.000'/>
              <node id='2' lat='0.002' lon='0.001'/>
              <node id='3' lat='0.001' lon='0.003'/>
              <node id='4' lat='0.004' lon='0.004'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/></way>
            </osm>"#,
        ));
        app.select_way_nodes(10);
        assert_eq!(app.shell.selection.len(), 4);
        app.align_selected_nodes(true);
        assert!(app.shell.status.contains("a line"), "{}", app.shell.status);
        assert_eq!(app.editor.undo_len(), 1);
        app.undo();
        assert_eq!(app.data().node(3).unwrap().lon, 0.003);

        app.select_way_nodes(10);
        app.align_selected_nodes(false);
        assert!(app.shell.status.contains("a circle"), "{}", app.shell.status);
        app.undo();

        app.shell.selection.set(PrimitiveRef::Node(1));
        app.align_selected_nodes(true);
        assert!(app.shell.status.contains("three nodes"));
    }

    #[test]
    fn create_circle_from_the_app_selects_the_new_way() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='0.000' lon='0.000'/>
              <node id='2' lat='0.000' lon='0.002'/>
              <node id='3' lat='0.002' lon='0.001'/>
            </osm>"#,
        ));
        app.shell.selection.set_many([
            PrimitiveRef::Node(1),
            PrimitiveRef::Node(2),
            PrimitiveRef::Node(3),
        ]);
        app.create_circle_from_selection();
        let Some(PrimitiveRef::Way(id)) = app.shell.selection.single() else {
            panic!("the circle way is selected");
        };
        let way = app.data().way(id).unwrap();
        assert!(way.is_closed());
        assert!(way.nodes.len() >= 7);
        assert!(app.shell.status.contains("circle way"), "{}", app.shell.status);
        app.undo();
        assert!(app.data().way(id).is_none());

        app.shell.selection.set(PrimitiveRef::Node(1));
        app.create_circle_from_selection();
        assert!(app.shell.status.contains("two or three"));
    }

    #[test]
    fn orthogonalizing_the_selection_from_the_app() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='0.0000' lon='0.0000'/>
              <node id='2' lat='0.0000' lon='0.0020'/>
              <node id='3' lat='0.0015' lon='0.0022'/>
              <node id='4' lat='0.0018' lon='0.0002'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='1'/></way>
            </osm>"#,
        ));
        app.select_primitive(PrimitiveRef::Way(10));
        app.orthogonalize_selected_ways();
        assert!(
            app.shell.status.contains("Orthogonalized the selection"),
            "{}",
            app.shell.status
        );
        assert_eq!(app.editor.undo_len(), 1);
        app.undo();
        assert_eq!(app.data().node(3).unwrap().lon, 0.0022);

        app.clear_selection();
        app.orthogonalize_selected_ways();
        assert!(app.shell.status.contains("usage"), "{}", app.shell.status);
    }

    #[test]
    fn mirror_rotate_and_scale_from_the_app() {
        let mut app = way_app();
        app.select_primitive(PrimitiveRef::Way(10));
        app.mirror_selection();
        assert!((app.data().node(1).unwrap().lon - 8.42).abs() < 1e-12);
        assert!((app.data().node(3).unwrap().lon - 8.40).abs() < 1e-12);
        app.undo();
        assert_eq!(app.data().node(1).unwrap().lon, 8.40);

        let before = (
            app.data().node(1).unwrap().lat,
            app.data().node(1).unwrap().lon,
        );
        app.rotate_selection(90.0);
        assert_ne!(
            (app.data().node(1).unwrap().lat, app.data().node(1).unwrap().lon),
            before
        );
        assert!(app.shell.status.contains("Rotated 2 node"), "{}", app.shell.status);
        app.undo();

        let center = (
            (app.data().node(1).unwrap().lat + app.data().node(2).unwrap().lat + app.data().node(3).unwrap().lat) / 3.0,
            (app.data().node(1).unwrap().lon + app.data().node(2).unwrap().lon + app.data().node(3).unwrap().lon) / 3.0,
        );
        // The core scales in a local plane (longitude scaled by the latitude).
        let planar = |lat: f64, lon: f64| (lon * lat.to_radians().cos(), lat);
        let pivot = planar(center.0, center.1);
        let distance = |app: &RosmApp| {
            let node = app.data().node(1).unwrap();
            let (x, y) = planar(node.lat, node.lon);
            (x - pivot.0).hypot(y - pivot.1)
        };
        let before_scale = distance(&app);
        app.scale_selection(2.0);
        let scaled = distance(&app);
        assert!((scaled - before_scale * 2.0).abs() < 1e-12, "{before_scale} -> {scaled}");
        app.undo();
    }

    #[test]
    fn distributing_three_nodes_moves_the_middle_one() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='0.000' lon='0.000'/>
              <node id='2' lat='0.002' lon='0.001'/>
              <node id='3' lat='0.010' lon='0.010'/>
            </osm>"#,
        ));
        app.shell.selection.set_many([
            PrimitiveRef::Node(1),
            PrimitiveRef::Node(2),
            PrimitiveRef::Node(3),
        ]);
        app.distribute_selection();
        let node = app.data().node(2).unwrap();
        assert!((node.lat - 0.005).abs() < 1e-6, "{}", node.lat);
        assert!((node.lon - 0.005).abs() < 1e-6, "{}", node.lon);
        assert!(app.shell.status.contains("Distributed 1 node"), "{}", app.shell.status);
        app.undo();
        assert_eq!(app.data().node(2).unwrap().lat, 0.002);

        app.clear_selection();
        app.distribute_selection();
        assert!(app.shell.status.contains("Select three nodes"));
    }

    #[test]
    fn simplify_dialog_drives_the_core_command() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='0.00000' lon='0.000'/>
              <node id='2' lat='0.00001' lon='0.001'/>
              <node id='3' lat='0.00000' lon='0.002'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/></way>
            </osm>"#,
        ));
        app.select_primitive(PrimitiveRef::Way(10));
        app.open_simplify_dialog();
        assert!(app.shell.simplify_dialog);
        app.shell.simplify_error = "0".to_owned();
        app.apply_simplify_dialog();
        assert!(app.shell.simplify_dialog, "an invalid threshold keeps the dialog");
        assert!(app.shell.status.contains("positive"), "{}", app.shell.status);

        app.shell.simplify_error = "5.0".to_owned();
        app.apply_simplify_dialog();
        assert!(!app.shell.simplify_dialog);
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 3]);
        assert!(app.shell.status.contains("Simplified 1 way"), "{}", app.shell.status);
        app.undo();
        assert_eq!(app.data().way(10).unwrap().nodes, vec![1, 2, 3]);

        app.clear_selection();
        app.open_simplify_dialog();
        assert!(!app.shell.simplify_dialog);
        assert!(app.shell.status.contains("Select at least one way"));
    }

    #[test]
    fn creating_a_multipolygon_selects_the_relation() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='0.000' lon='0.000'/>
              <node id='2' lat='0.000' lon='0.004'/>
              <node id='3' lat='0.004' lon='0.004'/>
              <node id='4' lat='0.004' lon='0.000'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='1'/><tag k='building' v='yes'/></way>
              <node id='5' lat='0.001' lon='0.001'/>
              <node id='6' lat='0.001' lon='0.002'/>
              <node id='7' lat='0.002' lon='0.002'/>
              <node id='8' lat='0.002' lon='0.001'/>
              <way id='11'><nd ref='5'/><nd ref='6'/><nd ref='7'/><nd ref='8'/><nd ref='5'/></way>
            </osm>"#,
        ));
        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Way(11)]);
        app.create_multipolygon_from_selection();
        let Some(PrimitiveRef::Relation(id)) = app.shell.selection.single() else {
            panic!("the new relation is selected");
        };
        let relation = app.data().relation(id).unwrap();
        assert_eq!(relation.tags.get("type"), Some("multipolygon"));
        assert_eq!(relation.tags.get("building"), Some("yes"));
        assert_eq!(relation.members[0].role, "outer");
        assert_eq!(relation.members[1].role, "inner");
        assert_eq!(app.data().way(10).unwrap().tags.get("building"), None);
        assert!(app.shell.status.contains("multipolygon relation"), "{}", app.shell.status);

        app.undo();
        assert!(app.data().relation(id).is_none());
        assert_eq!(app.data().way(10).unwrap().tags.get("building"), Some("yes"));

        app.clear_selection();
        app.create_multipolygon_from_selection();
        assert!(app.shell.status.contains("Select at least one closed way"));
    }

    #[test]
    fn updating_a_multipolygon_recomputes_its_roles() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='0.000' lon='0.000'/>
              <node id='2' lat='0.000' lon='0.004'/>
              <node id='3' lat='0.004' lon='0.004'/>
              <node id='4' lat='0.004' lon='0.000'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='1'/></way>
              <node id='5' lat='0.001' lon='0.001'/>
              <node id='6' lat='0.001' lon='0.002'/>
              <node id='7' lat='0.002' lon='0.002'/>
              <node id='8' lat='0.002' lon='0.001'/>
              <way id='11'><nd ref='5'/><nd ref='6'/><nd ref='7'/><nd ref='8'/><nd ref='5'/></way>
              <relation id='20'>
                <member type='way' ref='10' role='inner'/>
                <member type='way' ref='11' role='outer'/>
                <tag k='type' v='multipolygon'/>
              </relation>
            </osm>"#,
        ));
        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Way(11)]);
        assert!(app.can_update_multipolygon());
        app.update_multipolygon_from_selection();
        let relation = app.data().relation(20).unwrap();
        assert_eq!(relation.members[0].role, "outer");
        assert_eq!(relation.members[1].role, "inner");
        assert_eq!(app.shell.selection.single(), Some(PrimitiveRef::Relation(20)));
        assert!(app.shell.status.contains("Updated multipolygon"), "{}", app.shell.status);
        app.undo();
        assert_eq!(app.data().relation(20).unwrap().members[0].role, "inner");

        app.clear_selection();
        app.update_multipolygon_from_selection();
        assert!(app.shell.status.contains("multipolygon relation"));
    }

    #[test]
    fn joining_nested_areas_without_intersections_changes_nothing() {
        // JOSM's JoinAreasAction refuses areas that do not intersect at all,
        // even when one is nested inside the other.
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='0.000' lon='0.000'/>
              <node id='2' lat='0.000' lon='0.004'/>
              <node id='3' lat='0.004' lon='0.004'/>
              <node id='4' lat='0.004' lon='0.000'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='1'/><tag k='building' v='yes'/></way>
              <node id='5' lat='0.001' lon='0.001'/>
              <node id='6' lat='0.001' lon='0.003'/>
              <node id='7' lat='0.003' lon='0.003'/>
              <node id='8' lat='0.003' lon='0.001'/>
              <way id='11'><nd ref='5'/><nd ref='6'/><nd ref='7'/><nd ref='8'/><nd ref='5'/></way>
            </osm>"#,
        ));
        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Way(11)]);
        app.join_areas_from_selection();
        assert!(
            app.shell.status.contains("No intersection found"),
            "{}",
            app.shell.status
        );
        assert!(app.data().relations.is_empty());
        assert!(!app.editor.can_undo());
    }

    #[test]
    fn joining_adjacent_areas_merges_them_into_one_way() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='0.000' lon='0.000'/>
              <node id='2' lat='0.000' lon='0.002'/>
              <node id='3' lat='0.002' lon='0.002'/>
              <node id='4' lat='0.002' lon='0.000'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='1'/><tag k='building' v='yes'/></way>
              <way id='11'><nd ref='2'/><nd ref='5'/><nd ref='6'/><nd ref='3'/><nd ref='2'/></way>
              <node id='5' lat='0.000' lon='0.004'/>
              <node id='6' lat='0.002' lon='0.004'/>
            </osm>"#,
        ));
        app.shell
            .selection
            .set_many([PrimitiveRef::Way(10), PrimitiveRef::Way(11)]);
        app.join_areas_from_selection();
        assert!(
            app.shell.status.contains("Joined areas"),
            "{}",
            app.shell.status
        );
        let live: Vec<_> = app
            .data()
            .ways
            .values()
            .filter(|way| !way.deleted)
            .collect();
        assert_eq!(
            live.len(),
            1,
            "{:?}",
            live.iter()
                .map(|way| (&way.nodes, way.tags.get("building")))
                .collect::<Vec<_>>()
        );
        assert_eq!(live[0].tags.get("building"), Some("yes"));
        app.undo();
        let live: Vec<_> = app
            .data()
            .ways
            .values()
            .filter(|way| !way.deleted)
            .collect();
        assert_eq!(live.len(), 2);
    }

    #[test]
    fn insert_tool_adds_a_node_to_a_segment() {
        let mut app = app();
        app.shell.tool = crate::ui::Tool::Insert;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        app.fit_if_needed(rect);
        let pos = app.map.screen_pos(rect, 52.905, 8.405);
        app.canvas_click(rect, pos, false, false);
        assert_eq!(app.data().way(10).unwrap().nodes.len(), 3);
        assert!(matches!(
            app.shell.selection.single(),
            Some(PrimitiveRef::Node(_))
        ));
        app.undo();
        assert_eq!(app.data().way(10).unwrap().nodes.len(), 2);
    }

    #[test]
    fn a_dashed_line_is_clipped_before_dashing_so_a_huge_one_stays_cheap() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(rect);
        let mut output = ctx.run_pass(input, |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            // One segment a million points long crosses the whole viewport; at
            // a dash + gap of ten points the old loop made 100k line shapes.
            dashed_polyline(
                &painter,
                &[
                    egui::pos2(-500_000.0, 300.0),
                    egui::pos2(500_000.0, 300.0),
                ],
                egui::Stroke::new(1.5, egui::Color32::RED),
                6.0,
                4.0,
            );
        });
        output.textures_delta.clear();
        let lines = output.shapes.len();
        assert!(lines > 0, "the visible part is still dashed");
        assert!(lines < 200, "{lines} dash shapes for an 800 px viewport");
    }

    #[test]
    fn clipping_a_segment_keeps_the_visible_part_and_drops_the_invisible_one() {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0));
        let clipped = clip_segment(
            egui::pos2(-50.0, 50.0),
            egui::pos2(50.0, 50.0),
            rect,
        )
        .unwrap();
        assert_eq!(clipped, (egui::pos2(0.0, 50.0), egui::pos2(50.0, 50.0)));
        assert!(
            clip_segment(
                egui::pos2(-50.0, 50.0),
                egui::pos2(-10.0, 50.0),
                rect
            )
            .is_none(),
            "a segment left of the rect is dropped"
        );
        // A segment fully inside is unchanged.
        let inside = clip_segment(egui::pos2(10.0, 10.0), egui::pos2(20.0, 20.0), rect).unwrap();
        assert_eq!(inside, (egui::pos2(10.0, 10.0), egui::pos2(20.0, 20.0)));
    }

    #[test]
    fn hostile_plugin_gesture_sequences_stay_consistent() {
        use rosm_core::plugin::{MapModeEventKind as Kind, Modifiers};

        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let mut app = app_with_bundled_buildings_tools();
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        app.last_map_rect = Some(rect);
        let (undo, ways, nodes) = (
            app.editor.undo_len(),
            app.editor.data.ways.len(),
            app.editor.data.nodes.len(),
        );
        let send = |app: &mut RosmApp, kind, x: f32, y: f32, buttons: u8| {
            app.dispatch_plugin_map_mode_event(
                kind,
                Some((x, y)),
                rect,
                buttons,
                Modifiers::default(),
            );
        };

        // Release and drag without a press.
        send(&mut app, Kind::Release, 100.0, 100.0, 0);
        send(&mut app, Kind::Drag, 110.0, 110.0, 1);
        // Two presses without a move in between.
        send(&mut app, Kind::Press, 200.0, 200.0, 1);
        send(&mut app, Kind::Press, 200.0, 200.0, 1);
        // A double click at this stage cancels without editing.
        send(&mut app, Kind::DoubleClick, 200.0, 200.0, 1);
        assert_eq!(app.editor.undo_len(), undo);
        assert_eq!(app.editor.data.ways.len(), ways);
        assert!(app.plugin_mode.is_some(), "the mode stays active");

        // A press far outside the viewport is followed by an escape; nothing
        // is committed.
        send(&mut app, Kind::Press, -1.0e6, 1.0e6, 1);
        app.escape_plugin_map_mode();
        assert!(app.plugin_mode.is_none());
        assert_eq!(app.editor.undo_len(), undo);
        assert_eq!(app.editor.data.ways.len(), ways);
        assert_eq!(app.editor.data.nodes.len(), nodes);

        // A resize between the press and the release is just a new rect.
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        let resized = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 300.0));
        app.dispatch_plugin_map_mode_event(
            Kind::Press,
            Some((100.0, 100.0)),
            rect,
            1,
            Modifiers::default(),
        );
        app.dispatch_plugin_map_mode_event(
            Kind::Release,
            Some((180.0, 100.0)),
            resized,
            0,
            Modifiers::default(),
        );
        app.dispatch_plugin_map_mode_event(
            Kind::Escape,
            None,
            resized,
            0,
            Modifiers::default(),
        );
        assert_eq!(app.editor.undo_len(), undo);
        app.deactivate_plugin_map_mode();
    }

    #[test]
    fn a_hidden_layer_and_a_disabled_mode_mid_gesture_do_not_edit() {
        use rosm_core::plugin::{MapModeEventKind as Kind, Modifiers};

        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        let mut app = app_with_bundled_buildings_tools();
        app.toggle_plugin_map_mode("buildings-tools", "buildings");
        app.last_map_rect = Some(rect);
        let undo = app.editor.undo_len();

        // Press with the layer hidden: no panic, the mode keeps its state.
        app.set_data_layer_visible(0, false);
        app.dispatch_plugin_map_mode_event(
            Kind::Press,
            Some((400.0, 300.0)),
            rect,
            1,
            Modifiers::default(),
        );
        app.dispatch_plugin_map_mode_event(
            Kind::Release,
            Some((480.0, 300.0)),
            rect,
            0,
            Modifiers::default(),
        );

        // Disabling the plugin closes the mode; later events are no-ops.
        assert!(app.plugins.set_preference("buildings-tools", false));
        app.plugins.apply_preferences();
        app.refresh_plugin_modes();
        assert!(app.plugin_mode.is_none(), "the mode closed with its plugin");
        for kind in [Kind::Press, Kind::Drag, Kind::Release, Kind::Escape] {
            app.dispatch_plugin_map_mode_event(
                kind,
                Some((400.0, 300.0)),
                rect,
                1,
                Modifiers::default(),
            );
        }
        assert_eq!(app.editor.undo_len(), undo, "nothing was committed");
    }

    #[test]
    fn switching_modes_mid_gesture_starts_the_new_mode_fresh() {
        use rosm_core::plugin::{MapModeEventKind as Kind, Modifiers};

        let modes = r#"[{"id":"one","name":"One","icon":"buildings"},{"id":"two","name":"Two","icon":"buildings"}]"#;
        let answer = r#"{"ops":[],"status":"seen","consumed":true}"#;
        let (mut app, _) = app_with_guest(&v2_guest(modes, answer));
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));
        app.last_map_rect = Some(rect);
        app.toggle_plugin_map_mode("probe", "one");
        app.dispatch_plugin_map_mode_event(
            Kind::Press,
            Some((10.0, 10.0)),
            rect,
            1,
            Modifiers::default(),
        );
        app.toggle_plugin_map_mode("probe", "two");
        assert_eq!(
            app.plugin_mode.as_ref().map(|active| active.mode.id.as_str()),
            Some("two")
        );
        app.dispatch_plugin_map_mode_event(
            Kind::Press,
            Some((10.0, 10.0)),
            rect,
            1,
            Modifiers::default(),
        );
        app.dispatch_plugin_map_mode_event(
            Kind::Release,
            Some((10.0, 10.0)),
            rect,
            0,
            Modifiers::default(),
        );
        assert_eq!(app.shell.status, "seen");
    }

    #[test]
    fn restart_prompts_only_when_something_is_unsaved() {
        let mut app = app();
        assert!(app.request_restart(), "clean data restarts without a prompt");
        assert!(!app.shell.restart_dialog);
        app.dirty = true;
        assert!(!app.request_restart(), "unsaved edits ask first");
        assert!(app.shell.restart_dialog);
        app.shell.restart_error = Some("disk full".to_owned());
        app.cancel_restart();
        assert!(!app.shell.restart_dialog);
        assert_eq!(app.shell.restart_error, None);
    }

    #[test]
    fn a_relation_exports_to_gpx_from_the_file_selector() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'/>
              <node id='2' lat='52.91' lon='8.41'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
              <relation id='30'><member type='way' ref='10' role=''/>
                <tag k='type' v='route'/><tag k='name' v='Route'/></relation>
            </osm>"#,
        ));
        app.pick_relation_gpx_file(30);
        assert_eq!(
            app.file_dialog_target,
            Some(FileDialogTarget::ExportRelationGpx(30))
        );
        let path = std::env::temp_dir().join(format!(
            "rosm-relation-export-{}.gpx",
            std::process::id()
        ));
        app.export_relation_gpx(30, &path).unwrap();
        let gpx = rosm_core::gpx::read_file(&path).unwrap();
        assert_eq!(gpx.tracks.len(), 1);
        assert_eq!(gpx.tracks[0].name.as_deref(), Some("Route"));
        assert_eq!(gpx.tracks[0].segments[0].len(), 2);
        let _ = std::fs::remove_file(path);
    }

    fn tab_event() -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn tab_hides_and_restores_the_side_panels_and_the_map_grows() {
        let mut app = app();
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0));
        let frame = |app: &mut RosmApp, events: Vec<egui::Event>| {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(screen);
            input.events = events;
            let mut output = ctx.run_ui(input, |ui| app.show(ui));
            output.textures_delta.clear();
        };
        frame(&mut app, Vec::new());
        let docked = app.last_map_rect.expect("the map is drawn");
        frame(&mut app, vec![tab_event()]);
        assert!(app.shell.dialogs_hidden, "Tab hides the panels");
        frame(&mut app, Vec::new());
        let full = app.last_map_rect.expect("the map is drawn");
        assert!(
            full.width() > docked.width() + 100.0,
            "the map takes the dock's width: {} -> {}",
            docked.width(),
            full.width()
        );
        assert!(
            full.height() + 10.0 >= docked.height(),
            "the map keeps its height: {} -> {}",
            docked.height(),
            full.height()
        );
        frame(&mut app, vec![tab_event()]);
        assert!(!app.shell.dialogs_hidden, "Tab restores the panels");
        let restored = app.last_map_rect.expect("the map is drawn");
        assert!((restored.width() - docked.width()).abs() < 1.0);
    }

    #[test]
    fn tab_in_a_text_field_or_a_modal_does_not_hide_the_dock() {
        let mut app = app();
        let ctx = egui::Context::default();
        let mut text = String::new();
        let mut focused = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.text_edit_singleline(&mut text).request_focus();
        });
        focused.textures_delta.clear();
        let mut input = egui::RawInput::default();
        input.events.push(tab_event());
        let mut output =
            ctx.run_ui(input, |ui| crate::ui::shortcuts::handle(&mut app, ui.ctx()));
        output.textures_delta.clear();
        assert!(
            !app.shell.dialogs_hidden,
            "a Tab typed (or moved) in a text field keeps the dock"
        );

        // A modal owns Tab even when no text field has focus.
        app.shell.about_dialog = true;
        let mut input = egui::RawInput::default();
        input.events.push(tab_event());
        let mut output =
            ctx.run_ui(input, |ui| crate::ui::shortcuts::handle(&mut app, ui.ctx()));
        output.textures_delta.clear();
        assert!(!app.shell.dialogs_hidden, "a modal blocks the Tab toggle");
    }

    /// Every text run painted in a frame, in paint order.
    fn painted_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        walk(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn poi_labels_survive_several_live_frames_and_the_adaptive_ladder() {
        // The owner's bug: a single scripted frame shows labels, but in live
        // use a few pan/zoom frames feed the adaptive controller and the
        // labels never come back. This drives the same multi-frame path.
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.9000' lon='8.4000'><tag k='amenity' v='cafe'/><tag k='name' v='Cafe Central'/></node>
              <node id='2' lat='52.9002' lon='8.4002'><tag k='shop' v='bakery'/><tag k='name' v='Bakery'/></node>
              <node id='3' lat='52.9004' lon='8.4004'><tag k='highway' v='street_lamp'/></node>
            </osm>"#,
        ));
        app.set_view(52.9002, 8.4002, 18.0);
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let frame = |app: &mut RosmApp| {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(screen);
            let mut output = ctx.run_ui(input, |ui| app.show(ui));
            output.textures_delta.clear();
            painted_texts(&output.shapes)
        };
        let cold = frame(&mut app);
        assert!(
            cold.iter().any(|text| text == "Cafe Central"),
            "the cold frame paints the POI label: {cold:?}"
        );
        // Pan and zoom a few times: the live path rebuilds the pan cache.
        for (dx, dy) in [(40.0, 0.0), (-25.0, 10.0), (0.0, -30.0)] {
            app.pan_by(dx, dy);
            let texts = frame(&mut app);
            assert!(
                texts.iter().any(|text| text == "Cafe Central"),
                "the label survives a pan frame: {texts:?}"
            );
        }
        app.set_zoom_level(18.5);
        let zoomed = frame(&mut app);
        assert!(
            zoomed.iter().any(|text| text == "Cafe Central"),
            "the label survives a zoom frame: {zoomed:?}"
        );
        // Heavy frames: the adaptive controller steps down, but the first step
        // must not take the labels.
        let policy = app.shell.performance.policy();
        for _ in 0..30 {
            app.perf.sample(40.0, &policy);
        }
        assert_eq!(app.perf.level(), crate::adaptive::Level::Simplified);
        app.map.set_adaptive_level(app.perf.level());
        let slow = frame(&mut app);
        assert!(
            slow.iter().any(|text| text == "Cafe Central"),
            "a slow frame simplifies geometry, not labels: {slow:?}"
        );
        // Another full drop run reaches the bottom of the ladder; labels and
        // ways must still be painted there too.
        for _ in 0..30 {
            app.perf.sample(40.0, &policy);
        }
        assert_eq!(app.perf.level(), crate::adaptive::Level::Coarse);
        app.map.set_adaptive_level(app.perf.level());
        let coarse = frame(&mut app);
        assert!(
            coarse.iter().any(|text| text == "Cafe Central"),
            "the lowest adaptive level keeps labels: {coarse:?}"
        );
    }
}
