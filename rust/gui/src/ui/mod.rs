//! The application shell: theme, menus, toolbar, docks, status bar and canvas.
//!
//! The modules here are free functions over [`crate::app::RosmApp`] so that the
//! shell state ([`Shell`]) and the OSM data can be borrowed together without a
//! giant `impl` block. Everything that is not a widget is pure and unit-tested.

pub mod canvas;
pub mod cheatsheet;
pub mod cjk;
pub mod context_menu;
pub mod docks;
pub mod drop_target;
pub mod filters;
pub mod gpx;
pub mod gpx_export;
pub mod help;
pub mod history;
pub mod icons;
pub mod imagery;
pub mod inspect;
pub mod layers;
pub mod media;
pub mod menu;
pub mod menu_layout;
pub mod minimap;
pub mod navigation;
pub mod palette;
pub mod plugin_log;
pub mod preferences;
pub mod presets;
pub mod recovery;
pub mod relations;
pub mod remote;
pub mod restart;
pub mod rtl;
pub mod selection;
pub mod services;
pub mod session;
pub mod shortcuts;
pub mod status;
pub mod theme;
pub mod styles;
pub mod toolbar;
pub mod tool_strip;
pub mod users;
pub mod validator;
pub mod windows;

use std::path::PathBuf;

use crate::osm::PrimitiveRef;
use crate::relations::RelationEditor;
use crate::ui::shortcuts::ShortcutBindings;
use crate::tools::Selection;

use preferences::PreferencesState;

/// Which theme the shell uses: follow the desktop or pin light/dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeMode {
    /// Follow the operating system's light/dark preference.
    #[default]
    System,
    Dark,
    Light,
}

impl ThemeMode {
    #[cfg(test)]
    pub fn egui(self) -> egui::Theme {
        match self {
            Self::System | Self::Dark => egui::Theme::Dark,
            Self::Light => egui::Theme::Light,
        }
    }

    /// The egui preference to install; `System` follows the desktop setting.
    pub fn preference(self) -> egui::ThemePreference {
        match self {
            Self::System => egui::ThemePreference::System,
            Self::Dark => egui::ThemePreference::Dark,
            Self::Light => egui::ThemePreference::Light,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    /// The stable config value.
    pub fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key.trim().to_ascii_lowercase().as_str() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    #[cfg(test)]
    pub fn toggled(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light | Self::System => Self::Dark,
        }
    }
}

/// The active map tool.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    /// One JOSM-style mode: hover, click-select, drag to move, drag on empty
    /// space for a rubber band, right-drag to pan, middle-click for properties.
    #[default]
    Select,
    /// Click empty space to add a node, click a way or node to continue drawing.
    Add,
    /// JOSM's Improve way accuracy.
    Improve,
    Split,
    Insert,
    Extrude,
    Parallel,
    Zoom,
    Lasso,
    AddNote,
    Delete,
    /// Move the audio play head along the GPX track by clicking or dragging.
    PlayHead,
}

impl Tool {
    /// The order of the vertical tool strip, the four JOSM-style modes first.
    pub const ALL: [Self; 12] = [
        Self::Select,
        Self::Add,
        Self::Improve,
        Self::Split,
        Self::Insert,
        Self::Extrude,
        Self::Parallel,
        Self::Zoom,
        Self::Lasso,
        Self::AddNote,
        Self::Delete,
        Self::PlayHead,
    ];

