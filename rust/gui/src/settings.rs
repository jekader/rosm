//! Persisted application settings, OAuth credentials and the local redirect
//! listener.
//!
//! The Settings window keeps the OAuth parameters in memory; this module is
//! what survives a restart. Everything lives in one TOML file written with
//! owner-only permissions (0600; tokens are never logged):
//!
//! ```toml
//! [ui]
//! theme = "system"
//! left_dock_open = true
//! right_dock_open = true
//! data_browser_open = false
//! show_nodes = true
//! show_ways = true
//!
//! [oauth]
//! use_defaults = true
//! # Custom-app fields (only used when use_defaults = false):
//! authorize_url = "https://www.openstreetmap.org/oauth2/authorize"
//! token_url = "https://www.openstreetmap.org/oauth2/token"
//! client_id = "..."
//! redirect_uri = "http://127.0.0.1:8111/oauth_authorization"
//! scope = "read_prefs write_api"
//! access_token = "..."
//! refresh_token = "..."
//!
//! [server]
//! # Omitted for the production default; set for the dev server or a custom URL:
//! # api_url = "https://master.apis.dev.openstreetmap.org/api"
//!
//! [map]
//! style = "builtin:JOSM default"
//!
//! [map.style_settings."builtin:JOSM default"]
//! highway_labels = false
//! ```
//!
//! The reader accepts the TOML subset this module writes (tables, quoted
//! strings, booleans and comments) and the older `rosm-settings 1`
//! `key=value` file, so an existing installation keeps its OAuth setup.
//!
//! The redirect listener is the second half of the browser flow: the
//! authorization page sends the code back to the `redirect_uri`, so a small
//! TCP server on that address receives the `GET` request and hands the code to
//! the GUI instead of asking the user to paste it.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use crate::services::SettingsDialog;

/// The OAuth fields, UI state and map style that are kept across sessions.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedSettings {
    /// Whether an autosave snapshot is written for modified layers.
    pub autosave_enabled: bool,
    /// Seconds between autosave snapshots.
    pub autosave_interval_secs: u64,
    /// `always`, `ask` or `never` for restoring the previous session.
    pub session_restore: String,
    /// Chosen OSM API server; empty means the production default.
    pub api_url: String,
    /// Whether OAuth uses the built-in/derived application for the server.
    pub oauth_use_defaults: bool,
    pub authorize_url: String,
    pub token_url: String,
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
    pub scope: String,
    pub access_token: String,
    pub refresh_token: String,
    /// `oauth2` or `basic` (per-user authentication).
    pub auth_method: String,
    pub auth_user: String,
    pub auth_password: String,
    /// The Overpass API endpoint.
    pub overpass_url: String,
    /// HTTP proxy for OSM/Overpass traffic.
    pub proxy_host: String,
    pub proxy_port: u16,
    pub proxy_user: String,
    pub proxy_password: String,
    pub proxy_noproxy: String,
    /// The active map style id (`builtin:JOSM default` or `file:/path`).
    pub style: String,
    /// The viewport projection id (`mercator` or `wgs84`).
    pub projection: String,
    /// Alpha multiplier for polygon fills in the map paint (View → Style →
    /// Area fill opacity); 0.6 lets imagery show through by default.
    pub area_fill_opacity: f32,
    /// Enabled map styles in paint order, bottom first. Empty means only
    /// `style` is enabled (the pre-stacking format).
    pub enabled_styles: Vec<String>,
    /// Map style `setting::*` overrides, keyed by style id then setting name.
    pub style_settings: BTreeMap<String, BTreeMap<String, bool>>,
    /// The Filter dialog rows in their `enabled|mode|inverted|expression` form.
    pub filters: Vec<String>,
    /// Recently opened OSM files, newest first.
    pub recent_files: Vec<String>,
    /// The last downloaded area as `min_lat min_lon max_lat max_lon`; empty
    /// when nothing was downloaded yet. The download dialog reopens on it
    /// when the active layer has no data.
    pub last_download_area: String,
    /// Validator test names switched off in Preferences → Validator.
    pub disabled_validator_tests: Vec<String>,
    /// Validator severity overrides as `Test=Error|Warning|Other`.
    pub validator_severity: Vec<String>,
    /// Tag-checker stylesheet ids switched off in Preferences → Validator.
    pub disabled_checker_styles: Vec<String>,
    /// Validator error keys on the ignore list.
    pub ignored_validator_errors: Vec<String>,
    /// Compiled-in plugin id → enabled choice from Preferences → Plugins.
    pub plugins: BTreeMap<String, bool>,
    /// Per-plugin settings written by a WASM guest, keyed by plugin id and
    /// then setting name (`[plugins.settings.<plugin-id>]`). Only the guest
    /// itself can read or write them through `env.get_setting`/`set_setting`.
    pub plugin_settings: BTreeMap<String, BTreeMap<String, String>>,
    /// Trusted WASM modules as module path → SHA-256 hex digest. A module
    /// outside the user plugin directory only runs when it is listed here.
    pub plugin_trust: BTreeMap<String, String>,
    /// Rebound shortcuts as `command=Ctrl+Alt+K`.
    pub shortcut_overrides: Vec<String>,
    /// Toolbar button order, left to right.
    pub toolbar_order: Vec<String>,
    /// Toolbar buttons hidden by the user.
    pub toolbar_hidden: Vec<String>,
    /// Top menu order, left to right.
    pub menu_order: Vec<String>,
    /// Per-menu entry order as `menu=entry,entry`.
    pub menu_entries: Vec<String>,
    /// Hidden menus and entries as `menu` or `menu.entry`.
    pub menu_hidden: Vec<String>,
    /// Floating window geometry as `kind=x,y,w,h`.
    pub window_geometry: Vec<String>,
    /// Provider URL added automatically as an imagery layer at startup.
    pub imagery_default: String,
    /// Tile cache entries per imagery layer.
    pub imagery_cache_tiles: usize,
    /// Show the tile under the pointer in the corner overlay.
    pub imagery_tile_info: bool,
    /// Draw the tile boundaries of the visible imagery.
    pub imagery_tile_bounds: bool,
    /// Provider names hidden from the Add imagery dialog.
    pub disabled_imagery: Vec<String>,
    /// Provider names explicitly enabled over JOSM's non-default entries.
    pub enabled_imagery: Vec<String>,
    /// Saved imagery offset bookmarks: provider id → "east north" metres.
    pub imagery_offsets: BTreeMap<String, String>,
    /// Map background as `#rrggbb`.
    pub map_background: String,
    /// Selection highlight as `#rrggbb`.
    pub selection_color: String,
    /// Chosen audio player binary (`paplay`/`aplay`); empty picks the first
    /// installed one.
    pub audio_player: String,
    /// Sync offset new audio recordings start with, in seconds.
    pub audio_sync_offset: f64,
    /// Audio play-head colour as `#rrggbb`; empty keeps the default.
    pub playhead_color: String,
    /// Grid overlay on/off.
    pub grid_visible: bool,
    /// Grid spacing in degrees.
    pub grid_spacing: f64,
    /// Grid line colour as `#rrggbb`.
    pub grid_color: String,
    /// Grid origin latitude/longitude in degrees.
    pub grid_origin_lat: f64,
    pub grid_origin_lon: f64,
    /// Draw the projected engineering grid.
    pub grid_engineering: bool,
    /// Engineering grid spacing in metres.
    pub grid_spacing_m: f64,
    /// Engineering grid rotation in degrees.
    pub grid_rotation: f64,
    /// Interface scale factor.
    pub ui_scale: f32,
    /// Base body font size in points.
    pub font_size: f32,
    /// Map pointer: `custom` (JOSM sprite) or `system`; empty means the
    /// default (Custom on every platform).
    pub map_cursor: String,
    /// Interface language setting: `system`, or a shipped catalog code.
    pub language: String,
    /// Interface direction: `auto` (follow the language), `ltr` or `rtl`.
    pub text_direction: String,
    /// Upload strategy key (`single`, `chunked`, `individual`).
    pub upload_strategy: String,
    /// Maximum primitives per chunked upload request.
    pub upload_chunk_size: usize,
    /// Whether the remote-control endpoint starts with the app.
    pub remote_control_enabled: bool,
    /// The remote-control port (8111 is JOSM's default).
    pub remote_control_port: u16,
    /// Features the user allowed permanently for remote control.
    pub remote_control_allow: Vec<String>,
    /// `dark` or `light`.
    pub theme: String,
    /// Legacy name; now the Layers section of the right dock.
    pub left_dock_open: bool,
    pub right_dock_open: bool,
    /// Tab hid both side panels (JOSM's `draw.dialogspanel`).
    pub dialogs_hidden: bool,
    pub tags_section_open: bool,
    pub relations_section_open: bool,
    pub changesets_section_open: bool,
    pub notes_section_open: bool,
    pub validator_section_open: bool,
    /// The primitive list under the Layers section. Off by default; the layer
    /// list and the inspector remain usable without it.
    pub data_browser_open: bool,
    pub show_nodes: bool,
    pub show_ways: bool,
    /// Hatch the area outside a layer's downloaded extent (View → Downloaded
    /// data boundaries); on by default like JOSM.
    pub downloaded_boundaries: bool,
    /// View → Follow the pointer; off by default.
    pub viewport_follow: bool,
    /// The frame HUD overlay (Preferences → Rendering).
    pub frame_hud: bool,
    /// Adaptive detail `Auto` (`true`) or `Off` (`false`).
    pub adaptive_detail: bool,
    pub adaptive_drop_ms: f32,
    pub adaptive_drop_frames: u32,
    pub adaptive_recover_ms: f32,
    pub adaptive_recover_frames: u32,
    /// Tag key/value autocompletion in the inspector.
    pub tag_autocomplete: bool,
    /// Recently used tags as `key=value`, newest first (bounded).
    pub recent_tags: Vec<String>,
    /// JOSM `taggingpreset.fill-default-for-tagged-primitives` (default false).
    pub preset_fill_default: bool,
    /// JOSM `taggingpreset.sortvalues` (default true).
    pub preset_sort_menu: bool,
    /// JOSM `taggingpreset.dialog.search-in-tags` (default true).
    pub preset_search_in_tags: bool,
    /// JOSM `taggingpreset.dialog.only-applicable-to-selection` (default true).
    pub preset_only_applicable: bool,
}

impl Default for SavedSettings {
    fn default() -> Self {
        Self {
            autosave_enabled: true,
            autosave_interval_secs: 300,
            session_restore: "ask".to_owned(),
            api_url: String::new(),
            oauth_use_defaults: true,
            authorize_url: String::new(),
            token_url: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            redirect_uri: String::new(),
            scope: String::new(),
            access_token: String::new(),
            refresh_token: String::new(),
            auth_method: "oauth2".to_owned(),
            auth_user: String::new(),
            auth_password: String::new(),
            overpass_url: String::new(),
            proxy_host: String::new(),
            proxy_port: 3128,
            proxy_user: String::new(),
            proxy_password: String::new(),
            proxy_noproxy: String::new(),
            style: String::new(),
            projection: "mercator".to_owned(),
            area_fill_opacity: 0.6,
            enabled_styles: Vec::new(),
            style_settings: BTreeMap::new(),
            filters: Vec::new(),
            recent_files: Vec::new(),
            last_download_area: String::new(),
            disabled_validator_tests: Vec::new(),
            validator_severity: Vec::new(),
            disabled_checker_styles: Vec::new(),
            ignored_validator_errors: Vec::new(),
            plugins: BTreeMap::new(),
            plugin_settings: BTreeMap::new(),
            plugin_trust: BTreeMap::new(),
            shortcut_overrides: Vec::new(),
            toolbar_order: Vec::new(),
            toolbar_hidden: Vec::new(),
            menu_order: Vec::new(),
            menu_entries: Vec::new(),
            menu_hidden: Vec::new(),
            window_geometry: Vec::new(),
            imagery_default: String::new(),
            imagery_cache_tiles: 1024,
            imagery_tile_info: false,
            imagery_tile_bounds: false,
            disabled_imagery: Vec::new(),
            enabled_imagery: Vec::new(),
            imagery_offsets: BTreeMap::new(),
            map_background: String::new(),
            selection_color: String::new(),
            audio_player: String::new(),
            audio_sync_offset: 0.0,
            playhead_color: String::new(),
            grid_visible: false,
            grid_spacing: 0.01,
            grid_color: String::new(),
            grid_origin_lat: 0.0,
            grid_origin_lon: 0.0,
            grid_engineering: false,
            grid_spacing_m: 100.0,
            grid_rotation: 0.0,
            ui_scale: 1.0,
            font_size: 9.0,
            map_cursor: String::new(),
            language: crate::i18n::SYSTEM_SETTING.to_owned(),
            text_direction: "auto".to_owned(),
            upload_strategy: "single".to_owned(),
            upload_chunk_size: 1000,
            remote_control_enabled: false,
            remote_control_port: 8111,
            remote_control_allow: Vec::new(),
            theme: "system".to_owned(),
            left_dock_open: true,
            right_dock_open: true,
            dialogs_hidden: false,
            tags_section_open: true,
            relations_section_open: true,
            changesets_section_open: false,
            notes_section_open: false,
            validator_section_open: false,
            data_browser_open: false,
            show_nodes: true,
            show_ways: true,
            downloaded_boundaries: true,
            viewport_follow: false,
            frame_hud: false,
            adaptive_detail: true,
            adaptive_drop_ms: 33.0,
            adaptive_drop_frames: 30,
            adaptive_recover_ms: 20.0,
            adaptive_recover_frames: 90,
            tag_autocomplete: true,
            recent_tags: Vec::new(),
            preset_fill_default: false,
            preset_sort_menu: true,
            preset_search_in_tags: true,
            preset_only_applicable: true,
        }
    }
}

