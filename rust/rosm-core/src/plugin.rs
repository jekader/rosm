//! Extension points: built-in trait modules now, WASM guests behind the same
//! trait (ADR-017, ADR-031, ADR-032).
//!
//! A plugin can add validator findings, map overlays and map modes. The GUI
//! paints the overlays after the normal data layers. A map mode gets pointer
//! events and returns edit ops the host applies to the active data layer as
//! one undoable command, so a plugin never holds the editor itself. A built-in
//! plugin is a plain Rust value registered in [`Registry`] at compile time.
//! With the `wasm` feature, [`wasm::WasmPlugin`] loads a WebAssembly module
//! from disk and implements the same trait, so the registry, Preferences list
//! and hooks are shared.
//!
//! The trait lives in `rosm-core` because both halves of the app use it: the
//! core runs a plugin's validator checks over [`DataSet`], and the GUI turns
//! its [`MapOverlay`] values into screen shapes and its map modes into toolbar
//! toggles. The findings and overlays are read-only; edit access exists only
//! through the map-mode op allow-list.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::editor::Primitive;
use crate::model::{Bounds, DataSet, Tags};
use crate::validation::ValidationError;

mod builtin;
pub mod trust;

#[cfg(feature = "wasm")]
pub mod wasm;

/// The validator test name added by the built-in FIXME checker.
pub use builtin::FIXME_TEST;

/// One thing a plugin wants drawn on the map, in geographic coordinates.
///
/// Sizes are in screen points, so an overlay stays legible at every zoom. The
/// GUI projects the coordinates with the active viewport and draws the shape;
/// the core never needs a window to produce these.
#[derive(Clone, Debug, PartialEq)]
pub enum MapOverlay {
    /// A filled disc centred on a node position.
    Marker {
        lat: f64,
        lon: f64,
        radius: f32,
        /// Straight RGBA; the GUI keeps the alpha.
        color: [u8; 4],
    },
    /// A polyline between geographic points.
    Line {
        points: Vec<(f64, f64)>,
        width: f32,
        color: [u8; 4],
    },
    /// A straight arrow whose head is drawn at `to` in screen space.
    Arrow {
        from: (f64, f64),
        to: (f64, f64),
        width: f32,
        color: [u8; 4],
    },
    /// A one-line label drawn above a geographic point.
    ///
    /// The guest API caps the text at [`TEXT_OVERLAY_MAX_CHARS`] characters and
    /// the GUI keeps it on screen only while the point is visible. This is the
    /// first overlay kind that carries text, so a guest can describe a
    /// selection or a viewport condition next to the data.
    Text {
        lat: f64,
        lon: f64,
        text: String,
        /// Font size in screen points.
        size: f32,
        color: [u8; 4],
    },
}

/// Longest label accepted from a guest overlay, in characters.
pub const TEXT_OVERLAY_MAX_CHARS: usize = 160;

/// One command a plugin offers in the GUI's Plugins menu.
///
/// A WASM guest exports a `commands` function returning these as JSON; the
/// host validates and caps them before the menu shows them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginCommand {
    pub id: String,
    pub title: String,
    /// Optional key gesture hint such as `Ctrl+Alt+H`. The GUI shows it as a
    /// label; it does not register a global shortcut for a guest.
    pub shortcut: Option<String>,
}

/// One host action a plugin command asked for.
///
/// The guest returns JSON; the host maps only these variants and rejects an
/// unknown action, so a guest can never do more than the allow-list below.
#[derive(Clone, Debug, PartialEq)]
pub enum PluginAction {
    /// Frame the map on a geographic box.
    ZoomToBounds(Bounds),
    /// Replace the selection with these primitives.
    Select(Vec<Primitive>),
    /// Show a short message in a dialog.
    Message(String),
    /// Put a short note in the status bar.
    Status(String),
}