    pub fn label(self, tr: crate::i18n::Language) -> &'static str {
        tr.t(match self {
            Self::Select => "Select/move",
            Self::Add => "Add",
            Self::Improve => "Improve geometry",
            Self::Split => "Split",
            Self::Insert => "Insert",
            Self::Extrude => "Extrude",
            Self::Parallel => "Parallel",
            Self::Zoom => "Zoom",
            Self::Lasso => "Lasso",
            Self::AddNote => "Note",
            Self::Delete => "Delete",
            Self::PlayHead => "Play head",
        })
    }

    /// The inlined JOSM icon for the tool-strip button.
    pub fn icon(self) -> &'static str {
        match self {
            // The combined select/move/rotate mode uses the move icon.
            Self::Select => "mapmode/move/move",
            Self::Add => "way-select",
            Self::Improve => "mapmode/improvewayaccuracy",
            Self::Split => "mapmode/splitway",
            Self::Insert => "mapmode/node/autonode",
            Self::Extrude => "mapmode/extrude/extrude",
            Self::Parallel => "mapmode/parallel",
            Self::Zoom => "mapmode/zoom",
            Self::Lasso => "cursor/modifier/rope",
            Self::AddNote => "mapmode/addnote",
            Self::Delete => "mapmode/delete",
            Self::PlayHead => "mapmode/playheaddrag",
        }
    }

    /// One short line for the status bar.
    pub fn short_hint(self, tr: crate::i18n::Language) -> &'static str {
        tr.t(match self {
            Self::Select => "Click or drag to select · drag an object to move · right-drag pans",
            Self::Add => "Click to add a node · click a way or node to continue a way",
            Self::Improve => "Drag a node to place it precisely",
            Self::Split => "Click a way or node to split",
            Self::Insert => "Click a segment to insert a node",
            Self::Extrude => "Drag a segment to extrude · Ctrl frees the angle",
            Self::Parallel => "Drag a way sideways to copy it",
            Self::Zoom => "Drag a box to zoom",
            Self::Lasso => "Drag around primitives to select",
            Self::AddNote => "Click to add an OSM note",
            Self::Delete => "Click to delete · Shift deletes a segment",
            Self::PlayHead => "Click or drag on the track to move the play head · Esc restores",
        })
    }

    pub fn hint(self, tr: crate::i18n::Language) -> &'static str {
        tr.t(match self {
            Self::Select => {
                "Hover highlights, drag moves the object, drag empty space selects inside a box, right-drag pans, middle-click shows properties; Shift adds, Ctrl removes, Shift-drag rotates and Alt-drag scales a selection"
            }
            Self::Add => "Click empty space to add a node; click a way to insert a node and branch off it; click a node to continue the way that ends there; Enter finishes, Esc keeps what is drawn",
            Self::Improve => "Drag a way node to place it precisely (snaps to nodes and segments)",
            Self::Split => "Click a way or a node to split the way there",
            Self::Insert => "Click a way segment to insert a node into it",
            Self::Extrude => "Drag a way segment to extrude it into a rectangle at a right angle; Ctrl or Shift frees the angle",
            Self::Parallel => "Drag a way sideways to create a parallel copy",
            Self::Zoom => "Drag a box to zoom into it (View also has Zoom in and Zoom out)",
            Self::Lasso => "Drag around primitives to select them (Shift adds)",
            Self::AddNote => "Click the map to place a new OSM note there",
            Self::Delete => {
                "Click a primitive to delete it; Shift-click a segment, Ctrl-click deletes referrers"
            }
            Self::PlayHead => {
                "Move the audio play head: click or drag on the GPX track, Esc restores the previous position; it follows the playback clock while playing"
            }
        })
    }
}

/// What closing the window should do right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseRequest {
    /// Nothing is dirty: the window may close.
    Close,
    /// Unsaved edits: ask Save / Discard / Cancel first.
    Ask,
}

/// Shell state that is not OSM data and not the map viewport.
/// The optional grid overlay (View → Grid, Display preferences).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridSettings {
    pub visible: bool,
    /// Grid spacing in degrees of latitude/longitude.
    pub spacing_deg: f64,
    pub color: egui::Color32,
    /// A point every grid line is offset from, so the grid is not tied to the
    /// prime meridian/equator.
    pub origin_lat: f64,
    pub origin_lon: f64,
    /// Draw the projected engineering grid instead of the lat/lon grid.
    pub engineering: bool,
    /// Engineering grid spacing in metres.
    pub spacing_m: f64,
    /// Engineering grid rotation in degrees, counter-clockwise.
    pub rotation_deg: f64,
}