const HEADER: &str = "rosm-settings";
const VERSION: &str = "1";

/// Which TOML table the reader is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Root,
    Ui,
    Oauth,
    Map,
    Server,
    StyleSettings,
    MapStyles,
    Filters,
    Recent,
    Download,
    Validator,
    Plugins,
    PluginSettings,
    Upload,
    Shortcuts,
    Toolbar,
    Menu,
    Windows,
    Imagery,
    Display,
    Audio,
    Remote,
    PluginTrust,
    Backup,
    Tagging,
    Presets,
    Unknown,
}

impl SavedSettings {
    /// Copies the fields out of the Settings window.
    pub fn from_dialog(dialog: &SettingsDialog, access_token: Option<&str>) -> Self {
        Self {
            api_url: stored_api_url(&dialog.api_url),
            oauth_use_defaults: dialog.oauth_use_defaults,
            authorize_url: dialog.authorize_url.clone(),
            token_url: dialog.token_url.clone(),
            client_id: dialog.client_id.clone(),
            client_secret: dialog.client_secret.clone(),
            redirect_uri: dialog.redirect_uri.clone(),
            scope: dialog.scope.clone(),
            access_token: access_token.unwrap_or_default().to_owned(),
            refresh_token: dialog.refresh_token.clone(),
            auth_method: dialog.auth_method.clone(),
            auth_user: dialog.auth_user.clone(),
            auth_password: dialog.auth_password.clone(),
            overpass_url: dialog.overpass_url.clone(),
            proxy_host: dialog.proxy_host.clone(),
            proxy_port: dialog.proxy_port.trim().parse().unwrap_or(3128),
            proxy_user: dialog.proxy_user.clone(),
            proxy_password: dialog.proxy_password.clone(),
            proxy_noproxy: dialog.proxy_noproxy.clone(),
            style: String::new(),
            style_settings: BTreeMap::new(),
            ..Self::default()
        }
    }

    /// The style overrides as the `HashMap` shape the map style keeps.
    pub fn style_setting_map(&self) -> HashMap<String, HashMap<String, bool>> {
        self.style_settings
            .iter()
            .map(|(style, values)| {
                (
                    style.clone(),
                    values
                        .iter()
                        .map(|(name, value)| (name.clone(), *value))
                        .collect(),
                )
            })
            .collect()
    }

    /// Stores the map style's overrides in the persisted form.
    pub fn set_style_setting_map(
        &mut self,
        values: &HashMap<String, HashMap<String, bool>>,
    ) {
        self.style_settings = values
            .iter()
            .map(|(style, settings)| {
                (
                    style.clone(),
                    settings
                        .iter()
                        .map(|(name, value)| (name.clone(), *value))
                        .collect(),
                )
            })
            .collect();
    }

    /// Fills the Settings window from the saved values (empty fields keep
    /// their defaults).
    pub fn apply_to_dialog(&self, dialog: &mut SettingsDialog) {
        let pairs = [
            (&mut dialog.authorize_url, &self.authorize_url),
            (&mut dialog.token_url, &self.token_url),
            (&mut dialog.client_id, &self.client_id),
            (&mut dialog.client_secret, &self.client_secret),
            (&mut dialog.redirect_uri, &self.redirect_uri),
            (&mut dialog.scope, &self.scope),
            (&mut dialog.refresh_token, &self.refresh_token),
            (&mut dialog.auth_method, &self.auth_method),
            (&mut dialog.auth_user, &self.auth_user),
            (&mut dialog.auth_password, &self.auth_password),
            (&mut dialog.overpass_url, &self.overpass_url),
            (&mut dialog.proxy_host, &self.proxy_host),
            (&mut dialog.proxy_user, &self.proxy_user),
            (&mut dialog.proxy_password, &self.proxy_password),
            (&mut dialog.proxy_noproxy, &self.proxy_noproxy),
        ];
        for (target, saved) in pairs {
            if !saved.is_empty() {
                *target = saved.clone();
            }
        }
        if !self.api_url.trim().is_empty() {
            dialog.api_url = rosm_core::api::canonical_api_url(&self.api_url);
        }
        dialog.oauth_use_defaults = self.oauth_use_defaults;
        // A configuration written before built-in OAuth defaults had its own
        // switch stored the client id of a custom application. Keep that
        // application active, while credentials identical to the built-in
        // defaults are dropped from the editable dialog fields.
        if dialog.oauth_use_defaults && !self.client_id.trim().is_empty() {
            let defaults = rosm_core::api::oauth_config_for_api(&dialog.api_url);
            if defaults.client_id.is_empty() || self.client_id.trim() != defaults.client_id {
                dialog.oauth_use_defaults = false;
            } else if self.client_secret.trim()
                == defaults.client_secret.as_deref().unwrap_or("")
            {
                dialog.client_id.clear();
                dialog.client_secret.clear();
            }
        }
        if self.proxy_port != 0 {
            dialog.proxy_port = self.proxy_port.to_string();
        }
    }

    /// Whether the stored configuration asks for basic authentication.
    #[cfg(test)]
    pub fn uses_basic_auth(&self) -> bool {
        self.auth_method.eq_ignore_ascii_case("basic")
    }

    /// The proxy URL in `host:port` form, or `None` when no proxy is set.
    pub fn proxy_url(&self) -> Option<String> {
        let host = self.proxy_host.trim();
        (!host.is_empty()).then(|| format!("{host}:{}", self.proxy_port))
    }