/// Most edit ops one map-mode event may return (ADR-032).
pub const MAX_MAP_MODE_OPS: usize = 4096;
/// Most node entries one `add_way` op may carry.
pub const MAX_MAP_MODE_WAY_NODES: usize = 2000;
/// Most refs one map-mode event may declare with `as` (ABI v2.2/v2.4).
///
/// `insert_node`, `add_node` and `add_way` share one ref namespace, so this
/// bounds them together.
pub const MAX_MAP_MODE_REFS: usize = 32;
/// Longest ref name, in bytes.
pub const MAX_MAP_MODE_REF_BYTES: usize = 64;
/// Most `add_member`, `remove_member` and `delete` ops one map-mode event may
/// carry (ABI v2.4).
pub const MAX_MAP_MODE_MEMBERSHIP_OPS: usize = 64;
/// Longest relation member role an `add_member`/`remove_member` op may use, in
/// bytes (ABI v2.4).
pub const MAX_MAP_MODE_ROLE_BYTES: usize = 255;
/// Most address nodes one map-mode event carries (ABI v2.4).
///
/// Only nodes with `addr:housenumber`, in the current view, are sent; the
/// Buildings tools merge option needs them to describe the address of a new
/// building.
pub const MAX_ADDRESS_NODES: usize = 500;
/// Most parent relation memberships one address node carries (ABI v2.4).
pub const MAX_ADDRESS_NODE_PARENTS: usize = 16;
/// How far an `insert_node` point may be from the way segment it names, in
/// metres. The host inserts the node at the closest point on that segment.
pub const MAP_MODE_INSERT_TOLERANCE_METERS: f64 = 5.0;
/// Most polylines one map-mode preview may carry (ABI v2.2).
pub const MAX_PREVIEW_POLYLINES: usize = 64;
/// Most coordinates across all polylines of one preview.
pub const MAX_PREVIEW_COORDINATES: usize = 4096;
/// Most corner nodes one preview may draw.
pub const MAX_PREVIEW_NODES: usize = 256;
/// Longest tag key or value a guest edit op may set, in bytes.
pub const MAX_PLUGIN_TAG_BYTES: usize = 255;
/// Most tags one guest edit op may set.
pub const MAX_PLUGIN_TAGS: usize = 255;
/// Most map modes one plugin may offer.
pub const MAX_MAP_MODES: usize = 32;
/// Longest map-mode status line, in characters.
pub const MAX_MAP_MODE_STATUS_CHARS: usize = 1024;
/// Most node entries in the `selection_geometry` field of a map-mode event.
///
/// A selected way contributes one entry per node, so the cap bounds the whole
/// event payload; the host sends the first entries and sets `truncated`.
pub const MAX_MAP_MODE_SELECTION_NODES: usize = 5000;
/// Longest `message` op text, in characters.
pub const MAX_MAP_MODE_MESSAGE_CHARS: usize = 2048;
/// Icons a map mode may name. The GUI maps each to an inlined JOSM icon;
/// anything else is a plugin problem, never a panic.
pub const MAP_MODE_ICONS: &[&str] = &["buildings"];
/// Cursors a map mode may name; unknown values fall back to `crosshair`.
pub const MAP_MODE_CURSORS: &[&str] = &[
    "crosshair",
    "default",
    "grab",
    "grabbing",
    "move",
    "pointer",
];

/// One map mode a plugin offers (ADR-032).
///
/// The GUI shows a toolbar toggle per mode, binds `shortcut` and keeps the
/// mode active until the user toggles it off or presses Escape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapMode {
    pub id: String,
    pub name: String,
    /// A name from [`MAP_MODE_ICONS`].
    pub icon: String,
    /// Optional key gesture such as `B` or `Ctrl+B`.
    pub shortcut: Option<String>,
    /// A name from [`MAP_MODE_CURSORS`].
    pub cursor: String,
}

/// Keyboard modifiers carried by a map-mode event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

impl Modifiers {
    pub fn new(shift: bool, ctrl: bool, alt: bool) -> Self {
        Self { shift, ctrl, alt }
    }
}

/// What a map-mode event is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MapModeEventKind {
    #[default]
    Press,
    Drag,
    Release,
    Move,
    DoubleClick,
    Escape,
    /// A key press while the mode is active (ABI v2.3).
    Key,
}

impl MapModeEventKind {
    /// The lower-case name the guest JSON uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Press => "press",
            Self::Drag => "drag",
            Self::Release => "release",
            Self::Move => "move",
            Self::DoubleClick => "doubleclick",
            Self::Escape => "escape",
            Self::Key => "key",
        }
    }
}

/// What the host's own hit test found under the pointer (ABI v2.2).
///
/// The host computes this with the same picking priority as the select tool,
/// so a guest never has to guess whether a click landed on a node or a way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HoverTarget {
    Node {
        id: i64,
        lat: f64,
        lon: f64,
    },
    Way {
        id: i64,
        /// Lower index of the way segment under the pointer.
        segment: usize,
        /// The pointer projected onto that segment.
        lat: f64,
        lon: f64,
    },
}

/// One pointer or key event handed to an active map mode.
///
/// The host adds the document counts and the selection ids to the guest JSON;
/// `position` is the geographic point under the pointer, when the event has
/// one (an Escape has none; a key event repeats the last pointer position).
/// `hover` is the host's hit test at that point. `key` is set only for a
/// [`MapModeEventKind::Key`] event: the lower-case key name (`"z"`, `"escape"`,
/// `"backspace"`, `"enter"`) and whether the press repeated.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapModeEvent {
    pub mode: String,
    pub kind: MapModeEventKind,
    /// Pointer position in screen points relative to the map canvas.
    pub screen: (f32, f32),
    /// Geographic position under the pointer: `(lat, lon)`.
    pub position: Option<(f64, f64)>,
    /// The node or way segment under the pointer, if any.
    pub hover: Option<HoverTarget>,
    /// Pointer button bitmask: 1 primary, 2 secondary, 4 middle.
    pub buttons: u8,
    pub modifiers: Modifiers,
    /// Map canvas size in screen points.
    pub size: (f32, f32),
    /// The key name of a key event (ABI v2.3), `None` for pointer events.
    pub key: Option<String>,
    /// Whether a key event is an auto-repeat (ABI v2.3).
    pub repeat: bool,
}