impl Default for GridSettings {
    fn default() -> Self {
        Self {
            visible: false,
            spacing_deg: 0.01,
            color: egui::Color32::from_rgba_unmultiplied(160, 190, 230, 90),
            origin_lat: 0.0,
            origin_lon: 0.0,
            engineering: false,
            spacing_m: 100.0,
            rotation_deg: 0.0,
        }
    }
}

impl GridSettings {
    /// Clamps the spacing to a usable range (about 1 m to 10°). A non-finite
    /// value (a torn config line read as NaN) is ignored.
    pub fn set_spacing(&mut self, spacing_deg: f64) {
        if spacing_deg.is_finite() {
            self.spacing_deg = spacing_deg.clamp(1e-5, 10.0);
        }
    }

    /// Clamps the engineering spacing to 1 m .. 1000 km.
    pub fn set_spacing_m(&mut self, spacing_m: f64) {
        if spacing_m.is_finite() {
            self.spacing_m = spacing_m.clamp(1.0, 1_000_000.0);
        }
    }

    /// Stores the rotation normalised into [0, 90) like JOSM's grid action.
    pub fn set_rotation(&mut self, degrees: f64) {
        if degrees.is_finite() {
            let mut angle = degrees % 90.0;
            if angle < 0.0 {
                angle += 90.0;
            }
            self.rotation_deg = if angle >= 90.0 - 1e-9 { 0.0 } else { angle };
        }
    }

    /// The first grid line at or below `min` for one axis. The origin shifts
    /// the whole grid, so the lines no longer have to follow the equator or
    /// the prime meridian.
    pub fn first_line(&self, min: f64, origin: f64) -> f64 {
        let step = self.spacing_deg.clamp(1e-5, 10.0);
        origin + ((min - origin) / step).floor() * step
    }

    /// Whether the spacing/origin values can be drawn at all. A torn config or
    /// a bad restore may hold zero, NaN or infinity; the paint loops must then
    /// draw nothing instead of iterating on a degenerate step.
    pub fn is_renderable(&self) -> bool {
        self.spacing_deg.is_finite()
            && self.spacing_deg > 0.0
            && self.origin_lat.is_finite()
            && self.origin_lon.is_finite()
            && (!self.engineering || (self.spacing_m.is_finite() && self.spacing_m > 0.0))
    }
}

/// The pending delete and the relations that still refer to the objects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteRelationConfirm {
    pub pending: Vec<PrimitiveRef>,
    pub with_references: bool,
    pub relations: Vec<(i64, String)>,
}

impl Shell {
    /// The direction the interface lays out in: the forced preference, or
    /// the active language's script direction.
    pub fn direction(&self) -> crate::i18n::Direction {
        crate::i18n::DirectionPreference::from_setting(&self.preferences.direction)
            .resolve(self.language)
    }

    /// Whether the interface is mirroring right to left.
    pub fn is_rtl(&self) -> bool {
        self.direction().is_rtl()
    }
}