    /// The whole configuration as TOML. Empty OAuth fields are omitted, so a
    /// fresh file stays small; tokens are written but never printed.
    pub fn to_text(&self) -> String {
        let mut out = String::from(
            "# ROSM configuration. Written with owner-only permissions.\n\n[ui]\n",
        );
        let theme = if self.theme.is_empty() {
            "system"
        } else {
            &self.theme
        };
        out.push_str(&format!("theme = \"{}\"\n", toml_escape(theme)));
        out.push_str(&format!("left_dock_open = {}\n", self.left_dock_open));
        out.push_str(&format!("right_dock_open = {}\n", self.right_dock_open));
        out.push_str(&format!("dialogs_hidden = {}\n", self.dialogs_hidden));
        out.push_str(&format!(
            "tags_section_open = {}\n",
            self.tags_section_open
        ));
        out.push_str(&format!(
            "relations_section_open = {}\n",
            self.relations_section_open
        ));
        out.push_str(&format!(
            "changesets_section_open = {}\n",
            self.changesets_section_open
        ));
        out.push_str(&format!(
            "notes_section_open = {}\n",
            self.notes_section_open
        ));
        out.push_str(&format!(
            "validator_section_open = {}\n",
            self.validator_section_open
        ));
        out.push_str(&format!(
            "data_browser_open = {}\n",
            self.data_browser_open
        ));
        out.push_str(&format!("show_nodes = {}\n", self.show_nodes));
        out.push_str(&format!("show_ways = {}\n", self.show_ways));
        if !self.downloaded_boundaries {
            out.push_str("downloaded_boundaries = false\n");
        }
        if self.viewport_follow {
            out.push_str("viewport_follow = true\n");
        }

        let fields = [
            ("authorize_url", &self.authorize_url),
            ("token_url", &self.token_url),
            ("client_id", &self.client_id),
            ("client_secret", &self.client_secret),
            ("redirect_uri", &self.redirect_uri),
            ("scope", &self.scope),
            ("access_token", &self.access_token),
            ("refresh_token", &self.refresh_token),
        ];
        out.push_str("\n[oauth]\n");
        out.push_str(&format!(
            "use_defaults = {}\n",
            self.oauth_use_defaults
        ));
        for (key, value) in fields {
            if !value.is_empty() {
                out.push_str(&format!("{key} = \"{}\"\n", toml_escape(value)));
            }
        }

        if self.auth_method != "oauth2"
            || !self.api_url.is_empty()
            || !self.auth_user.is_empty()
            || !self.auth_password.is_empty()
            || !self.overpass_url.is_empty()
            || !self.proxy_host.is_empty()
            || self.proxy_port != 3128
            || !self.proxy_user.is_empty()
            || !self.proxy_password.is_empty()
            || !self.proxy_noproxy.is_empty()
        {
            out.push_str("\n[server]\n");
            if !self.api_url.is_empty() {
                out.push_str(&format!(
                    "api_url = \"{}\"\n",
                    toml_escape(&self.api_url)
                ));
            }
            if self.auth_method != "oauth2" {
                out.push_str(&format!(
                    "auth_method = \"{}\"\n",
                    toml_escape(&self.auth_method)
                ));
            }
            for (key, value) in [
                ("auth_user", &self.auth_user),
                ("auth_password", &self.auth_password),
                ("overpass_url", &self.overpass_url),
                ("proxy_host", &self.proxy_host),
                ("proxy_user", &self.proxy_user),
                ("proxy_password", &self.proxy_password),
                ("proxy_noproxy", &self.proxy_noproxy),
            ] {
                if !value.is_empty() {
                    out.push_str(&format!("{key} = \"{}\"\n", toml_escape(value)));
                }
            }
            if self.proxy_port != 3128 {
                out.push_str(&format!("proxy_port = {}\n", self.proxy_port));
            }
        }

        if !self.style.is_empty() || self.projection != "mercator" || self.area_fill_opacity != 0.6 {
            out.push_str("\n[map]\n");
            if !self.style.is_empty() {
                out.push_str(&format!("style = \"{}\"\n", toml_escape(&self.style)));
            }
            if self.projection != "mercator" {
                out.push_str(&format!(
                    "projection = \"{}\"\n",
                    toml_escape(&self.projection)
                ));
            }
            if self.area_fill_opacity != 0.6 {
                out.push_str(&format!("area_fill_opacity = {}\n", self.area_fill_opacity));
            }
        }
        if !self.enabled_styles.is_empty() {
            out.push_str("\n[map.styles]\n");
            for (index, style) in self.enabled_styles.iter().enumerate() {
                out.push_str(&format!("\"{index}\" = \"{}\"\n", toml_escape(style)));
            }
        }
        for (style, settings) in &self.style_settings {
            if settings.is_empty() {
                continue;
            }
            out.push_str(&format!(
                "\n[map.style_settings.\"{}\"]\n",
                toml_escape(style)
            ));
            for (name, value) in settings {
                out.push_str(&format!(
                    "\"{}\" = {}\n",
                    toml_escape(name),
                    if *value { "true" } else { "false" }
                ));
            }
        }
        if !self.filters.is_empty() {
            out.push_str("\n[filters]\n");
            for (index, filter) in self.filters.iter().enumerate() {
                out.push_str(&format!(
                    "\"{index}\" = \"{}\"\n",
                    toml_escape(filter)
                ));
            }
        }
        if !self.recent_files.is_empty() {
            out.push_str("\n[recent]\n");
            for (index, path) in self.recent_files.iter().enumerate() {
                out.push_str(&format!(
                    "\"{index}\" = \"{}\"\n",
                    toml_escape(path)
                ));
            }
        }
        if !self.last_download_area.is_empty() {
            out.push_str("\n[download]\n");
            out.push_str(&format!(
                "last_area = \"{}\"\n",
                toml_escape(&self.last_download_area)
            ));
        }
        if self.remote_control_enabled
            || self.remote_control_port != 8111
            || !self.remote_control_allow.is_empty()
        {
            out.push_str("\n[remote]\n");
            out.push_str(&format!("enabled = {}\n", self.remote_control_enabled));
            out.push_str(&format!("port = {}\n", self.remote_control_port));
            if !self.remote_control_allow.is_empty() {
                out.push_str(&format!(
                    "allow = \"{}\"\n",
                    self.remote_control_allow.join(",")
                ));
            }
        }
        if self.upload_strategy != "single" || self.upload_chunk_size != 1000 {
            out.push_str("\n[upload]\n");
            out.push_str(&format!(
                "strategy = \"{}\"\n",
                toml_escape(&self.upload_strategy)
            ));
            out.push_str(&format!("chunk_size = {}\n", self.upload_chunk_size));
        }
        if !self.shortcut_overrides.is_empty() {
            out.push_str("\n[shortcuts]\n");
            for (index, line) in self.shortcut_overrides.iter().enumerate() {
                out.push_str(&format!(
                    "\"{index}\" = \"{}\"\n",
                    toml_escape(line)
                ));
            }
        }
        if !self.toolbar_order.is_empty() || !self.toolbar_hidden.is_empty() {
            out.push_str("\n[toolbar]\n");
            for (index, key) in self.toolbar_order.iter().enumerate() {
                out.push_str(&format!(
                    "\"order_{index}\" = \"{}\"\n",
                    toml_escape(key)
                ));
            }
            for (index, key) in self.toolbar_hidden.iter().enumerate() {
                out.push_str(&format!(
                    "\"hidden_{index}\" = \"{}\"\n",
                    toml_escape(key)
                ));
            }
        }
        if !self.menu_order.is_empty()
            || !self.menu_entries.is_empty()
            || !self.menu_hidden.is_empty()
        {
            out.push_str("\n[menu]\n");
            for (index, key) in self.menu_order.iter().enumerate() {
                out.push_str(&format!("\"order_{index}\" = \"{}\"\n", toml_escape(key)));
            }
            for (index, line) in self.menu_entries.iter().enumerate() {
                out.push_str(&format!("\"entries_{index}\" = \"{}\"\n", toml_escape(line)));
            }
            for (index, key) in self.menu_hidden.iter().enumerate() {
                out.push_str(&format!("\"hidden_{index}\" = \"{}\"\n", toml_escape(key)));
            }
        }
        if !self.window_geometry.is_empty() {
            out.push_str("\n[windows]\n");
            for (index, geometry) in self.window_geometry.iter().enumerate() {
                out.push_str(&format!(
                    "\"geometry_{index}\" = \"{}\"\n",
                    toml_escape(geometry)
                ));
            }
        }
        if !self.imagery_default.is_empty()
            || self.imagery_cache_tiles != 1024
            || self.imagery_tile_info
            || self.imagery_tile_bounds
            || !self.disabled_imagery.is_empty()
            || !self.enabled_imagery.is_empty()
            || !self.imagery_offsets.is_empty()
        {
            out.push_str("\n[imagery]\n");
            if !self.imagery_default.is_empty() {
                out.push_str(&format!(
                    "default = \"{}\"\n",
                    toml_escape(&self.imagery_default)
                ));
            }
            if self.imagery_cache_tiles != 1024 {
                out.push_str(&format!("cache_tiles = {}\n", self.imagery_cache_tiles));
            }
            if self.imagery_tile_info {
                out.push_str("tile_info = true\n");
            }
            if self.imagery_tile_bounds {
                out.push_str("tile_bounds = true\n");
            }
            for (index, name) in self.disabled_imagery.iter().enumerate() {
                out.push_str(&format!(
                    "\"disabled_{index}\" = \"{}\"\n",
                    toml_escape(name)
                ));
            }
            for (index, name) in self.enabled_imagery.iter().enumerate() {
                out.push_str(&format!(
                    "\"enabled_{index}\" = \"{}\"\n",
                    toml_escape(name)
                ));
            }
            for (index, (provider, offset)) in self.imagery_offsets.iter().enumerate() {
                out.push_str(&format!(
                    "\"offset_{index}\" = \"{}\"\n",
                    toml_escape(&format!("{provider}={offset}"))
                ));
            }
        }
        if !self.map_background.is_empty()
            || !self.selection_color.is_empty()
            || self.grid_visible
            || self.grid_spacing != 0.01
            || !self.grid_color.is_empty()
            || self.grid_origin_lat != 0.0
            || self.grid_origin_lon != 0.0
            || self.grid_engineering
            || self.grid_spacing_m != 100.0
            || self.grid_rotation != 0.0
            || self.ui_scale != 1.0
            || self.font_size != 9.0
            || !self.map_cursor.is_empty()
            || self.language != crate::i18n::SYSTEM_SETTING
            || self.text_direction != "auto"
            || self.frame_hud
            || !self.adaptive_detail
            || self.adaptive_drop_ms != 33.0
            || self.adaptive_drop_frames != 30
            || self.adaptive_recover_ms != 20.0
            || self.adaptive_recover_frames != 90
        {
            out.push_str("\n[display]\n");
            if !self.map_background.is_empty() {
                out.push_str(&format!(
                    "map_background = \"{}\"\n",
                    toml_escape(&self.map_background)
                ));
            }
            if !self.selection_color.is_empty() {
                out.push_str(&format!(
                    "selection_color = \"{}\"\n",
                    toml_escape(&self.selection_color)
                ));
            }
            out.push_str(&format!("grid_visible = {}\n", self.grid_visible));
            out.push_str(&format!("grid_spacing = {}\n", self.grid_spacing));
            if !self.grid_color.is_empty() {
                out.push_str(&format!(
                    "grid_color = \"{}\"\n",
                    toml_escape(&self.grid_color)
                ));
            }
            if self.grid_origin_lat != 0.0 {
                out.push_str(&format!("grid_origin_lat = {}\n", self.grid_origin_lat));
            }
            if self.grid_origin_lon != 0.0 {
                out.push_str(&format!("grid_origin_lon = {}\n", self.grid_origin_lon));
            }
            if self.grid_engineering {
                out.push_str("grid_engineering = true\n");
            }
            if self.grid_spacing_m != 100.0 {
                out.push_str(&format!("grid_spacing_m = {}\n", self.grid_spacing_m));
            }
            if self.grid_rotation != 0.0 {
                out.push_str(&format!("grid_rotation = {}\n", self.grid_rotation));
            }
            out.push_str(&format!("ui_scale = {}\n", self.ui_scale));
            out.push_str(&format!("font_size = {}\n", self.font_size));
            if !self.map_cursor.is_empty() {
                out.push_str(&format!(
                    "map_cursor = \"{}\"\n",
                    toml_escape(&self.map_cursor)
                ));
            }
            out.push_str(&format!("language = \"{}\"\n", toml_escape(&self.language)));
            if self.text_direction != "auto" {
                out.push_str(&format!(
                    "text_direction = \"{}\"\n",
                    toml_escape(&self.text_direction)
                ));
            }
            if self.frame_hud {
                out.push_str("frame_hud = true\n");
            }
            if !self.adaptive_detail {
                out.push_str("adaptive_detail = false\n");
            }
            if self.adaptive_drop_ms != 33.0 {
                out.push_str(&format!("adaptive_drop_ms = {}\n", self.adaptive_drop_ms));
            }
            if self.adaptive_drop_frames != 30 {
                out.push_str(&format!(
                    "adaptive_drop_frames = {}\n",
                    self.adaptive_drop_frames
                ));
            }
            if self.adaptive_recover_ms != 20.0 {
                out.push_str(&format!(
                    "adaptive_recover_ms = {}\n",
                    self.adaptive_recover_ms
                ));
            }
            if self.adaptive_recover_frames != 90 {
                out.push_str(&format!(
                    "adaptive_recover_frames = {}\n",
                    self.adaptive_recover_frames
                ));
            }
        }
        if !self.audio_player.is_empty()
            || self.audio_sync_offset != 0.0
            || !self.playhead_color.is_empty()
        {
            out.push_str("\n[audio]\n");
            if !self.audio_player.is_empty() {
                out.push_str(&format!(
                    "player = \"{}\"\n",
                    toml_escape(&self.audio_player)
                ));
            }
            if self.audio_sync_offset != 0.0 {
                out.push_str(&format!("sync_offset = {}\n", self.audio_sync_offset));
            }
            if !self.playhead_color.is_empty() {
                out.push_str(&format!(
                    "playhead_color = \"{}\"\n",
                    toml_escape(&self.playhead_color)
                ));
            }
        }
        if !self.tag_autocomplete || !self.recent_tags.is_empty() {
            out.push_str("\n[tagging]\n");
            if !self.tag_autocomplete {
                out.push_str("autocomplete = false\n");
            }
            for (index, tag) in self.recent_tags.iter().enumerate() {
                out.push_str(&format!(
                    "\"recent_{index}\" = \"{}\"\n",
                    toml_escape(tag)
                ));
            }
        }
        if self.preset_fill_default
            || !self.preset_sort_menu
            || !self.preset_search_in_tags
            || !self.preset_only_applicable
        {
            out.push_str("\n[presets]\n");
            if self.preset_fill_default {
                out.push_str("\"taggingpreset.fill-default-for-tagged-primitives\" = true\n");
            }
            if !self.preset_sort_menu {
                out.push_str("\"taggingpreset.sortvalues\" = false\n");
            }
            if !self.preset_search_in_tags {
                out.push_str("\"taggingpreset.dialog.search-in-tags\" = false\n");
            }
            if !self.preset_only_applicable {
                out.push_str(
                    "\"taggingpreset.dialog.only-applicable-to-selection\" = false\n",
                );
            }
        }
        if !self.disabled_validator_tests.is_empty() {
            out.push_str("\n[validator]\n");
            for (index, test) in self.disabled_validator_tests.iter().enumerate() {
                out.push_str(&format!(
                    "\"disabled_{index}\" = \"{}\"\n",
                    toml_escape(test)
                ));
            }
        }
        if !self.validator_severity.is_empty()
            || !self.disabled_checker_styles.is_empty()
            || !self.ignored_validator_errors.is_empty()
        {
            if self.disabled_validator_tests.is_empty() {
                out.push_str("\n[validator]\n");
            }
            for (index, override_line) in self.validator_severity.iter().enumerate() {
                out.push_str(&format!(
                    "\"severity_{index}\" = \"{}\"\n",
                    toml_escape(override_line)
                ));
            }
            for (index, id) in self.disabled_checker_styles.iter().enumerate() {
                out.push_str(&format!(
                    "\"checker_disabled_{index}\" = \"{}\"\n",
                    toml_escape(id)
                ));
            }
            for (index, key) in self.ignored_validator_errors.iter().enumerate() {
                out.push_str(&format!(
                    "\"ignored_{index}\" = \"{}\"\n",
                    toml_escape(key)
                ));
            }
        }
        if !self.plugins.is_empty() {
            out.push_str("\n[plugins]\n");
            for (id, enabled) in &self.plugins {
                out.push_str(&format!(
                    "\"{}\" = {}\n",
                    toml_escape(id),
                    if *enabled { "true" } else { "false" }
                ));
            }
        }
        for (plugin, settings) in &self.plugin_settings {
            out.push_str(&format!(
                "\n[plugins.settings.{}]\n",
                toml_table_key(plugin)
            ));
            for (key, value) in settings {
                out.push_str(&format!(
                    "\"{}\" = \"{}\"\n",
                    toml_escape(key),
                    toml_escape(value)
                ));
            }
        }
        if !self.plugin_trust.is_empty() {
            out.push_str("\n[plugin_trust]\n");
            for (path, hash) in &self.plugin_trust {
                out.push_str(&format!(
                    "\"{}\" = \"{}\"\n",
                    toml_escape(path),
                    toml_escape(hash)
                ));
            }
        }
        out.push_str("\n[backup]\n");
        out.push_str(&format!("enabled = {}\n", self.autosave_enabled));
        out.push_str(&format!(
            "interval = {}\n",
            self.autosave_interval_secs.max(10)
        ));
        out.push_str(&format!(
            "restore = \"{}\"\n",
            toml_escape(&self.session_restore)
        ));
        out
    }