/// A circle a map-mode preview may draw (ABI v2.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PreviewCircle {
    pub center: (f64, f64),
    pub radius_m: f64,
}

/// A temporary drawing a map mode shows while a gesture is in progress.
///
/// The host paints it in the mode's accent colour as a dashed overlay above
/// the map data and below the cursor. It is never an edit and never enters the
/// undo history; an absent or empty preview clears it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapModePreview {
    pub polylines: Vec<Vec<(f64, f64)>>,
    pub nodes: Vec<(f64, f64)>,
    pub circle: Option<PreviewCircle>,
}

impl MapModePreview {
    /// Whether the preview draws nothing.
    pub fn is_empty(&self) -> bool {
        self.polylines.iter().all(Vec::is_empty) && self.nodes.is_empty() && self.circle.is_none()
    }
}

/// One node entry of an `add_way` op: an existing id, a new position or a
/// node an earlier `insert_node` op of the same event created.
#[derive(Clone, Debug, PartialEq)]
pub enum MapModeWayNode {
    Id(i64),
    New { lat: f64, lon: f64 },
    /// Resolves to the node an `insert_node` op named with `as` (ABI v2.2).
    Ref(String),
}

/// A primitive id in a membership or delete op (ABI v2.4).
///
/// A number names an existing primitive; a ref names a node or way an earlier
/// `insert_node`, `add_node` or `add_way` of the same event declared with `as`.
/// `as` refs share one namespace and are limited to
/// [`MAX_MAP_MODE_REFS`] per event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MapModeId {
    Id(i64),
    Ref(String),
}

/// One edit a map mode asked the host to perform.
///
/// The host validates every op before touching the document and applies the
/// whole list as one undoable command (ADR-032).
#[derive(Clone, Debug, PartialEq)]
pub enum MapModeOp {
    AddNode {
        lat: f64,
        lon: f64,
        tags: Tags,
        /// ABI v2.4: a ref name for a later op of this event.
        as_ref: Option<String>,
    },
    AddWay {
        nodes: Vec<MapModeWayNode>,
        tags: Tags,
        /// Select the created way (ABI v2.1), so a guest can auto-select a
        /// building whose host-assigned id it cannot know in advance.
        select: bool,
        /// ABI v2.4: a ref name for a later op of this event.
        as_ref: Option<String>,
    },
    /// Inserts a node into a way's segment and optionally names it for later
    /// ops of the same event (ABI v2.2).
    InsertNode {
        way: i64,
        lat: f64,
        lon: f64,
        /// The ref name, used by a later `MapModeWayNode::Ref`.
        as_ref: Option<String>,
    },
    SetTags {
        primitive: Primitive,
        tags: Tags,
    },
    /// Adds one member to a relation (ABI v2.4).
    AddMember {
        relation: i64,
        /// `node`, `way` or `relation`; it must match a ref's primitive.
        kind: String,
        id: MapModeId,
        role: String,
    },
    /// Removes one existing membership from a relation (ABI v2.4).
    RemoveMember {
        relation: i64,
        kind: String,
        id: MapModeId,
        role: String,
    },
    /// Deletes one primitive (ABI v2.4), refused while a live way or
    /// relation still references it.
    Delete { kind: String, id: MapModeId },
    Select {
        primitive: Primitive,
    },
    ClearSelection,
    Message {
        text: String,
    },
}

/// The guest's answer to one map-mode event.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapModeResult {
    pub ops: Vec<MapModeOp>,
    /// Short line for the status bar, if the guest set one.
    pub status: Option<String>,
    /// Whether the mode handled the event and the normal tool must not see it.
    pub consumed: bool,
    /// Temporary overlay to paint, or `None` to clear the previous one.
    pub preview: Option<MapModePreview>,
    /// Rotation of the mode's cursor sprite in degrees clockwise from screen
    /// up (ABI v2.3), or `None` for no rotation.
    pub cursor_angle: Option<f32>,
}

/// Whether `lat`/`lon` are finite WGS84 coordinates.
pub fn valid_wgs84(lat: f64, lon: f64) -> bool {
    lat.is_finite()
        && lon.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lon)
}

/// Checks the tag limits a guest edit op must respect.
///
/// A key must be non-empty and, like every key and value, at most
/// [`MAX_PLUGIN_TAG_BYTES`] bytes with no control characters. This is the same
/// rule the host applies while parsing the guest JSON, repeated here so a
/// caller of the editor API cannot bypass it.
pub fn validate_guest_tags(tags: &Tags) -> Result<(), String> {
    if tags.len() > MAX_PLUGIN_TAGS {
        return Err(format!(
            "{} tags, over the {MAX_PLUGIN_TAGS} tag limit",
            tags.len()
        ));
    }
    for (key, value) in tags.iter() {
        if key.is_empty() {
            return Err("a tag key must not be empty".to_owned());
        }
        for (what, text) in [("key", key), ("value", value)] {
            if text.len() > MAX_PLUGIN_TAG_BYTES {
                return Err(format!(
                    "a tag {what} is {} bytes, over the {MAX_PLUGIN_TAG_BYTES} byte limit",
                    text.len()
                ));
            }
            if text.chars().any(char::is_control) {
                return Err(format!("a tag {what} contains a control character"));
            }
        }
    }
    Ok(())
}