pub struct Shell {
    pub theme: ThemeMode,
    /// The resolved UI language; the stored preference is in
    /// `preferences.language` and may mean "system".
    pub language: crate::i18n::Language,
    pub tool: Tool,
    pub selection: Selection,
    /// The whole right dock.
    pub right_dock_open: bool,
    /// Tab hid the right dock and the left tool strip so the map owns the
    /// window (JOSM's dialogs panel). Persisted as a preference.
    pub dialogs_hidden: bool,
    /// Right-dock sections, in JOSM order: layers, tags, then the rest.
    pub layers_section_open: bool,
    pub tags_section_open: bool,
    pub relations_section_open: bool,
    pub data_browser_section_open: bool,
    pub changesets_section_open: bool,
    pub notes_section_open: bool,
    pub validator_section_open: bool,
    /// True while the "unsaved changes" close dialog is up.
    pub confirm_close: bool,
    /// True while the restart dialog asks what to do with unsaved edits.
    pub restart_dialog: bool,
    /// The restart dialog's Save a copy… was chosen: restart after the save.
    pub restart_after_save: bool,
    /// A saved copy completed through a path that has no egui context (the
    /// native file chooser): restart on the next shell frame.
    pub restart_pending: bool,
    /// Why the last restart failed, shown in the dialog.
    pub restart_error: Option<String>,
    /// True when the close dialog's Save button is waiting for a save path.
    pub quit_after_save: bool,
    /// The primitive list under the Layers dock; hidden by default because it
    /// is not useful at real data volumes. Toggled in View and persisted.
    pub data_browser_open: bool,
    /// Short message shown at the right of the status bar.
    pub status: String,
    pub open_dialog: bool,
    pub save_dialog: bool,
    /// JOSM's SaveLayersDialog: the data layers and their target files.
    pub save_layers_dialog: bool,
    pub save_layers: Vec<crate::data_layers::SaveLayerRow>,
    pub save_layers_error: Option<String>,
    pub path_input: String,
    pub save_path_input: String,
    pub about_dialog: bool,
    pub shortcuts_dialog: bool,
    /// Search text of Help → Keyboard shortcuts.
    pub shortcut_filter: String,
    /// Right-click menu on the map: where it opened and what it targets.
    pub context_menu: Option<context_menu::MapContextMenu>,
    /// A scripted request to open the context menu on the next canvas frame.
    pub context_menu_request: Option<context_menu::MapContextTarget>,
    /// File names shown in the drag-and-drop hint by a screenshot script.
    pub drop_hint_demo: Vec<String>,
    /// View → Jump to position.
    pub jump_dialog: bool,
    pub jump_lat: String,
    pub jump_lon: String,
    pub jump_error: Option<String>,
    /// Exact-coordinate entry for the selection.
    pub move_dialog: bool,
    pub move_lat: String,
    pub move_lon: String,
    /// Maximum error for the Simplify way action, in meters.
    pub simplify_dialog: bool,
    pub simplify_error: String,
    /// JOSM-style search dialog.
    pub search_dialog: bool,
    pub search_query: String,
    pub search_results: Vec<PrimitiveRef>,
    pub search_error: Option<String>,
    /// Character position of the parse error, for the caret in the input.
    pub search_error_position: Option<usize>,
    /// The last executed expressions, newest first.
    pub search_history: Vec<String>,
    /// Relation editor and the relation list window.
    pub relation_editor: RelationEditor,
    pub relation_list: bool,
    pub relation_filter: String,
    /// Relation list filter: only relations containing a selected object.
    pub relation_only_selected: bool,
    /// Relations opened most recently, newest first (JOSM's recent-relations
    /// list). Session-only, like JOSM's.
    pub recent_relations: Vec<i64>,
    /// Tagging preset search dialog.
    pub presets_dialog: bool,
    pub preset_query: String,
    /// The ranked result selected in the search dialog, by preset id. Cleared
    /// when the dialog closes, like JOSM's `clearSelection`.
    pub preset_selected: Option<String>,
    /// The dialog opened from "Search for objects by preset…": applying a
    /// preset selects every matching primitive instead of tagging.
    pub preset_select_objects: bool,
    /// Command stack (undo/redo history) window.
    pub history_dialog: bool,
    /// The advanced-info window (JOSM's InspectPrimitiveDialog).
    pub inspect_dialog: bool,
    /// The selection list window (JOSM's SelectionListDialog).
    pub selection_list: bool,
    /// The overview minimap (JOSM's MinimapDialog).
    pub minimap_open: bool,
    /// The data-set user list and its filter.
    pub user_list: bool,
    pub user_filter: String,
    /// The most recently opened OSM files, newest first.
    pub recent_files: Vec<PathBuf>,
    /// The map style chooser.
    pub style_dialog: bool,
    pub style_path_input: String,
    pub style_error: Option<String>,
    /// The active style's `setting::*` toggles.
    pub style_settings_dialog: bool,
    pub style_settings_error: Option<String>,
    /// The tabbed Preferences window.
    pub preferences: PreferencesState,
    /// The embedded help browser (Help → Help, F1).
    pub help: crate::help::Help,
    /// A filter multikey action waiting for its row number (Alt+Ctrl+E/H).
    pub filter_multikey: Option<crate::filter::FilterAction>,
    /// The user's keyboard bindings.
    pub shortcuts: ShortcutBindings,
    /// Edit → Merge selection: the target layer chooser.
    pub merge_selection_dialog: bool,
    pub merge_selection_target: Option<usize>,
    pub merge_selection_error: Option<String>,
    /// The command/menu search (JOSM's `MenuItemSearchDialog`).
    pub menu_search: bool,
    pub menu_search_query: String,
    pub menu_search_highlight: usize,
    /// The customizable toolbar order and hidden buttons.
    pub toolbar: crate::ui::toolbar::ToolbarPrefs,
    /// The customizable top menu order, entries and hidden nodes.
    pub menu: crate::ui::menu_layout::MenuPrefs,
    /// Whether the window is fullscreen (View → Fullscreen, F11).
    pub fullscreen: bool,
    /// JOSM's DeleteFromRelationConfirmationDialog: a pending delete whose
    /// objects are still relation members.
    pub delete_confirm: Option<DeleteRelationConfirm>,
    /// The optional lat/lon grid overlay.
    pub grid: GridSettings,
    /// View → Follow the pointer: pan toward a pointer held in the edge margin.
    pub viewport_follow: bool,
    /// Screenshot hook: open the View menu on the next frame.
    pub open_view_menu: bool,
    /// Screenshot hook: open the Imagery menu on the next frame.
    pub open_imagery_menu: bool,
    /// Screenshot hook: open the File menu on the next frame.
    pub open_file_menu: bool,
    /// Screenshot hook: open the Presets menu on the next frame.
    pub open_presets_menu: bool,
    /// Screenshot hook: with the File menu open, also open this submenu.
    pub open_file_submenu: Option<String>,
    /// Screenshot hook: with the Presets menu open, also open the submenu of
    /// this child group (its leaf label).
    pub open_presets_submenu: Option<String>,
    /// A scripted run asked for a menu screenshot. A popup needs one sizing
    /// pass before it paints, so the headless renderer runs extra passes.
    pub menu_screenshot: bool,
    /// Pointer position injected into the next headless pass so a scripted
    /// submenu opens by hover, exactly like a real pointer.
    pub menu_pointer: Option<egui::Pos2>,
    /// The plugin log panel (Plugins → Show log).
    pub plugin_log_open: bool,
    /// A message a plugin command asked the host to show.
    pub plugin_message: Option<String>,
    /// Interface pixel scale (look and feel).
    pub ui_scale: f32,
    /// Base body font size in points (Preferences → Display).
    pub font_size: f32,
    /// Frame HUD and adaptive-detail policy (Preferences → Rendering).
    pub performance: crate::adaptive::Settings,
}