    /// Parses the TOML subset written above, or the legacy `rosm-settings 1`
    /// file. Unknown keys and tables are ignored so the format can grow
    /// without breaking old files.
    pub fn parse(text: &str) -> Result<Self, String> {
        let first = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'));
        if first.is_some_and(|line| line.starts_with(HEADER)) {
            return Self::parse_legacy(text);
        }
        let mut settings = Self::default();
        let mut section = Section::Root;
        let mut style = String::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                let header = header.trim();
                section = if header == "ui" {
                    Section::Ui
                } else if header == "oauth" {
                    Section::Oauth
                } else if header == "server" {
                    Section::Server
                } else if header == "map" {
                    Section::Map
                } else if let Some(rest) = header.strip_prefix("map.style_settings.") {
                    style = toml_key(rest).unwrap_or_default();
                    Section::StyleSettings
                } else if header == "map.styles" {
                    Section::MapStyles
                } else if header == "filters" {
                    Section::Filters
                } else if header == "recent" {
                    Section::Recent
                } else if header == "download" {
                    Section::Download
                } else if header == "validator" {
                    Section::Validator
                } else if header == "plugins" {
                    Section::Plugins
                } else if let Some(rest) = header.strip_prefix("plugins.settings.") {
                    style = toml_key(rest).unwrap_or_default();
                    Section::PluginSettings
                } else if header == "upload" {
                    Section::Upload
                } else if header == "shortcuts" {
                    Section::Shortcuts
                } else if header == "toolbar" {
                    Section::Toolbar
                } else if header == "menu" {
                    Section::Menu
                } else if header == "windows" {
                    Section::Windows
                } else if header == "imagery" {
                    Section::Imagery
                } else if header == "display" {
                    Section::Display
                } else if header == "audio" {
                    Section::Audio
                } else if header == "remote" {
                    Section::Remote
                } else if header == "plugin_trust" {
                    Section::PluginTrust
                } else if header == "backup" {
                    Section::Backup
                } else if header == "tagging" {
                    Section::Tagging
                } else if header == "presets" {
                    Section::Presets
                } else {
                    Section::Unknown
                };
                continue;
            }
            let Some((key, value)) = split_toml_assignment(line) else {
                continue;
            };
            let key = toml_key(key).unwrap_or_default();
            match section {
                Section::Ui => match key.as_str() {
                    "theme" => {
                        if let Some(value) = toml_string(value) {
                            settings.theme = value;
                        }
                    }
                    "left_dock_open" => {
                        if let Some(value) = toml_bool(value) {
                            settings.left_dock_open = value;
                        }
                    }
                    "right_dock_open" => {
                        if let Some(value) = toml_bool(value) {
                            settings.right_dock_open = value;
                        }
                    }
                    "dialogs_hidden" => {
                        if let Some(value) = toml_bool(value) {
                            settings.dialogs_hidden = value;
                        }
                    }
                    "tags_section_open" => {
                        if let Some(value) = toml_bool(value) {
                            settings.tags_section_open = value;
                        }
                    }
                    "relations_section_open" => {
                        if let Some(value) = toml_bool(value) {
                            settings.relations_section_open = value;
                        }
                    }
                    "changesets_section_open" => {
                        if let Some(value) = toml_bool(value) {
                            settings.changesets_section_open = value;
                        }
                    }
                    "notes_section_open" => {
                        if let Some(value) = toml_bool(value) {
                            settings.notes_section_open = value;
                        }
                    }
                    "validator_section_open" => {
                        if let Some(value) = toml_bool(value) {
                            settings.validator_section_open = value;
                        }
                    }
                    "data_browser_open" => {
                        if let Some(value) = toml_bool(value) {
                            settings.data_browser_open = value;
                        }
                    }
                    "show_nodes" => {
                        if let Some(value) = toml_bool(value) {
                            settings.show_nodes = value;
                        }
                    }
                    "show_ways" => {
                        if let Some(value) = toml_bool(value) {
                            settings.show_ways = value;
                        }
                    }
                    "downloaded_boundaries" => {
                        if let Some(value) = toml_bool(value) {
                            settings.downloaded_boundaries = value;
                        }
                    }
                    "viewport_follow" => {
                        if let Some(value) = toml_bool(value) {
                            settings.viewport_follow = value;
                        }
                    }
                    _ => {}
                },
                Section::Oauth => {
                    if key == "use_defaults" {
                        if let Some(value) = toml_bool(value) {
                            settings.oauth_use_defaults = value;
                        }
                        continue;
                    }
                    let Some(value) = toml_string(value) else {
                        continue;
                    };
                    match key.as_str() {
                        "authorize_url" => settings.authorize_url = value,
                        "token_url" => settings.token_url = value,
                        "client_id" => settings.client_id = value,
                        "client_secret" => settings.client_secret = value,
                        "redirect_uri" => settings.redirect_uri = value,
                        "scope" => settings.scope = value,
                        "access_token" => settings.access_token = value,
                        "refresh_token" => settings.refresh_token = value,
                        _ => {}
                    }
                }
                Section::Server => match key.as_str() {
                    "api_url" => {
                        if let Some(value) = toml_string(value) {
                            settings.api_url = stored_api_url(&value);
                        }
                    }
                    "proxy_port" => {
                        if let Ok(value) = value.trim().parse::<u16>() {
                            settings.proxy_port = value;
                        }
                    }
                    "auth_method" => {
                        if let Some(value) = toml_string(value) {
                            settings.auth_method = value;
                        }
                    }
                    "auth_user" => {
                        if let Some(value) = toml_string(value) {
                            settings.auth_user = value;
                        }
                    }
                    "auth_password" => {
                        if let Some(value) = toml_string(value) {
                            settings.auth_password = value;
                        }
                    }
                    "overpass_url" => {
                        if let Some(value) = toml_string(value) {
                            settings.overpass_url = value;
                        }
                    }
                    "proxy_host" => {
                        if let Some(value) = toml_string(value) {
                            settings.proxy_host = value;
                        }
                    }
                    "proxy_user" => {
                        if let Some(value) = toml_string(value) {
                            settings.proxy_user = value;
                        }
                    }
                    "proxy_password" => {
                        if let Some(value) = toml_string(value) {
                            settings.proxy_password = value;
                        }
                    }
                    "proxy_noproxy" => {
                        if let Some(value) = toml_string(value) {
                            settings.proxy_noproxy = value;
                        }
                    }
                    _ => {}
                },
                Section::Map => match key.as_str() {
                    "style" => {
                        if let Some(value) = toml_string(value) {
                            settings.style = value;
                        }
                    }
                    "projection" => {
                        if let Some(value) = toml_string(value)
                            && crate::map::Projection::from_id(&value).is_some()
                        {
                            settings.projection = value.to_ascii_lowercase();
                        }
                    }
                    "area_fill_opacity" => {
                        if let Ok(value) = value.trim().parse::<f32>()
                            && value.is_finite()
                        {
                            settings.area_fill_opacity = value.clamp(0.0, 1.0);
                        }
                    }
                    _ => {}
                },
                Section::StyleSettings => {
                    if style.is_empty() || key.is_empty() {
                        continue;
                    }
                    if let Some(value) = toml_bool(value) {
                        settings
                            .style_settings
                            .entry(style.clone())
                            .or_default()
                            .insert(key, value);
                    }
                }
                Section::MapStyles => {
                    if let Some(value) = toml_string(value) {
                        settings.enabled_styles.push(value);
                    }
                }
                Section::Filters => {
                    if let Some(value) = toml_string(value) {
                        settings.filters.push(value);
                    }
                }
                Section::Recent => {
                    if let Some(value) = toml_string(value) {
                        settings.recent_files.push(value);
                    }
                }
                Section::Download => {
                    if key == "last_area"
                        && let Some(value) = toml_string(value)
                    {
                        settings.last_download_area = value;
                    }
                }
                Section::Validator => {
                    if key.starts_with("disabled_")
                        && let Some(value) = toml_string(value)
                    {
                        settings.disabled_validator_tests.push(value);
                    } else if key.starts_with("severity_")
                        && let Some(value) = toml_string(value)
                    {
                        settings.validator_severity.push(value);
                    } else if key.starts_with("checker_disabled_")
                        && let Some(value) = toml_string(value)
                    {
                        settings.disabled_checker_styles.push(value);
                    } else if key.starts_with("ignored_")
                        && let Some(value) = toml_string(value)
                    {
                        settings.ignored_validator_errors.push(value);
                    }
                }
                Section::Plugins => {
                    if let Some(enabled) = toml_bool(value) {
                        settings.plugins.insert(key, enabled);
                    }
                }
                Section::PluginSettings => {
                    if style.is_empty() {
                        continue;
                    }
                    if let Some(value) = toml_string(value)
                        && !key.is_empty()
                        && key.len() <= 128
                        && value.len() <= 4096
                    {
                        settings
                            .plugin_settings
                            .entry(style.clone())
                            .or_default()
                            .insert(key, value);
                    }
                }
                Section::PluginTrust => {
                    if let Some(hash) = toml_string(value)
                        && hash.len() == 64
                        && hash.chars().all(|c| c.is_ascii_hexdigit())
                    {
                        settings.plugin_trust.insert(key, hash.to_ascii_lowercase());
                    }
                }
                Section::Backup => match key.as_str() {
                    "enabled" => {
                        if let Some(value) = toml_bool(value) {
                            settings.autosave_enabled = value;
                        }
                    }
                    "interval" => {
                        if let Ok(value) = value.trim().parse::<u64>()
                            && value >= 10
                        {
                            settings.autosave_interval_secs = value;
                        }
                    }
                    "restore" => {
                        if let Some(value) = toml_string(value) {
                            settings.session_restore =
                                crate::autosave::RestorePolicy::from_key(&value)
                                    .key()
                                    .to_owned();
                        }
                    }
                    _ => {}
                },
                Section::Tagging => match key.as_str() {
                    "autocomplete" => {
                        if let Some(value) = toml_bool(value) {
                            settings.tag_autocomplete = value;
                        }
                    }
                    _ => {
                        if key.starts_with("recent_")
                            && let Some(value) = toml_string(value)
                            && settings.recent_tags.len() < crate::tags::TagSuggestions::MAX_RECENT
                        {
                            settings.recent_tags.push(value);
                        }
                    }
                },
                Section::Presets => match key.as_str() {
                    // The exact JOSM preference keys, so the file documents
                    // where each value comes from.
                    "taggingpreset.fill-default-for-tagged-primitives" => {
                        if let Some(value) = toml_bool(value) {
                            settings.preset_fill_default = value;
                        }
                    }
                    "taggingpreset.sortvalues" => {
                        if let Some(value) = toml_bool(value) {
                            settings.preset_sort_menu = value;
                        }
                    }
                    "taggingpreset.dialog.search-in-tags" => {
                        if let Some(value) = toml_bool(value) {
                            settings.preset_search_in_tags = value;
                        }
                    }
                    "taggingpreset.dialog.only-applicable-to-selection" => {
                        if let Some(value) = toml_bool(value) {
                            settings.preset_only_applicable = value;
                        }
                    }
                    _ => {}
                },
                Section::Remote => match key.as_str() {
                    "enabled" => {
                        if let Some(value) = toml_bool(value) {
                            settings.remote_control_enabled = value;
                        }
                    }
                    "port" => {
                        if let Some(value) = value.trim().parse::<u16>().ok() {
                            settings.remote_control_port = value;
                        }
                    }
                    "allow" => {
                        if let Some(value) = toml_string(value) {
                            settings.remote_control_allow = value
                                .split(',')
                                .map(str::trim)
                                .filter(|key| !key.is_empty())
                                .map(str::to_owned)
                                .collect();
                        }
                    }
                    _ => {}
                },
                Section::Upload => match key.as_str() {
                    "strategy" => {
                        if let Some(value) = toml_string(value) {
                            settings.upload_strategy = value;
                        }
                    }
                    "chunk_size" => {
                        if let Some(value) = value.trim().parse::<usize>().ok() {
                            settings.upload_chunk_size = value;
                        }
                    }
                    _ => {}
                },
                Section::Shortcuts => {
                    if let Some(value) = toml_string(value) {
                        settings.shortcut_overrides.push(value);
                    }
                }
                Section::Toolbar => {
                    if key.starts_with("order_")
                        && let Some(value) = toml_string(value)
                    {
                        settings.toolbar_order.push(value);
                    } else if key.starts_with("hidden_")
                        && let Some(value) = toml_string(value)
                    {
                        settings.toolbar_hidden.push(value);
                    }
                }
                Section::Menu => {
                    if key.starts_with("order_")
                        && let Some(value) = toml_string(value)
                    {
                        settings.menu_order.push(value);
                    } else if key.starts_with("entries_")
                        && let Some(value) = toml_string(value)
                    {
                        settings.menu_entries.push(value);
                    } else if key.starts_with("hidden_")
                        && let Some(value) = toml_string(value)
                    {
                        settings.menu_hidden.push(value);
                    }
                }
                Section::Windows => {
                    if key.starts_with("geometry_")
                        && let Some(value) = toml_string(value)
                    {
                        settings.window_geometry.push(value);
                    }
                }
                Section::Imagery => match key.as_str() {
                    "default" => {
                        if let Some(value) = toml_string(value) {
                            settings.imagery_default = value;
                        }
                    }
                    "cache_tiles" => {
                        if let Some(value) = value.trim().parse::<usize>().ok() {
                            settings.imagery_cache_tiles = value;
                        }
                    }
                    "tile_info" => {
                        if let Some(value) = toml_bool(value) {
                            settings.imagery_tile_info = value;
                        }
                    }
                    "tile_bounds" => {
                        if let Some(value) = toml_bool(value) {
                            settings.imagery_tile_bounds = value;
                        }
                    }
                    _ => {
                        if key.starts_with("disabled_")
                            && let Some(value) = toml_string(value)
                        {
                            settings.disabled_imagery.push(value);
                        } else if key.starts_with("enabled_")
                            && let Some(value) = toml_string(value)
                        {
                            settings.enabled_imagery.push(value);
                        } else if key.starts_with("offset_")
                            && let Some(value) = toml_string(value)
                            && let Some((provider, offset)) = value.split_once('=')
                        {
                            settings
                                .imagery_offsets
                                .insert(provider.to_owned(), offset.to_owned());
                        }
                    }
                },
                Section::Audio => match key.as_str() {
                    "player" => {
                        if let Some(value) = toml_string(value) {
                            settings.audio_player = value;
                        }
                    }
                    "sync_offset" => {
                        if let Ok(value) = value.trim().parse::<f64>()
                            && value.is_finite()
                        {
                            settings.audio_sync_offset = value;
                        }
                    }
                    "playhead_color" => {
                        if let Some(value) = toml_string(value) {
                            settings.playhead_color = value;
                        }
                    }
                    _ => {}
                },
                Section::Display => match key.as_str() {
                    "map_background" => {
                        if let Some(value) = toml_string(value) {
                            settings.map_background = value;
                        }
                    }
                    "selection_color" => {
                        if let Some(value) = toml_string(value) {
                            settings.selection_color = value;
                        }
                    }
                    "grid_visible" => {
                        if let Some(value) = toml_bool(value) {
                            settings.grid_visible = value;
                        }
                    }
                    "grid_spacing" => {
                        if let Some(value) = value.trim().parse::<f64>().ok() {
                            settings.grid_spacing = value;
                        }
                    }
                    "grid_color" => {
                        if let Some(value) = toml_string(value) {
                            settings.grid_color = value;
                        }
                    }
                    "grid_origin_lat" => {
                        if let Some(value) = value.trim().parse::<f64>().ok() {
                            settings.grid_origin_lat = value;
                        }
                    }
                    "grid_origin_lon" => {
                        if let Some(value) = value.trim().parse::<f64>().ok() {
                            settings.grid_origin_lon = value;
                        }
                    }
                    "grid_engineering" => {
                        if let Some(value) = toml_bool(value) {
                            settings.grid_engineering = value;
                        }
                    }
                    "grid_spacing_m" => {
                        if let Some(value) = value.trim().parse::<f64>().ok() {
                            settings.grid_spacing_m = value;
                        }
                    }
                    "grid_rotation" => {
                        if let Some(value) = value.trim().parse::<f64>().ok() {
                            settings.grid_rotation = value;
                        }
                    }
                    "ui_scale" => {
                        if let Some(value) = value.trim().parse::<f32>().ok() {
                            settings.ui_scale = value;
                        }
                    }
                    "font_size" => {
                        if let Some(value) = value.trim().parse::<f32>().ok() {
                            settings.font_size = value;
                        }
                    }
                    "map_cursor" => {
                        if let Some(value) = toml_string(value) {
                            settings.map_cursor = value;
                        }
                    }
                    "language" => {
                        if let Some(value) = toml_string(value) {
                            settings.language = value;
                        }
                    }
                    "text_direction" => {
                        if let Some(value) = toml_string(value) {
                            settings.text_direction = value;
                        }
                    }
                    "frame_hud" => {
                        if let Some(value) = toml_bool(value) {
                            settings.frame_hud = value;
                        }
                    }
                    "adaptive_detail" => {
                        if let Some(value) = toml_bool(value) {
                            settings.adaptive_detail = value;
                        }
                    }
                    "adaptive_drop_ms" => {
                        if let Some(value) = value.trim().parse::<f32>().ok() {
                            settings.adaptive_drop_ms = value;
                        }
                    }
                    "adaptive_drop_frames" => {
                        if let Some(value) = value.trim().parse::<u32>().ok() {
                            settings.adaptive_drop_frames = value;
                        }
                    }
                    "adaptive_recover_ms" => {
                        if let Some(value) = value.trim().parse::<f32>().ok() {
                            settings.adaptive_recover_ms = value;
                        }
                    }
                    "adaptive_recover_frames" => {
                        if let Some(value) = value.trim().parse::<u32>().ok() {
                            settings.adaptive_recover_frames = value;
                        }
                    }
                    _ => {}
                },
                Section::Root | Section::Unknown => {}
            }
        }
        Ok(settings)
    }

    /// The pre-TOML format: `rosm-settings 1` then flat `key=value` lines.
    fn parse_legacy(text: &str) -> Result<Self, String> {
        let mut settings = Self::default();
        let mut header = false;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix(HEADER) {
                let version = rest.trim();
                if version != VERSION {
                    return Err(format!("Unsupported settings version {version:?}"));
                }
                header = true;
                continue;
            }
            let (key, value) = line.split_once('=').unwrap_or((line, ""));
            match key.trim() {
                "authorize_url" => settings.authorize_url = value.to_owned(),
                "token_url" => settings.token_url = value.to_owned(),
                "client_id" => settings.client_id = value.to_owned(),
                "client_secret" => settings.client_secret = value.to_owned(),
                "redirect_uri" => settings.redirect_uri = value.to_owned(),
                "scope" => settings.scope = value.to_owned(),
                "access_token" => settings.access_token = value.to_owned(),
                "refresh_token" => settings.refresh_token = value.to_owned(),
                "style" => settings.style = value.to_owned(),
                other => {
                    let Some(rest) = other.strip_prefix("style_setting.") else {
                        continue;
                    };
                    let Some((style, name)) = rest.rsplit_once('.') else {
                        continue;
                    };
                    if style.is_empty() || name.is_empty() {
                        continue;
                    }
                    let parsed = match value.trim() {
                        "true" => true,
                        "false" => false,
                        _ => continue,
                    };
                    settings
                        .style_settings
                        .entry(style.to_owned())
                        .or_default()
                        .insert(name.to_owned(), parsed);
                }
            }
        }
        if !header {
            return Err("Not a ROSM settings file (missing the rosm-settings header)".to_owned());
        }
        Ok(settings)
    }

    /// `$ROSM_CONFIG_FILE`, else `$ROSM_SETTINGS_FILE`, else
    /// `$XDG_CONFIG_HOME/rosm/config.toml`, else
    /// `$HOME/.config/rosm/config.toml`.
    pub fn default_path() -> Option<PathBuf> {
        for variable in ["ROSM_CONFIG_FILE", "ROSM_SETTINGS_FILE"] {
            if let Ok(path) = std::env::var(variable) {
                if !path.trim().is_empty() {
                    return Some(PathBuf::from(path));
                }
            }
        }
        Some(config_dir()?.join("rosm").join("config.toml"))
    }

    /// The old `~/.config/rosm/settings` location, read once for migration.
    pub fn legacy_path() -> Option<PathBuf> {
        Some(config_dir()?.join("rosm").join("settings"))
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
        Self::parse(&text)
    }

    /// Writes the file with owner-only permissions (0600 on Unix), creating
    /// the directory as needed.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        Self::save_text(path, &self.to_text())
    }

    /// Writes raw configuration text (the Advanced tab's editor) with the
    /// same private-file permissions as [`Self::save`]. The caller validates
    /// it with [`Self::parse`] first.
    pub fn save_text(path: &Path, text: &str) -> Result<(), String> {
        write_private_atomic(path, text)
    }
}