/// One line from a plugin's `env.log` call, kept in the per-plugin ring buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginLogLine {
    pub plugin_id: String,
    /// `debug`, `info`, `warn` or `error`.
    pub level: String,
    pub message: String,
    /// Milliseconds since the Unix epoch, formatted by the GUI.
    pub timestamp_millis: u64,
}

/// The data layer a plugin hook or command runs against.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveLayer {
    pub name: String,
    /// The layer's downloaded extent, when it is known.
    pub extent: Option<Bounds>,
}

/// One selected primitive and its tags, handed to plugin hooks.
///
/// A guest sees the same values in the input JSON (`selection`); a built-in
/// plugin can read them without re-parsing anything.
#[derive(Clone, Debug, PartialEq)]
pub struct SelectedPrimitive {
    pub primitive: Primitive,
    pub tags: Tags,
}

/// Everything a hook may look at besides the document.
///
/// The data set is always present. `selection` lists the current selection
/// with its tags (in click order) and `viewport` is the geographic bounding box
/// of the map canvas, when the GUI has drawn one. Neither value is required,
/// so a headless caller can pass [`PluginContext::new`].
#[derive(Clone, Debug)]
pub struct PluginContext<'a> {
    pub data: &'a DataSet,
    pub selection: Vec<SelectedPrimitive>,
    pub viewport: Option<Bounds>,
    /// The active data layer's name and extent, when the GUI has one.
    pub active_layer: Option<ActiveLayer>,
}

impl<'a> PluginContext<'a> {
    /// A context with no selection and no viewport.
    pub fn new(data: &'a DataSet) -> Self {
        Self {
            data,
            selection: Vec::new(),
            viewport: None,
            active_layer: None,
        }
    }
}

/// The interface every plugin implements, built-in or WASM.
///
/// Keep implementations small and stateless: the registry owns the plugin
/// values, and the hooks receive the current data set by reference.
pub trait Plugin {
    /// Stable identifier written to the configuration file.
    ///
    /// A borrowed `&str` (rather than `&'static str`) lets a WASM plugin keep
    /// its id in a heap string read from guest memory (ADR-031).
    fn id(&self) -> &str;
    /// Name shown in Preferences → Plugins.
    fn name(&self) -> &str;
    /// One sentence shown under the name in Preferences → Plugins.
    fn description(&self) -> &str;
    /// Whether a fresh configuration starts with this plugin enabled.
    fn default_enabled(&self) -> bool {
        false
    }
    /// Where a loaded plugin came from, when it is not compiled in.
    ///
    /// The GUI uses this to warn about a guest loaded from outside the user
    /// plugin directory. Built-in plugins have no source path.
    fn source_path(&self) -> Option<&Path> {
        None
    }
    /// SHA-256 of the module bytes, for a plugin loaded from disk.
    fn content_hash(&self) -> Option<&str> {
        None
    }
    /// Whether this plugin may run. Built-in plugins always may; a disk module
    /// outside the user plugin directory only may when its hash is trusted.
    fn is_trusted(&self) -> bool {
        true
    }
    /// Why an untrusted plugin is disabled, shown in Preferences.
    fn trust_reason(&self) -> Option<&str> {
        None
    }
    /// Extra validator findings, using the same type as the built-in checks.
    fn validate(&self, _data: &DataSet) -> Vec<ValidationError> {
        Vec::new()
    }
    /// Validator findings with the full hook context (selection, viewport).
    ///
    /// The default ignores the extra context so existing plugins keep working;
    /// the WASM host overrides it to add the values to the guest JSON.
    fn validate_with(&self, context: &PluginContext<'_>) -> Vec<ValidationError> {
        self.validate(context.data)
    }
    /// Extra map paint layers, drawn after the OSM data and the grid.
    fn map_overlays(&self, _data: &DataSet) -> Vec<MapOverlay> {
        Vec::new()
    }
    /// Map overlays with the full hook context, including the viewport.
    fn map_overlays_with(&self, context: &PluginContext<'_>) -> Vec<MapOverlay> {
        self.map_overlays(context.data)
    }
    /// Commands this plugin offers in the Plugins menu.
    fn commands(&self) -> Vec<PluginCommand> {
        Vec::new()
    }
    /// Runs one command; the returned actions are on the host allow-list.
    fn run_command(&self, _command: &str, _context: &PluginContext<'_>) -> Vec<PluginAction> {
        Vec::new()
    }
    /// Map modes this plugin offers, shown as toolbar toggles (ADR-032).
    ///
    /// A v1 plugin offers none; the WASM host reads them from the guest's
    /// optional `map_modes` export.
    fn map_modes(&self) -> Vec<MapMode> {
        Vec::new()
    }
    /// Runs one pointer event of a map mode the plugin offered.
    ///
    /// The returned ops are applied by the host as one undoable edit on the
    /// active data layer; a plugin never gets the editor itself.
    fn map_mode_event(
        &self,
        _event: &MapModeEvent,
        _context: &PluginContext<'_>,
    ) -> MapModeResult {
        MapModeResult::default()
    }
    /// Drops any half-drawn state a map mode kept between events.
    ///
    /// The GUI calls this when a mode is entered or left, so a guest never
    /// resumes a stale gesture. A stateless plugin ignores it.
    fn reset_map_mode(&self) {}
    /// Problems found while reading the plugin's own metadata (an unknown
    /// map-mode icon, a duplicate shortcut). Shown in Preferences, never
    /// panics.
    fn plugin_problems(&self) -> Vec<String> {
        Vec::new()
    }
    /// Why the host disabled this plugin for the rest of the session, if a
    /// guest trapped, looped or returned garbage.
    fn disabled_reason(&self) -> Option<String> {
        None
    }
    /// The plugin's persisted setting map, for the `[plugins.settings.<id>]`
    /// config table. Only the guest itself can read or write the values.
    fn plugin_settings(&self) -> BTreeMap<String, String> {
        BTreeMap::new()
    }
    /// Restores saved settings into the plugin's private store.
    fn restore_plugin_settings(&self, _settings: &BTreeMap<String, String>) {}
    /// Writes one setting into the plugin's private store, as the settings UI
    /// does. Returns `false` when the plugin has no store or the host caps
    /// reject the key or value.
    fn set_plugin_setting(&self, _key: &str, _value: &str) -> bool {
        false
    }
    /// Drains the plugin's log ring buffer.
    fn take_log(&self) -> Vec<PluginLogLine> {
        Vec::new()
    }
}