impl Default for Shell {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            language: crate::i18n::Language::english(),
            tool: Tool::Select,
            selection: Selection::default(),
            right_dock_open: true,
            dialogs_hidden: false,
            layers_section_open: true,
            tags_section_open: true,
            relations_section_open: true,
            data_browser_section_open: false,
            changesets_section_open: false,
            notes_section_open: false,
            validator_section_open: false,
            confirm_close: false,
            restart_dialog: false,
            restart_after_save: false,
            restart_pending: false,
            restart_error: None,
            quit_after_save: false,
            data_browser_open: false,
            status: String::new(),
            open_dialog: false,
            save_dialog: false,
            save_layers_dialog: false,
            save_layers: Vec::new(),
            save_layers_error: None,
            path_input: String::new(),
            save_path_input: String::new(),
            about_dialog: false,
            shortcuts_dialog: false,
            shortcut_filter: String::new(),
            context_menu: None,
            context_menu_request: None,
            drop_hint_demo: Vec::new(),
            jump_dialog: false,
            jump_lat: String::new(),
            jump_lon: String::new(),
            jump_error: None,
            move_dialog: false,
            move_lat: String::new(),
            move_lon: String::new(),
            simplify_dialog: false,
            simplify_error: "3.0".to_owned(),
            search_dialog: false,
            search_query: String::new(),
            search_results: Vec::new(),
            search_error: None,
            search_error_position: None,
            search_history: Vec::new(),
            relation_editor: RelationEditor::default(),
            relation_list: false,
            relation_filter: String::new(),
            relation_only_selected: false,
            recent_relations: Vec::new(),
            presets_dialog: false,
            preset_query: String::new(),
            preset_selected: None,
            preset_select_objects: false,
            history_dialog: false,
            inspect_dialog: false,
            selection_list: false,
            minimap_open: false,
            user_list: false,
            user_filter: String::new(),
            recent_files: Vec::new(),
            style_dialog: false,
            style_path_input: String::new(),
            style_error: None,
            style_settings_dialog: false,
            style_settings_error: None,
            preferences: PreferencesState::default(),
            help: crate::help::Help::default(),
            filter_multikey: None,
            shortcuts: ShortcutBindings::default(),
            merge_selection_dialog: false,
            merge_selection_target: None,
            merge_selection_error: None,
            menu_search: false,
            menu_search_query: String::new(),
            menu_search_highlight: 0,
            toolbar: crate::ui::toolbar::ToolbarPrefs::default(),
            menu: crate::ui::menu_layout::MenuPrefs::default(),
            delete_confirm: None,
            fullscreen: false,
            grid: GridSettings::default(),
            viewport_follow: false,
            open_view_menu: false,
            open_imagery_menu: false,
            open_file_menu: false,
            open_file_submenu: None,
            open_presets_menu: false,
            open_presets_submenu: None,
            menu_screenshot: false,
            menu_pointer: None,
            plugin_log_open: false,
            plugin_message: None,
            ui_scale: 1.0,
            font_size: 9.0,
            performance: crate::adaptive::Settings::default(),
        }
    }
}