/// Runs `f` while holding an exclusive lock on the lock file next to `path`,
/// so two ROSM instances sharing a config or session file cannot interleave
/// their writes. When the lock cannot be created (a read-only directory) `f`
/// still runs: the atomic rename below is what prevents a torn file.
fn with_file_lock<T>(path: &Path, f: impl FnOnce() -> T) -> T {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "rosm".to_owned());
    let lock_path = parent.join(format!(".{name}.lock"));
    match std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
    {
        Ok(file) => {
            let _ = file.lock();
            let result = f();
            let _ = file.unlock();
            result
        }
        Err(_) => f(),
    }
}

/// Writes `text` to `path` through a temporary file in the same directory and
/// an atomic rename, under a per-file lock. A reader never sees a half-written
/// config or session, and the file keeps the owner-only permissions.
pub fn write_private_atomic(path: &Path, text: &str) -> Result<(), String> {
    with_file_lock(path, || write_private_atomic_locked(path, text))
}

fn write_private_atomic_locked(path: &Path, text: &str) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("Could not create {}: {error}", parent.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "rosm".to_owned());
    let temporary = parent.join(format!(".{name}.tmp-{}", std::process::id()));
    let result = (|| -> Result<(), String> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary)
            .map_err(|error| format!("Could not write {}: {error}", temporary.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
        }
        file.write_all(text.as_bytes())
            .map_err(|error| format!("Could not write {}: {error}", temporary.display()))?;
        file.sync_all()
            .map_err(|error| format!("Could not write {}: {error}", temporary.display()))?;
        std::fs::rename(&temporary, path)
            .map_err(|error| format!("Could not replace {}: {error}", path.display()))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

/// The map background used before the black default. A stored value equal to
/// it came from the old default being persisted, not from a user choice, so it
/// is ignored when the settings are loaded.
pub fn is_legacy_default_background(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("#181c24")
}

/// `$XDG_CONFIG_HOME`, else `$HOME/.config`.
pub fn config_dir() -> Option<PathBuf> {
    std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })
}

/// Quotes a string for the TOML subset this module writes.
/// Stores an API URL in the config: the production default is omitted, any
/// other server is canonicalized (trailing `/0.6` and slash removed).
fn stored_api_url(raw: &str) -> String {
    let canonical = rosm_core::api::canonical_api_url(raw);
    if canonical == rosm_core::api::OSM_API_PRODUCTION {
        String::new()
    } else {
        canonical
    }
}