/// The plugin registry.
///
/// Two sets are kept on purpose:
///
/// - `preferences` is what the user chose and what the configuration file
///   stores. Toggling a checkbox in Preferences changes this set immediately.
/// - `active` is what this process started: a plugin is instantiated once at
///   startup, so a preference change applies at the next start, like JOSM's
///   plugin activation.
#[derive(Default)]
pub struct Registry {
    plugins: Vec<Box<dyn Plugin>>,
    preferences: BTreeMap<String, bool>,
    active: BTreeSet<String>,
    revision: u64,
}

impl Registry {
    /// Registers `plugins`, starting those whose `default_enabled` is true.
    pub fn new(plugins: Vec<Box<dyn Plugin>>) -> Self {
        let mut preferences = BTreeMap::new();
        for plugin in &plugins {
            preferences.insert(plugin.id().to_owned(), plugin.default_enabled());
        }
        let active = preferences
            .iter()
            .filter(|(id, enabled)| **enabled && plugin_is_trusted(&plugins, id))
            .map(|(id, _)| id.clone())
            .collect();
        Self {
            plugins,
            preferences,
            active,
            revision: 1,
        }
    }

    /// The plugins that ship with ROSM, registered and started from their
    /// defaults (all off until Preferences → Plugins enables them).
    pub fn with_builtins() -> Self {
        Self::new(builtin::all())
    }

    /// The built-ins plus already-loaded third-party plugins, such as the WASM
    /// modules the GUI scans at startup (ADR-031).
    pub fn with_builtins_and(mut extra: Vec<Box<dyn Plugin>>) -> Self {
        let mut plugins = builtin::all();
        plugins.append(&mut extra);
        Self::new(plugins)
    }