impl Shell {
    /// The one scale factor for the whole UI chrome, derived from the body
    /// font size (see [`crate::ui::theme::ui_scale`]).
    pub fn chrome_scale(&self) -> f32 {
        crate::ui::theme::ui_scale(self.font_size)
    }

    pub fn set_status(&mut self, message: impl Into<String>) {
        self.status = message.into();
    }

    /// Translates `msgid` with the active language.
    pub fn t<'a>(&self, msgid: &'a str) -> &'a str {
        self.language.t(msgid)
    }

    /// Translates `msgid` and fills its `{0}`, `{1}`, ... placeholders.
    pub fn tf(&self, msgid: &str, values: &[&dyn std::fmt::Display]) -> String {
        crate::i18n::fill(self.language.t(msgid), values)
    }

    /// The maximum number of entries in the File → Open recent list.
    pub const RECENT_LIMIT: usize = 10;

    /// Records a successfully opened file at the top of the recent list,
    /// dropping an older duplicate and keeping the list bounded.
    pub fn remember_recent_file(&mut self, path: &std::path::Path) {
        let path = path.to_path_buf();
        self.recent_files.retain(|existing| existing != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(Self::RECENT_LIMIT);
    }

    pub fn clear_recent_files(&mut self) {
        self.recent_files.clear();
    }

    #[cfg(test)]
    pub fn toggle_right_dock(&mut self) {
        self.right_dock_open = !self.right_dock_open;
    }

    /// Tab / View → Panels → Dialogs panel: hide both side panels so the map
    /// fills the window, or bring them back.
    pub fn toggle_dialogs(&mut self) {
        self.dialogs_hidden = !self.dialogs_hidden;
    }

    /// A close request (window X or Ctrl+Q) is only allowed through when
    /// nothing is unsaved; otherwise the confirm dialog is opened.
    pub fn request_close(&mut self, dirty: bool) -> CloseRequest {
        if dirty {
            self.confirm_close = true;
            CloseRequest::Ask
        } else {
            CloseRequest::Close
        }
    }

    /// The close dialog's Cancel button.
    pub fn cancel_close(&mut self) {
        self.confirm_close = false;
        self.quit_after_save = false;
    }

    /// The close dialog's Discard button: the edits are dropped, so the close
    /// request may pass.
    pub fn discard_close(&mut self) -> CloseRequest {
        self.confirm_close = false;
        self.quit_after_save = false;
        CloseRequest::Close
    }
}