fn toml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{:04X}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out
}

/// Removes a `#` comment that is not inside a quoted string.
fn strip_toml_comment(value: &str) -> &str {
    let mut quoted = false;
    let mut escaped = false;
    for (index, ch) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '#' if !quoted => return value[..index].trim_end(),
            _ => {}
        }
    }
    value
}

/// Finds the first `=` outside a quoted key.
fn split_toml_assignment(line: &str) -> Option<(&str, &str)> {
    let mut quoted = false;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '=' if !quoted => {
                return Some((line[..index].trim(), line[index + 1..].trim()));
            }
            _ => {}
        }
    }
    None
}

/// A bare key or a quoted TOML key.
fn toml_key(key: &str) -> Option<String> {
    let key = key.trim();
    if key.starts_with('"') {
        toml_string(key)
    } else if key.is_empty() {
        None
    } else {
        Some(key.to_owned())
    }
}

/// A table-header key: bare when it is a simple name, quoted otherwise.
fn toml_table_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
    {
        key.to_owned()
    } else {
        format!("\"{}\"", toml_escape(key))
    }
}

/// A basic quoted TOML string, or `None` for another value type.
fn toml_string(value: &str) -> Option<String> {
    let value = strip_toml_comment(value).trim();
    let inner = value.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next()? {
            '\\' => out.push('\\'),
            '"' => out.push('"'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'u' => {
                let hex: String = chars.by_ref().take(4).collect();
                let code = u32::from_str_radix(&hex, 16).ok()?;
                out.push(char::from_u32(code)?);
            }
            _ => return None,
        }
    }
    Some(out)
}

fn toml_bool(value: &str) -> Option<bool> {
    match strip_toml_comment(value).trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// What the authorization server sent back to the redirect URI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RedirectResult {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
}

/// Decodes `%XX` escapes and `+` (form encoding) in a query value.
pub fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex_digit(bytes[index + 1]), hex_digit(bytes[index + 2])) {
                out.push(high << 4 | low);
                index += 3;
                continue;
            }
        }
        out.push(if bytes[index] == b'+' { b' ' } else { bytes[index] });
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The value of one ASCII hex digit, `None` for anything else.
pub(crate) fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Parses the first line of the redirect request:
/// `GET /oauth_authorization?code=abc&state=xyz HTTP/1.1`.
pub fn parse_redirect_request(line: &str) -> Result<RedirectResult, String> {
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    if method != "GET" {
        return Err(format!("Unexpected {method} request on the OAuth redirect"));
    }
    let query = target.split_once('?').map(|(_, query)| query).unwrap_or("");
    let mut result = RedirectResult::default();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = percent_decode(value);
        match key {
            "code" => result.code = Some(value),
            "state" => result.state = Some(value),
            "error" => result.error = Some(value),
            "error_description" if result.error.is_none() => result.error = Some(value),
            _ => {}
        }
    }
    Ok(result)
}

/// Splits `http://127.0.0.1:8111/path` into host, port and path.
pub fn parse_redirect_uri(uri: &str) -> Result<(String, u16, String), String> {
    let rest = uri
        .strip_prefix("http://")
        .ok_or_else(|| "The redirect URI must be an http:// address".to_owned())?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (
            host,
            port.parse::<u16>()
                .map_err(|_| format!("Bad port in redirect URI {uri:?}"))?,
        ),
        None => (authority, 80),
    };
    if host.is_empty() {
        return Err("The redirect URI has no host".to_owned());
    }
    Ok((host.to_owned(), port, format!("/{path}")))
}

/// A one-shot local HTTP listener for the OAuth redirect.
pub struct RedirectListener {
    /// The bound port, read by the tests that connect to the redirect URI.
    #[cfg_attr(not(test), allow(dead_code))]
    port: u16,
    receiver: Receiver<Result<RedirectResult, String>>,
    stop: Arc<AtomicBool>,
}

impl RedirectListener {
    /// Binds the redirect URI's host/port and waits for one request in the
    /// background. A port of 0 lets the OS choose (used by tests).
    pub fn start(redirect_uri: &str) -> Result<Self, String> {
        let (host, port, path) = parse_redirect_uri(redirect_uri)?;
        let listener = TcpListener::bind((host.as_str(), port)).map_err(|error| {
            format!("Could not listen on {host}:{port} for the OAuth redirect: {error}")
        })?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("Could not read the redirect address: {error}"))?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("Could not configure the redirect listener: {error}"))?;
        let (sender, receiver) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !thread_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let result = serve_redirect(stream, &path);
                        let _ = sender.send(result);
                        return;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(error) => {
                        let _ = sender.send(Err(format!(
                            "The OAuth redirect listener failed: {error}"
                        )));
                        return;
                    }
                }
            }
        });
        Ok(Self {
            port,
            receiver,
            stop,
        })
    }

    /// The bound port (the redirect URI may have asked for 0).
    #[cfg(test)]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The redirect result once the browser has visited the URI.
    pub fn try_recv(&self) -> Option<Result<RedirectResult, String>> {
        match self.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(
                "The OAuth redirect listener stopped without a request".to_owned(),
            )),
        }
    }
}

impl Drop for RedirectListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Escapes text that is embedded into the redirect page: the OAuth `error` /
/// `error_description` values and the request path come from the browser and
/// must never turn into markup.
fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// The complete HTML document shown in the browser after the OAuth redirect.
fn redirect_page(message: &str) -> String {
    format!(
        "<!DOCTYPE html>\n\
         <html lang=\"en\">\n\
         <head>\n\
         <meta charset=\"utf-8\">\n\
         <title>ROSM authorization</title>\n\
         </head>\n\
         <body>\n\
         <p>{}</p>\n\
         </body>\n\
         </html>\n",
        html_escape(message)
    )
}

/// Wraps `body` in a minimal HTTP/1.1 response. `Content-Length` is the byte
/// length of the whole body (never of a fragment inside it), so a browser
/// displays every byte including the closing markup.
fn http_response(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\
         \r\n\
         {body}",
        body.len()
    )
}