    /// Every registered plugin, in registration order.
    pub fn all(&self) -> impl Iterator<Item = &dyn Plugin> + '_ {
        self.plugins.iter().map(|plugin| plugin.as_ref())
    }

    /// The registered plugin with `id`.
    pub fn plugin(&self, id: &str) -> Option<&dyn Plugin> {
        self.plugins
            .iter()
            .map(|plugin| plugin.as_ref())
            .find(|plugin| plugin.id() == id)
    }

    /// The plugins instantiated for this process. An untrusted module is never
    /// active, whatever the saved preference says.
    pub fn enabled(&self) -> impl Iterator<Item = &dyn Plugin> + '_ {
        self.all()
            .filter(|plugin| self.active.contains(plugin.id()) && plugin.is_trusted())
    }

    /// The checkbox state shown in Preferences, or `None` for an unknown id.
    pub fn preference(&self, id: &str) -> Option<bool> {
        self.preferences.get(id).copied()
    }

    /// Records the user's choice without starting or stopping the plugin.
    /// Returns `false` when no plugin has that id.
    pub fn set_preference(&mut self, id: &str, enabled: bool) -> bool {
        match self.preferences.get_mut(id) {
            Some(slot) => {
                *slot = enabled;
                true
            }
            None => false,
        }
    }

    /// Whether the plugin is running in this process.
    pub fn is_active(&self, id: &str) -> bool {
        self.active.contains(id)
    }

    /// Every stored preference, for the `[plugins]` config table.
    pub fn preferences(&self) -> BTreeMap<String, bool> {
        self.preferences.clone()
    }

    /// Starts the plugins the stored preferences enable. Called once at
    /// startup, after the configuration file has been read. Untrusted modules
    /// are skipped even when the config enables them.
    pub fn apply_preferences(&mut self) {
        self.active = self
            .preferences
            .iter()
            .filter(|(id, enabled)| **enabled && self.plugin(id).is_some_and(Plugin::is_trusted))
            .map(|(id, _)| id.clone())
            .collect();
        self.revision += 1;
    }

    /// Merges a saved `[plugins]` table into the preferences and applies it.
    /// Unknown ids are ignored so a config from a newer build still loads. An
    /// untrusted module is forced off, so its checkbox cannot claim it runs.
    pub fn apply_saved(&mut self, saved: &BTreeMap<String, bool>) {
        for (id, enabled) in saved {
            let trusted = self.plugin(id).is_some_and(Plugin::is_trusted);
            if let Some(slot) = self.preferences.get_mut(id) {
                *slot = *enabled && trusted;
            }
        }
        self.apply_preferences();
    }

    /// Changes whenever the active set changes, so the GUI can cache overlays.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Runs every active plugin's validator hook.
    pub fn validate(&self, data: &DataSet) -> Vec<ValidationError> {
        self.validate_with(&PluginContext::new(data))
    }

    /// Runs every active plugin's validator hook with the full context.
    pub fn validate_with(&self, context: &PluginContext<'_>) -> Vec<ValidationError> {
        self.enabled()
            .flat_map(|plugin| plugin.validate_with(context))
            .collect()
    }

    /// Collects every active plugin's map overlays.
    pub fn map_overlays(&self, data: &DataSet) -> Vec<MapOverlay> {
        self.map_overlays_with(&PluginContext::new(data))
    }

    /// Collects every active plugin's map overlays with the full context,
    /// including the selection and the current viewport.
    pub fn map_overlays_with(&self, context: &PluginContext<'_>) -> Vec<MapOverlay> {
        self.enabled()
            .flat_map(|plugin| plugin.map_overlays_with(context))
            .collect()
    }

    /// Every command of every running plugin, tagged with its plugin id.
    pub fn commands(&self) -> Vec<(String, PluginCommand)> {
        self.enabled()
            .flat_map(|plugin| {
                let id = plugin.id().to_owned();
                plugin
                    .commands()
                    .into_iter()
                    .map(move |command| (id.clone(), command))
            })
            .collect()
    }

    /// Runs `command` on the running plugin `plugin_id` and returns the
    /// allow-listed host actions. Unknown ids or commands yield nothing.
    pub fn run_command(
        &self,
        plugin_id: &str,
        command: &str,
        context: &PluginContext<'_>,
    ) -> Vec<PluginAction> {
        self.enabled()
            .find(|plugin| plugin.id() == plugin_id)
            .map(|plugin| plugin.run_command(command, context))
            .unwrap_or_default()
    }

    /// Every map mode of every running plugin, tagged with its plugin id.
    pub fn map_modes(&self) -> Vec<(String, MapMode)> {
        self.enabled()
            .flat_map(|plugin| {
                let id = plugin.id().to_owned();
                plugin
                    .map_modes()
                    .into_iter()
                    .map(move |mode| (id.clone(), mode))
            })
            .collect()
    }

    /// Runs one map-mode event on the running plugin `plugin_id`.
    ///
    /// Returns `None` when the plugin is not running or does not offer the
    /// mode, so the caller can keep the mode as a problem instead of silently
    /// dropping the event.
    pub fn run_map_mode(
        &self,
        plugin_id: &str,
        mode: &str,
        event: &MapModeEvent,
        context: &PluginContext<'_>,
    ) -> Option<MapModeResult> {
        let plugin = self
            .enabled()
            .find(|plugin| plugin.id() == plugin_id)?;
        if !plugin.map_modes().iter().any(|offer| offer.id == mode) {
            return None;
        }
        Some(plugin.map_mode_event(event, context))
    }

    /// Drops every running plugin's half-drawn map-mode state.
    pub fn reset_map_modes(&self) {
        for plugin in self.enabled() {
            plugin.reset_map_mode();
        }
    }

    /// Problems reported by running plugins, keyed by plugin id.
    pub fn plugin_problems(&self) -> Vec<(String, String)> {
        self.enabled()
            .flat_map(|plugin| {
                let id = plugin.id().to_owned();
                plugin
                    .plugin_problems()
                    .into_iter()
                    .map(move |problem| (id.clone(), problem))
            })
            .collect()
    }

    /// Plugins the host disabled this session, keyed by plugin id.
    pub fn disabled_plugins(&self) -> Vec<(String, String)> {
        self.all()
            .filter_map(|plugin| {
                plugin
                    .disabled_reason()
                    .map(|reason| (plugin.id().to_owned(), reason))
            })
            .collect()
    }

    /// Every plugin's settings, keyed by plugin id, for the config file.
    pub fn plugin_settings(&self) -> BTreeMap<String, BTreeMap<String, String>> {
        self.all()
            .map(|plugin| (plugin.id().to_owned(), plugin.plugin_settings()))
            .filter(|(_, settings)| !settings.is_empty())
            .collect()
    }

    /// Writes one setting into the registered plugin `plugin_id`'s store.
    ///
    /// Works while the plugin is disabled too: the settings UI edits the
    /// options of a plugin the user is about to enable. Returns `false` for an
    /// unknown plugin or a key/value beyond the host caps.
    pub fn set_plugin_setting(&self, plugin_id: &str, key: &str, value: &str) -> bool {
        self.plugin(plugin_id)
            .is_some_and(|plugin| plugin.set_plugin_setting(key, value))
    }

    /// Restores `[plugins.settings.*]` into the matching plugins. An id that
    /// is no longer loaded is ignored, and a value beyond the host caps is
    /// dropped by the plugin store itself.
    pub fn restore_plugin_settings(&self, saved: &BTreeMap<String, BTreeMap<String, String>>) {
        for plugin in self.all() {
            if let Some(settings) = saved.get(plugin.id()) {
                plugin.restore_plugin_settings(settings);
            }
        }
    }

    /// Drains every plugin's log ring buffer, newest last.
    pub fn take_log(&self) -> Vec<PluginLogLine> {
        self.all().flat_map(|plugin| plugin.take_log()).collect()
    }
}