/// Right-dock sections in the JOSM top-to-bottom order: layers, tags, then the
/// rest (data browser, changesets, notes, validator).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockSection {
    Layers,
    Tags,
    Relations,
    DataBrowser,
    Changesets,
    Notes,
    Validator,
}

impl DockSection {
    pub const ALL: [Self; 7] = [
        Self::Layers,
        Self::Tags,
        Self::Relations,
        Self::DataBrowser,
        Self::Changesets,
        Self::Notes,
        Self::Validator,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Layers => "Layers",
            Self::Tags => "Tags",
            Self::Relations => "Relations",
            Self::DataBrowser => "Data browser",
            Self::Changesets => "Changesets",
            Self::Notes => "Notes",
            Self::Validator => "Validator",
        }
    }

    /// Whether the section is shown at all (View menu). Collapsing is separate
    /// and handled by the header.
    pub fn is_open(self, shell: &Shell) -> bool {
        match self {
            Self::Layers => shell.layers_section_open,
            Self::Tags => shell.tags_section_open,
            Self::Relations => shell.relations_section_open,
            Self::DataBrowser => shell.data_browser_section_open && shell.data_browser_open,
            Self::Changesets => shell.changesets_section_open,
            Self::Notes => shell.notes_section_open,
            Self::Validator => shell.validator_section_open,
        }
    }

    pub fn set_open(self, shell: &mut Shell, open: bool) {
        match self {
            Self::Layers => shell.layers_section_open = open,
            Self::Tags => shell.tags_section_open = open,
            Self::Relations => shell.relations_section_open = open,
            Self::DataBrowser => {
                shell.data_browser_section_open = open;
                shell.data_browser_open = open;
            }
            Self::Changesets => shell.changesets_section_open = open,
            Self::Notes => shell.notes_section_open = open,
            Self::Validator => shell.validator_section_open = open,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_shell_is_dark_with_the_right_dock() {
        let shell = Shell::default();
        assert_eq!(shell.theme, ThemeMode::System);
        assert!(shell.right_dock_open);
        assert!(shell.layers_section_open);
        assert!(shell.tags_section_open);
        assert!(shell.relations_section_open);
        assert!(!shell.data_browser_section_open, "hidden until asked for");
        assert!(!shell.data_browser_open, "hidden until asked for");
        assert_eq!(shell.tool, Tool::Select);
        assert!(shell.selection.is_empty());
    }

    #[test]
    fn docks_toggle() {
        let mut shell = Shell::default();
        shell.toggle_right_dock();
        assert!(!shell.right_dock_open);
        shell.toggle_right_dock();
        assert!(shell.right_dock_open);
    }

    #[test]
    fn closing_with_unsaved_edits_asks_first() {
        let mut shell = Shell::default();
        assert_eq!(shell.request_close(false), CloseRequest::Close);
        assert!(!shell.confirm_close);

        assert_eq!(shell.request_close(true), CloseRequest::Ask);
        assert!(shell.confirm_close);
        shell.cancel_close();
        assert!(!shell.confirm_close);
        assert!(!shell.quit_after_save);

        shell.request_close(true);
        assert_eq!(shell.discard_close(), CloseRequest::Close);
        assert!(!shell.confirm_close);
    }

    #[test]
    fn dock_sections_are_ordered_and_toggle_independently() {
        assert_eq!(
            DockSection::ALL,
            [
                DockSection::Layers,
                DockSection::Tags,
                DockSection::Relations,
                DockSection::DataBrowser,
                DockSection::Changesets,
                DockSection::Notes,
                DockSection::Validator,
            ]
        );
        let mut shell = Shell::default();
        for section in DockSection::ALL {
            let open = section.is_open(&shell);
            section.set_open(&mut shell, !open);
            assert_ne!(section.is_open(&shell), open, "{section:?}");
        }
        assert!(!shell.layers_section_open);
        assert!(shell.data_browser_open);
        shell.layers_section_open = false;
        assert!(!DockSection::Layers.is_open(&shell));
    }

    #[test]
    fn every_tool_has_a_label_and_hint() {
        for tool in Tool::ALL {
            assert!(!tool.label(crate::i18n::Language::english()).is_empty());
            assert!(!tool.hint(crate::i18n::Language::english()).is_empty());
            assert!(!tool.short_hint(crate::i18n::Language::english()).is_empty());
        }
    }

    #[test]
    fn the_tool_strip_covers_every_tool_in_order() {
        assert_eq!(Tool::ALL.len(), 12);
        assert_eq!(Tool::ALL[0], Tool::Select);
        assert_eq!(Tool::ALL[1], Tool::Add);
        assert_eq!(Tool::ALL[2], Tool::Improve);
        assert_eq!(Tool::ALL[3], Tool::Split);
        assert_eq!(*Tool::ALL.last().unwrap(), Tool::PlayHead);
        for tool in Tool::ALL {
            assert!(!tool.icon().is_empty(), "{tool:?} has an icon");
        }
        // The four JOSM-style editing modes come first; zoom and lasso stay.
        assert!(Tool::ALL.contains(&Tool::Zoom));
        assert!(Tool::ALL.contains(&Tool::Lasso));
    }

    #[test]
    fn recent_files_are_deduplicated_and_bounded() {
        let mut shell = Shell::default();
        for index in 0..Shell::RECENT_LIMIT + 3 {
            shell.remember_recent_file(std::path::Path::new(&format!("/data/{index}.osm")));
        }
        assert_eq!(shell.recent_files.len(), Shell::RECENT_LIMIT);
        assert_eq!(
            shell.recent_files[0],
            std::path::PathBuf::from(format!("/data/{}.osm", Shell::RECENT_LIMIT + 2))
        );
        shell.remember_recent_file(std::path::Path::new("/data/3.osm"));
        assert_eq!(shell.recent_files[0], std::path::PathBuf::from("/data/3.osm"));
        assert_eq!(shell.recent_files.len(), Shell::RECENT_LIMIT);
        shell.clear_recent_files();
        assert!(shell.recent_files.is_empty());
    }

    #[test]
    fn the_grid_origin_shifts_the_first_line() {
        let mut grid = GridSettings::default();
        grid.set_spacing(0.01);
        assert!((grid.first_line(0.023, 0.0) - 0.02).abs() < 1e-9);
        assert!((grid.first_line(0.023, 0.005) - 0.015).abs() < 1e-9);
        assert!((grid.first_line(-0.001, 0.005) - -0.005).abs() < 1e-9);
        grid.set_spacing(0.0);
        assert!(grid.spacing_deg > 0.0, "spacing is clamped to a usable range");
    }

    #[test]
    fn theme_toggles_back() {
        assert_eq!(ThemeMode::Dark.toggled(), ThemeMode::Light);
        assert_eq!(ThemeMode::Dark.toggled().toggled(), ThemeMode::Dark);
        assert_eq!(ThemeMode::Dark.egui(), egui::Theme::Dark);
        assert_eq!(ThemeMode::System.egui(), egui::Theme::Dark);
        assert_eq!(ThemeMode::System.key(), "system");
        assert_eq!(ThemeMode::from_key("light"), ThemeMode::Light);
        assert_eq!(ThemeMode::from_key("dark"), ThemeMode::Dark);
        assert_eq!(ThemeMode::from_key("system"), ThemeMode::System);
        assert_eq!(ThemeMode::from_key("nonsense"), ThemeMode::System);
    }
}