fn serve_redirect(mut stream: TcpStream, expected_path: &str) -> Result<RedirectResult, String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut request = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        let read = stream
            .read(&mut buffer)
            .map_err(|error| format!("Could not read the OAuth redirect request: {error}"))?;
        if read == 0 {
            break;
        }
        request.extend_from_slice(&buffer[..read]);
        if request.windows(4).any(|window| window == b"\r\n\r\n") || request.len() > 8192 {
            break;
        }
    }
    let text = String::from_utf8_lossy(&request);
    let line = text.lines().next().unwrap_or_default();
    let target = line.split_whitespace().nth(1).unwrap_or_default();
    let target_path = target.split_once('?').map(|(path, _)| path).unwrap_or(target);
    let result = if expected_path.is_empty() || expected_path == "/" || target_path == expected_path {
        parse_redirect_request(line)
    } else {
        Err(format!(
            "The OAuth redirect arrived on {target_path}, expected {expected_path}"
        ))
    };
    let (status, message) = match &result {
        Ok(RedirectResult { error: Some(error), .. }) => (
            "400 Bad Request",
            format!("Authorization failed: {error}. You can close this window."),
        ),
        Ok(_) => (
            "200 OK",
            "Authorization received. You can close this window and return to ROSM.".to_owned(),
        ),
        Err(error) => (
            "400 Bad Request",
            format!("{error}. You can close this window."),
        ),
    };
    let response = http_response(status, &redirect_page(&message));
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_preferences_use_josms_defaults_and_keys() {
        let defaults = SavedSettings::default();
        assert!(!defaults.preset_fill_default, "fill defaults is off in JOSM");
        assert!(defaults.preset_sort_menu);
        assert!(defaults.preset_search_in_tags);
        assert!(defaults.preset_only_applicable);
        let parsed = SavedSettings::parse(
            "[presets]\n\
             \"taggingpreset.fill-default-for-tagged-primitives\" = true\n\
             \"taggingpreset.dialog.search-in-tags\" = false\n",
        )
        .unwrap();
        assert!(parsed.preset_fill_default);
        assert!(!parsed.preset_search_in_tags);
        assert!(parsed.preset_sort_menu, "unset keys keep the default");
        assert!(parsed.preset_only_applicable);
        // A junk value is ignored instead of failing the whole file.
        let parsed = SavedSettings::parse("[presets]\n\"taggingpreset.sortvalues\" = maybe\n").unwrap();
        assert!(parsed.preset_sort_menu);
    }

    #[test]
    fn the_theme_defaults_to_following_the_system() {
        let settings = SavedSettings::default();
        assert_eq!(settings.theme, "system");
        assert!(settings.to_text().contains("theme = \"system\""));
    }

    #[test]
    fn settings_text_round_trips() {
        let settings = SavedSettings {
            autosave_enabled: false,
            autosave_interval_secs: 900,
            session_restore: "always".to_owned(),
            api_url: rosm_core::api::OSM_API_DEV_MASTER.to_owned(),
            oauth_use_defaults: false,
            authorize_url: "https://example.test/authorize".to_owned(),
            token_url: "https://example.test/token".to_owned(),
            client_id: "my id".to_owned(),
            client_secret: "s3cret".to_owned(),
            redirect_uri: "http://127.0.0.1:8111/oauth_authorization".to_owned(),
            scope: "read_prefs write_api".to_owned(),
            access_token: "access".to_owned(),
            refresh_token: "refresh".to_owned(),
            auth_method: "basic".to_owned(),
            auth_user: "mapper".to_owned(),
            auth_password: "hunter2".to_owned(),
            overpass_url: "https://overpass.example/api/interpreter".to_owned(),
            proxy_host: "proxy.example".to_owned(),
            proxy_port: 8080,
            proxy_user: "proxyuser".to_owned(),
            proxy_password: "proxypass".to_owned(),
            proxy_noproxy: "localhost".to_owned(),
            style: "builtin:Minimal".to_owned(),
            projection: "wgs84".to_owned(),
            area_fill_opacity: 0.35,
            enabled_styles: vec![
                "builtin:JOSM default".to_owned(),
                "builtin:Minimal".to_owned(),
            ],
            style_settings: BTreeMap::from([(
                "builtin:JOSM default".to_owned(),
                BTreeMap::from([
                    ("highway_labels".to_owned(), false),
                    ("hide_icons".to_owned(), true),
                ]),
            )]),
            theme: "light".to_owned(),
            left_dock_open: false,
            right_dock_open: true,
            dialogs_hidden: true,
            tags_section_open: false,
            relations_section_open: false,
            changesets_section_open: true,
            notes_section_open: true,
            validator_section_open: false,
            data_browser_open: true,
            show_nodes: false,
            show_ways: true,
            downloaded_boundaries: false,
            viewport_follow: true,
            frame_hud: true,
            adaptive_detail: false,
            adaptive_drop_ms: 40.0,
            adaptive_drop_frames: 12,
            adaptive_recover_ms: 18.5,
            adaptive_recover_frames: 70,
            tag_autocomplete: false,
            recent_tags: vec![
                "highway=residential".to_owned(),
                "name=Main street".to_owned(),
            ],
            filters: vec![
                "1|hide|0|building".to_owned(),
                "0|disable|1|highway".to_owned(),
            ],
            recent_files: vec![
                "/data/town.osm".to_owned(),
                "/data/village.osm".to_owned(),
            ],
            last_download_area: "51.0 7.0 52.0 8.0".to_owned(),
            disabled_validator_tests: vec!["Long segments".to_owned()],
            validator_severity: vec!["Crossing ways=warning".to_owned()],
            disabled_checker_styles: vec!["religion".to_owned()],
            ignored_validator_errors: vec!["Crossing ways | way 10 | crosses".to_owned()],
            plugins: BTreeMap::from([
                ("fixme-checker".to_owned(), true),
                ("oneway-arrows".to_owned(), false),
            ]),
            plugin_settings: BTreeMap::from([(
                "settings-commands".to_owned(),
                BTreeMap::from([
                    ("greeting".to_owned(), "Hello from WAT".to_owned()),
                    ("last-command".to_owned(), "greet".to_owned()),
                ]),
            )]),
            plugin_trust: BTreeMap::from([(
                "/plugins/guest.wasm".to_owned(),
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_owned(),
            )]),
            shortcut_overrides: vec!["open=Ctrl+Alt+J".to_owned()],
            toolbar_order: vec!["open".to_owned(), "save".to_owned(), "undo".to_owned()],
            toolbar_hidden: vec!["mirror".to_owned()],
            menu_order: vec!["help".to_owned(), "file".to_owned()],
            menu_entries: vec!["file=quit,open".to_owned()],
            menu_hidden: vec!["view".to_owned(), "file.save".to_owned()],
            window_geometry: vec!["layer_info=10.0,20.0,360.0,320.0".to_owned()],
            imagery_default: "https://tile.example/{z}/{x}/{y}.png".to_owned(),
            imagery_cache_tiles: 512,
            imagery_tile_info: true,
            imagery_tile_bounds: true,
            disabled_imagery: vec!["CyclOSM".to_owned()],
            enabled_imagery: vec!["Bing aerial imagery".to_owned()],
            imagery_offsets: BTreeMap::from([("standard".to_owned(), "12.5 -3".to_owned())]),
            map_background: "#102030".to_owned(),
            selection_color: "#ff8800".to_owned(),
            audio_player: "paplay".to_owned(),
            audio_sync_offset: 1.5,
            playhead_color: "#ff0055".to_owned(),
            grid_visible: true,
            grid_spacing: 0.02,
            grid_color: "#ffcc00".to_owned(),
            grid_origin_lat: 52.5,
            grid_origin_lon: 8.4,
            grid_engineering: true,
            grid_spacing_m: 25.0,
            grid_rotation: 12.5,
            ui_scale: 1.25,
            font_size: 16.0,
            map_cursor: "system".to_owned(),
            language: "de".to_owned(),
            text_direction: "rtl".to_owned(),
            upload_strategy: "chunked".to_owned(),
            upload_chunk_size: 250,
            remote_control_enabled: true,
            remote_control_port: 8112,
            remote_control_allow: vec!["load".to_owned(), "viewport".to_owned()],
            preset_fill_default: true,
            preset_sort_menu: false,
            preset_search_in_tags: false,
            preset_only_applicable: false,
        };
        let text = settings.to_text();
        assert!(text.contains("[ui]"), "{text}");
        assert!(text.contains("data_browser_open = true"), "{text}");
        assert!(text.contains("downloaded_boundaries = false"), "{text}");
        assert!(text.contains("viewport_follow = true"), "{text}");
        assert!(text.contains("[oauth]"), "{text}");
        assert!(text.contains("use_defaults = false"), "{text}");
        assert!(text.contains("[server]"), "{text}");
        assert!(
            text.contains("api_url = \"https://master.apis.dev.openstreetmap.org/api\""),
            "{text}"
        );
        assert!(text.contains("auth_method = \"basic\""), "{text}");
        assert!(text.contains("overpass_url = \"https://overpass.example/api/interpreter\""), "{text}");
        assert!(text.contains("proxy_port = 8080"), "{text}");
        assert!(text.contains("projection = \"wgs84\""), "{text}");
        assert!(text.contains("area_fill_opacity = 0.35"), "{text}");
        assert!(text.contains("\"offset_0\" = \"standard=12.5 -3\""), "{text}");
        assert!(text.contains("[map.styles]"), "{text}");
        assert!(text.contains("\"1\" = \"builtin:Minimal\""), "{text}");
        assert!(text.contains("[map.style_settings.\"builtin:JOSM default\"]"), "{text}");
        assert!(text.contains("[filters]"), "{text}");
        assert!(text.contains("[recent]"), "{text}");
        assert!(text.contains("[validator]"), "{text}");
        assert!(text.contains("[audio]"), "{text}");
        assert!(text.contains("player = \"paplay\""), "{text}");
        assert!(text.contains("sync_offset = 1.5"), "{text}");
        assert!(text.contains("playhead_color = \"#ff0055\""), "{text}");
        assert!(text.contains("\"severity_0\" = \"Crossing ways=warning\""), "{text}");
        assert!(text.contains("\"checker_disabled_0\" = \"religion\""), "{text}");
        assert!(text.contains("[plugins]"), "{text}");
        assert!(text.contains("\"fixme-checker\" = true"), "{text}");
        assert!(text.contains("\"oneway-arrows\" = false"), "{text}");
        assert!(
            text.contains("[plugins.settings.settings-commands]"),
            "{text}"
        );
        assert!(text.contains("\"greeting\" = \"Hello from WAT\""), "{text}");
        assert!(text.contains("[upload]"), "{text}");
        assert!(text.contains("chunk_size = 250"), "{text}");
        assert!(text.contains("[shortcuts]"), "{text}");
        assert!(text.contains("\"0\" = \"open=Ctrl+Alt+J\""), "{text}");
        assert!(text.contains("[toolbar]"), "{text}");
        assert!(text.contains("\"order_0\" = \"open\""), "{text}");
        assert!(text.contains("\"hidden_0\" = \"mirror\""), "{text}");
        assert!(text.contains("[imagery]"), "{text}");
        assert!(text.contains("cache_tiles = 512"), "{text}");
        assert!(text.contains("tile_info = true"), "{text}");
        assert!(text.contains("tile_bounds = true"), "{text}");
        assert!(text.contains("\"enabled_0\" = \"Bing aerial imagery\""), "{text}");
        assert!(text.contains("[display]"), "{text}");
        assert!(text.contains("grid_spacing = 0.02"), "{text}");
        assert!(text.contains("grid_color = \"#ffcc00\""), "{text}");
        assert!(text.contains("grid_origin_lat = 52.5"), "{text}");
        assert!(text.contains("grid_engineering = true"), "{text}");
        assert!(text.contains("grid_spacing_m = 25"), "{text}");
        assert!(text.contains("grid_rotation = 12.5"), "{text}");
        assert!(text.contains("font_size = 16"), "{text}");
        assert!(text.contains("map_cursor = \"system\""), "{text}");
        assert!(text.contains("frame_hud = true"), "{text}");
        assert!(text.contains("adaptive_detail = false"), "{text}");
        assert!(text.contains("adaptive_drop_ms = 40"), "{text}");
        assert!(text.contains("adaptive_drop_frames = 12"), "{text}");
        assert!(text.contains("adaptive_recover_ms = 18.5"), "{text}");
        assert!(text.contains("adaptive_recover_frames = 70"), "{text}");
        assert!(text.contains("[remote]"), "{text}");
        assert!(text.contains("port = 8112"), "{text}");
        assert!(text.contains("allow = \"load,viewport\""), "{text}");
        assert!(text.contains("[backup]"), "{text}");
        assert!(text.contains("interval = 900"), "{text}");
        assert!(text.contains("restore = \"always\""), "{text}");
        assert!(text.contains("[tagging]"), "{text}");
        assert!(text.contains("autocomplete = false"), "{text}");
        assert!(text.contains("\"recent_0\" = \"highway=residential\""), "{text}");
        assert!(text.contains("[presets]"), "{text}");
        assert!(
            text.contains("\"taggingpreset.fill-default-for-tagged-primitives\" = true"),
            "{text}"
        );
        assert!(text.contains("\"taggingpreset.sortvalues\" = false"), "{text}");
        assert!(
            text.contains("\"taggingpreset.dialog.search-in-tags\" = false"),
            "{text}"
        );
        assert!(
            text.contains("\"taggingpreset.dialog.only-applicable-to-selection\" = false"),
            "{text}"
        );
        assert_eq!(SavedSettings::parse(&text).unwrap(), settings);
    }

    #[test]
    fn rendering_defaults_stay_out_of_the_config_and_bad_values_are_ignored() {
        let text = SavedSettings::default().to_text();
        assert!(!text.contains("frame_hud"), "{text}");
        assert!(!text.contains("adaptive_"), "{text}");
        assert!(!text.contains("map_cursor"), "{text}");
        let parsed = SavedSettings::parse(
            "[display]\nframe_hud = maybe\nadaptive_detail = false\n\
             adaptive_drop_ms = wide\nadaptive_drop_frames = -3\n",
        )
        .unwrap();
        assert!(!parsed.frame_hud, "a bad boolean keeps the default");
        assert!(!parsed.adaptive_detail);
        assert_eq!(parsed.adaptive_drop_ms, 33.0);
        assert_eq!(parsed.adaptive_drop_frames, 30);
    }

    #[test]
    fn the_map_cursor_preference_round_trips() {
        let mut settings = SavedSettings::default();
        settings.map_cursor = "system".to_owned();
        let text = settings.to_text();
        assert!(text.contains("[display]"), "{text}");
        assert!(text.contains("map_cursor = \"system\""), "{text}");
        assert_eq!(SavedSettings::parse(&text).unwrap().map_cursor, "system");
        // An empty value means the default and is not written at all.
        assert!(!SavedSettings::default().to_text().contains("map_cursor"));
    }

    #[test]
    fn text_direction_is_persisted_only_when_forced() {
        assert!(!SavedSettings::default().to_text().contains("text_direction"));
        let settings = SavedSettings {
            text_direction: "rtl".to_owned(),
            ..SavedSettings::default()
        };
        let text = settings.to_text();
        assert!(text.contains("text_direction = \"rtl\""), "{text}");
        assert_eq!(
            SavedSettings::parse(&text).unwrap().text_direction,
            "rtl"
        );
        // An unknown value parses back as "follow the language".
        assert_eq!(
            crate::i18n::DirectionPreference::from_setting("sideways"),
            crate::i18n::DirectionPreference::Auto
        );
    }

    #[test]
    fn plugin_settings_use_a_quoted_table_key_when_needed() {
        let mut settings = SavedSettings::default();
        settings.plugin_settings.insert(
            "com.example.guest".to_owned(),
            BTreeMap::from([("greeting".to_owned(), "hi".to_owned())]),
        );
        let text = settings.to_text();
        assert!(
            text.contains("[plugins.settings.\"com.example.guest\"]"),
            "{text}"
        );
        let parsed = SavedSettings::parse(&text).unwrap();
        assert_eq!(
            parsed.plugin_settings["com.example.guest"]["greeting"],
            "hi"
        );
    }

    #[test]
    fn server_access_fields_apply_to_the_dialog() {
        let settings = SavedSettings {
            auth_method: "basic".to_owned(),
            auth_user: "mapper".to_owned(),
            auth_password: "hunter2".to_owned(),
            overpass_url: "https://overpass.example/api/interpreter".to_owned(),
            proxy_host: "proxy.example".to_owned(),
            proxy_port: 8080,
            proxy_user: "proxyuser".to_owned(),
            proxy_password: "proxypass".to_owned(),
            proxy_noproxy: "localhost,127.0.0.1".to_owned(),
            ..SavedSettings::default()
        };
        assert!(settings.uses_basic_auth());
        assert_eq!(settings.proxy_url().as_deref(), Some("proxy.example:8080"));

        let mut dialog = crate::services::SettingsDialog::default();
        settings.apply_to_dialog(&mut dialog);
        assert_eq!(dialog.auth_method, "basic");
        assert_eq!(dialog.auth_user, "mapper");
        assert_eq!(dialog.auth_password, "hunter2");
        assert_eq!(dialog.overpass_url, "https://overpass.example/api/interpreter");
        assert_eq!(dialog.proxy_host, "proxy.example");
        assert_eq!(dialog.proxy_port, "8080");
        assert_eq!(dialog.proxy_noproxy, "localhost,127.0.0.1");

        let round_trip = SavedSettings::from_dialog(&dialog, None);
        assert_eq!(round_trip.auth_method, "basic");
        assert_eq!(round_trip.proxy_port, 8080);
        assert_eq!(round_trip.auth_password, "hunter2");

        assert_eq!(SavedSettings::default().proxy_url(), None);
    }

    #[test]
    fn raw_configuration_text_is_written_verbatim() {
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-raw-settings-{}.txt",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        SavedSettings::save_text(&path, "[ui]\ntheme = \"light\"\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[ui]\ntheme = \"light\"\n"
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_data_browser_is_hidden_by_default_and_can_be_turned_on() {
        assert!(!SavedSettings::default().data_browser_open);
        let parsed = SavedSettings::parse("[ui]\ndata_browser_open = true\n").unwrap();
        assert!(parsed.data_browser_open);
        let parsed = SavedSettings::parse("[ui]\ndata_browser_open = nope\n").unwrap();
        assert!(!parsed.data_browser_open);
    }

    #[test]
    fn plugin_trust_round_trips_and_ignores_malformed_hashes() {
        let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let text = format!(
            "[plugin_trust]\n\"/home/x/guest.wasm\" = \"{digest}\"\n\"/home/x/short.wasm\" = \"abc\"\n"
        );
        let parsed = SavedSettings::parse(&text).unwrap();
        assert_eq!(parsed.plugin_trust["/home/x/guest.wasm"], digest);
        assert!(!parsed.plugin_trust.contains_key("/home/x/short.wasm"));
        let settings = SavedSettings {
            plugin_trust: parsed.plugin_trust,
            ..SavedSettings::default()
        };
        let text = settings.to_text();
        assert!(text.contains("[plugin_trust]"), "{text}");
        assert_eq!(SavedSettings::parse(&text).unwrap(), settings);
        assert!(SavedSettings::default().plugin_trust.is_empty());
    }

    #[test]
    fn plugin_preferences_round_trip_and_ignore_bad_values() {
        let text =
            "[plugins]\n\"fixme-checker\" = true\n\"oneway-arrows\" = false\n\"broken\" = maybe\n";
        let parsed = SavedSettings::parse(text).unwrap();
        assert!(parsed.plugins["fixme-checker"]);
        assert!(!parsed.plugins["oneway-arrows"]);
        assert!(!parsed.plugins.contains_key("broken"));
        let settings = SavedSettings {
            plugins: parsed.plugins,
            ..SavedSettings::default()
        };
        assert_eq!(SavedSettings::parse(&settings.to_text()).unwrap(), settings);
        assert!(SavedSettings::default().plugins.is_empty());
    }

    #[test]
    fn dock_section_visibility_round_trips() {
        let defaults = SavedSettings::default();
        assert!(defaults.left_dock_open, "layers shown");
        assert!(defaults.tags_section_open, "tags shown");
        assert!(defaults.relations_section_open, "relations shown");
        assert!(!defaults.changesets_section_open);
        let text = "[ui]\nleft_dock_open = false\ntags_section_open = false\n\
                    relations_section_open = true\n\
                    changesets_section_open = true\nnotes_section_open = true\n\
                    validator_section_open = true\n";
        let parsed = SavedSettings::parse(text).unwrap();
        assert!(!parsed.left_dock_open);
        assert!(!parsed.tags_section_open);
        assert!(parsed.relations_section_open);
        assert!(parsed.changesets_section_open);
        assert!(parsed.notes_section_open);
        assert!(parsed.validator_section_open);
    }

    #[test]
    fn values_with_quotes_and_newlines_survive_toml_escaping() {
        let settings = SavedSettings {
            client_id: "a \"quoted\" id".to_owned(),
            access_token: "line1\nline2\\tail".to_owned(),
            ..SavedSettings::default()
        };
        let text = settings.to_text();
        assert_eq!(SavedSettings::parse(&text).unwrap(), settings);
    }

    #[test]
    fn style_setting_overrides_round_trip_and_reject_bad_values() {
        let settings = SavedSettings::parse(
            "[map.style_settings.\"builtin:Minimal\"]\n\
             hide_icons = false\n\
             bogus = maybe\n\
             \n\
             [map.style_settings.\"file:/tmp/my.style.name.mapcss\"]\n\
             alt = true\n",
        )
        .unwrap();
        assert_eq!(
            settings.style_settings["builtin:Minimal"].get("hide_icons"),
            Some(&false)
        );
        assert_eq!(
            settings.style_settings["file:/tmp/my.style.name.mapcss"].get("alt"),
            Some(&true)
        );
        assert!(!settings.style_settings["builtin:Minimal"].contains_key("bogus"));
        let map = settings.style_setting_map();
        let mut copy = SavedSettings::default();
        copy.set_style_setting_map(&map);
        assert_eq!(copy.style_settings, settings.style_settings);
    }

    #[test]
    fn the_legacy_key_value_file_still_loads() {
        let settings = SavedSettings::parse(
            "rosm-settings 1\n\
             client_id=abc\n\
             style=builtin:Minimal\n\
             style_setting.builtin:Minimal.hide_icons=false\n",
        )
        .unwrap();
        assert_eq!(settings.client_id, "abc");
        assert_eq!(settings.style, "builtin:Minimal");
        assert_eq!(
            settings.style_settings["builtin:Minimal"].get("hide_icons"),
            Some(&false)
        );
        let error = SavedSettings::parse("rosm-settings 9\n").unwrap_err();
        assert!(error.contains("version"), "{error}");
    }

    #[test]
    fn unknown_keys_tables_and_values_are_ignored() {
        let settings = SavedSettings::parse(
            "[ui]\n\
             theme = \"light\" # comment\n\
             future = true\n\
             \n\
             [future]\n\
             thing = \"ignored\"\n",
        )
        .unwrap();
        assert_eq!(settings.theme, "light");
        assert_eq!(settings.client_id, "");
    }

    #[test]
    fn saving_writes_an_owner_only_file() {
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-settings-{}.txt",
            std::process::id()
        ));
        let settings = SavedSettings {
            client_id: "id".to_owned(),
            access_token: "token".to_owned(),
            ..SavedSettings::default()
        };
        settings.save(&path).unwrap();
        assert_eq!(SavedSettings::load(&path).unwrap(), settings);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_dialog_and_the_saved_settings_share_the_fields() {
        let mut dialog = SettingsDialog {
            client_id: "id".to_owned(),
            scope: "read_prefs".to_owned(),
            refresh_token: "refresh".to_owned(),
            ..SettingsDialog::default()
        };
        let saved = SavedSettings::from_dialog(&dialog, Some("access"));
        assert_eq!(saved.access_token, "access");
        dialog.client_id.clear();
        dialog.scope.clear();
        dialog.refresh_token.clear();
        saved.apply_to_dialog(&mut dialog);
        assert_eq!(dialog.client_id, "id");
        assert_eq!(dialog.scope, "read_prefs");
        assert_eq!(dialog.refresh_token, "refresh");
        // The redirect URI default is kept when the file has none.
        assert_eq!(dialog.redirect_uri, "http://127.0.0.1:8111/oauth_authorization");
    }

    #[test]
    fn redirect_requests_are_parsed_and_decoded() {
        let result =
            parse_redirect_request("GET /oauth_authorization?code=a%2Bb&state=x%201 HTTP/1.1")
                .unwrap();
        assert_eq!(result.code.as_deref(), Some("a+b"));
        assert_eq!(result.state.as_deref(), Some("x 1"));
        let result = parse_redirect_request(
            "GET /oauth_authorization?error=access_denied&error_description=no HTTP/1.1",
        )
        .unwrap();
        assert_eq!(result.error.as_deref(), Some("access_denied"));
        assert!(parse_redirect_request("POST / HTTP/1.1").is_err());
    }

    #[test]
    fn redirect_uris_split_into_host_port_and_path() {
        assert_eq!(
            parse_redirect_uri("http://127.0.0.1:8111/oauth_authorization").unwrap(),
            (
                "127.0.0.1".to_owned(),
                8111,
                "/oauth_authorization".to_owned()
            )
        );
        assert_eq!(
            parse_redirect_uri("http://localhost/cb").unwrap(),
            ("localhost".to_owned(), 80, "/cb".to_owned())
        );
        assert!(parse_redirect_uri("https://example.test/cb").is_err());
    }

    #[test]
    fn the_listener_receives_the_code_from_a_redirect() {
        let listener =
            RedirectListener::start("http://127.0.0.1:0/oauth_authorization").unwrap();
        let port = listener.port();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .write_all(
                b"GET /oauth_authorization?code=the-code&state=the-state HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            )
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(response.contains("Authorization received"));
        let mut result = None;
        for _ in 0..100 {
            if let Some(value) = listener.try_recv() {
                result = Some(value);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let result = result.expect("the listener answers").unwrap();
        assert_eq!(result.code.as_deref(), Some("the-code"));
        assert_eq!(result.state.as_deref(), Some("the-state"));
    }

    /// Sends `request` to a fresh redirect listener and splits the raw answer
    /// into its header block and body exactly as a browser reads it.
    fn raw_redirect_response(request: &str) -> (String, String) {
        let listener = RedirectListener::start("http://127.0.0.1:0/oauth_authorization").unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", listener.port())).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
            .split_once("\r\n\r\n")
            .map(|(head, body)| (head.to_owned(), body.to_owned()))
            .expect("the response has a header/body separator")
    }

    /// The `Content-Length` a browser honours.
    fn content_length(head: &str) -> usize {
        head.lines()
            .find_map(|line| line.strip_prefix("Content-Length: "))
            .expect("the response declares its length")
            .trim()
            .parse()
            .unwrap()
    }

    #[test]
    fn the_authorization_response_page_is_complete() {
        let (head, body) = raw_redirect_response(
            "GET /oauth_authorization?code=the-code&state=the-state HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        assert_eq!(content_length(&head), body.len(), "{body}");
        assert!(
            body.contains("Authorization received. You can close this window and return to ROSM."),
            "{body}"
        );
        assert!(body.trim_end().ends_with("</html>"), "{body}");
    }

    #[test]
    fn a_non_ascii_error_page_is_complete_and_escapes_markup() {
        // A browser can send anything in the query: non-ASCII text (so the
        // declared length must count bytes, not characters) and HTML markup.
        let (head, body) = raw_redirect_response(
            "GET /oauth_authorization?error=caf%C3%A9%20%3Cb%3E&state=x HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(head.starts_with("HTTP/1.1 400 Bad Request"), "{head}");
        assert_eq!(content_length(&head), body.len(), "{body}");
        assert!(
            body.contains("Authorization failed: café &lt;b&gt;."),
            "{body}"
        );
        assert!(
            !body.contains("<b>"),
            "the query text must not become markup: {body}"
        );
        assert!(body.contains("You can close this window."), "{body}");
        assert!(body.trim_end().ends_with("</html>"), "{body}");
    }

    #[test]
    fn percent_decoding_never_slices_inside_a_character() {
        // A `%` in front of a multi-byte character used to slice the string at
        // a non-boundary byte and panic.
        assert_eq!(percent_decode("%€"), "%€");
        assert_eq!(percent_decode("%aé"), "%aé");
        assert_eq!(percent_decode("%é€"), "%é€");
        // The ordinary cases still decode.
        assert_eq!(percent_decode("%7Bz%7D"), "{z}");
        assert_eq!(percent_decode("a%2"), "a%2");
    }

    #[test]
    fn corrupt_audio_and_plugin_sections_keep_their_defaults() {
        let text = "[audio]\n\
                    player = \"/no/such/player\"\n\
                    sync_offset = NaN\n\
                    playhead_color = 12\n\
                    [plugins]\n\
                    \"päth/guest\" = maybe\n\
                    \"enabled-one\" = true\n\
                    [plugins.settings.\"päth/guest\"]\n\
                    greeting = \"héllo\"\n";
        let parsed = SavedSettings::parse(text).unwrap();
        // A non-finite offset is ignored, an unknown player path is kept as a
        // preference (it falls back at playback), a non-bool plugin choice and
        // a non-string colour are dropped.
        assert_eq!(parsed.audio_sync_offset, 0.0);
        assert_eq!(parsed.audio_player, "/no/such/player");
        assert_eq!(parsed.playhead_color, "");
        assert!(!parsed.plugins.contains_key("päth/guest"));
        assert!(parsed.plugins["enabled-one"]);
        assert_eq!(parsed.plugin_settings["päth/guest"]["greeting"], "héllo");

        // The surviving values write back and parse again.
        let again = SavedSettings::parse(&parsed.to_text()).unwrap();
        assert_eq!(again.audio_sync_offset, 0.0);
        assert_eq!(again.plugin_settings["päth/guest"]["greeting"], "héllo");
        assert!(again.plugins["enabled-one"]);
    }
}