/// Whether the registered plugin `id` may run.
fn plugin_is_trusted(plugins: &[Box<dyn Plugin>], id: &str) -> bool {
    plugins
        .iter()
        .find(|plugin| plugin.id() == id)
        .is_some_and(|plugin| plugin.is_trusted())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Node, Tags};
    use crate::validation::{Primitive, Severity};

    struct Bare;

    impl Plugin for Bare {
        fn id(&self) -> &'static str {
            "bare"
        }

        fn name(&self) -> &'static str {
            "Bare"
        }

        fn description(&self) -> &'static str {
            "No hooks"
        }
    }

    struct DemoPlugin;

    impl Plugin for DemoPlugin {
        fn id(&self) -> &'static str {
            "demo"
        }

        fn name(&self) -> &'static str {
            "Demo"
        }

        fn description(&self) -> &'static str {
            "A test plugin"
        }

        fn default_enabled(&self) -> bool {
            true
        }

        fn validate(&self, data: &DataSet) -> Vec<ValidationError> {
            data.node_ids()
                .map(|id| ValidationError {
                    test: "Demo test",
                    message: format!("node {id}"),
                    description: None,
                    severity: Severity::Warning,
                    primitives: vec![Primitive::Node(id)],
                    fixes: Vec::new(),
                })
                .collect()
        }

        fn map_overlays(&self, data: &DataSet) -> Vec<MapOverlay> {
            data.nodes
                .values()
                .map(|node| MapOverlay::Marker {
                    lat: node.lat,
                    lon: node.lon,
                    radius: 5.0,
                    color: [255, 0, 0, 255],
                })
                .collect()
        }
    }

    #[test]
    fn default_hooks_are_empty_and_plugins_are_object_safe() {
        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 52.0, 13.0));
        let plugins: Vec<Box<dyn Plugin>> = vec![Box::new(Bare), Box::new(DemoPlugin)];
        assert!(!plugins[0].default_enabled());
        assert!(plugins[0].validate(&data).is_empty());
        assert!(plugins[0].map_overlays(&data).is_empty());
        assert!(plugins[1].default_enabled());
        assert_eq!(plugins[1].validate(&data).len(), 1);
        assert_eq!(plugins[1].map_overlays(&data).len(), 1);
    }

    #[test]
    fn hooks_receive_the_current_data_set() {
        let plugin = DemoPlugin;
        let mut data = DataSet::default();
        data.insert_node(Node {
            tags: {
                let mut tags = Tags::new();
                tags.put("fixme", "survey");
                tags
            },
            ..Node::new(7, 52.5, 13.4)
        });
        let errors = plugin.validate(&data);
        assert_eq!(errors[0].test, "Demo test");
        assert_eq!(errors[0].primitives, vec![Primitive::Node(7)]);
        assert_eq!(errors[0].severity, Severity::Warning);
        assert_eq!(
            plugin.map_overlays(&data),
            vec![MapOverlay::Marker {
                lat: 52.5,
                lon: 13.4,
                radius: 5.0,
                color: [255, 0, 0, 255],
            }]
        );
    }

    struct Loaded;

    impl Plugin for Loaded {
        fn id(&self) -> &str {
            "loaded"
        }

        fn name(&self) -> &str {
            "Loaded"
        }

        fn description(&self) -> &str {
            "A third-party module"
        }
    }

    struct Untrusted;

    impl Plugin for Untrusted {
        fn id(&self) -> &str {
            "untrusted"
        }

        fn name(&self) -> &str {
            "Untrusted"
        }

        fn description(&self) -> &str {
            "A module outside the user plugin directory"
        }

        fn default_enabled(&self) -> bool {
            true
        }

        fn is_trusted(&self) -> bool {
            false
        }

        fn trust_reason(&self) -> Option<&str> {
            Some("not in the trusted allow-list")
        }
    }

    #[test]
    fn untrusted_plugins_stay_disabled_even_when_the_config_enables_them() {
        let mut registry = Registry::new(vec![Box::new(DemoPlugin), Box::new(Untrusted)]);
        assert!(!registry.is_active("untrusted"), "default on, but untrusted");
        assert!(registry.is_active("demo"));

        // A checkbox attempt is stored but cannot start the module ...
        assert!(registry.set_preference("untrusted", true));
        registry.apply_preferences();
        assert!(!registry.is_active("untrusted"));
        assert!(!registry.enabled().any(|plugin| plugin.id() == "untrusted"));
        assert_eq!(
            registry.plugin("untrusted").unwrap().trust_reason(),
            Some("not in the trusted allow-list")
        );

        // ... and a saved config that enables it is forced off.
        let saved = BTreeMap::from([("untrusted".to_owned(), true)]);
        registry.apply_saved(&saved);
        assert_eq!(registry.preference("untrusted"), Some(false));
        assert!(!registry.is_active("untrusted"));
    }

    #[test]
    fn context_hooks_default_to_the_data_set() {
        let plugin = DemoPlugin;
        let data = DataSet::default();
        let context = PluginContext {
            data: &data,
            selection: Vec::new(),
            viewport: Some(crate::model::Bounds {
                min_lat: 0.0,
                min_lon: 0.0,
                max_lat: 1.0,
                max_lon: 1.0,
            }),
            active_layer: None,
        };
        assert!(plugin.validate_with(&context).is_empty());
        assert!(plugin.map_overlays_with(&context).is_empty());
    }

    #[test]
    fn extra_plugins_join_the_builtins_in_registration_order() {
        let registry = Registry::with_builtins_and(vec![Box::new(Loaded)]);
        let ids: Vec<_> = registry.all().map(|plugin| plugin.id()).collect();
        assert_eq!(ids, vec!["fixme-checker", "oneway-arrows", "loaded"]);
        assert_eq!(registry.preference("loaded"), Some(false));
    }

    #[test]
    fn registry_starts_default_plugins_and_merges_saved_choices() {
        let mut registry = Registry::new(vec![Box::new(DemoPlugin), Box::new(Bare)]);
        assert!(registry.preference("demo").unwrap());
        assert!(!registry.preference("bare").unwrap());
        assert!(registry.is_active("demo"));
        assert!(!registry.is_active("bare"));
        let active: Vec<_> = registry.enabled().map(|plugin| plugin.id()).collect();
        assert_eq!(active, vec!["demo"]);

        let mut saved = BTreeMap::new();
        saved.insert("demo".to_owned(), false);
        saved.insert("bare".to_owned(), true);
        saved.insert("from-a-newer-build".to_owned(), true);
        registry.apply_saved(&saved);
        assert!(!registry.is_active("demo"));
        assert!(registry.is_active("bare"));
        assert_eq!(
            registry.preferences(),
            BTreeMap::from([("bare".to_owned(), true), ("demo".to_owned(), false),])
        );
        assert_eq!(registry.preference("from-a-newer-build"), None);
    }

    #[test]
    fn preference_changes_wait_for_the_next_apply() {
        let mut registry = Registry::new(vec![Box::new(Bare)]);
        assert!(!registry.is_active("bare"));
        assert!(registry.set_preference("bare", true));
        assert!(registry.preference("bare").unwrap());
        assert!(!registry.is_active("bare"), "still off for this process");
        registry.apply_preferences();
        assert!(registry.is_active("bare"));
        assert!(registry.enabled().any(|plugin| plugin.id() == "bare"));
        assert!(!registry.set_preference("missing", true));
    }

    #[test]
    fn hooks_run_only_for_active_plugins() {
        let data = DataSet::default();
        let mut registry = Registry::new(vec![Box::new(DemoPlugin), Box::new(Bare)]);
        assert!(registry.map_overlays(&data).is_empty());
        assert!(registry.validate(&data).is_empty());
        registry.set_preference("demo", false);
        registry.apply_preferences();
        assert!(registry.map_overlays(&data).is_empty());
        assert!(registry.validate(&data).is_empty());
        registry.set_preference("demo", true);
        registry.apply_preferences();
        assert!(registry.map_overlays(&data).is_empty(), "no nodes yet");
        let mut data = DataSet::default();
        data.insert_node(Node::new(3, 1.0, 2.0));
        assert_eq!(registry.map_overlays(&data).len(), 1);
        assert_eq!(registry.validate(&data).len(), 1);
    }
}
