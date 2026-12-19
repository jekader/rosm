//! The tabbed Preferences window.
//!
//! JOSM's Preferences is a large tree of tabs; this is the reduced ROSM shell
//! with the tabs that map onto settings the app really has: Display, Map
//! style, Rendering, Presets, Imagery, Projection, Server (the OAuth2
//! account), Remote control, Shortcuts, Validator, Plugins, Backup and
//! Advanced.
//! Every change applies immediately and is persisted through the same config
//! file as the rest of the UI state, like the existing View toggles.
//!
//! The tab search is plain data ([`PreferencesTab::matches`]) so it can be
//! tested without a window.

use egui::{RichText, TextEdit};

use super::ThemeMode;
use super::shortcuts::Command;
use super::theme;
use super::styles::select_style;
use super::{DockSection, services};
use crate::app::RosmApp;
use crate::cursor::MapCursorMode;
use crate::i18n::{self, Language};

/// One page of the Preferences dialog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreferencesTab {
    #[default]
    Display,
    MapStyle,
    Rendering,
    Audio,
    Presets,
    Imagery,
    Projection,
    Server,
    RemoteControl,
    Shortcuts,
    Menu,
    Validator,
    Plugins,
    Backup,
    Advanced,
}

impl PreferencesTab {
    pub const ALL: [Self; 15] = [
        Self::Display,
        Self::MapStyle,
        Self::Rendering,
        Self::Audio,
        Self::Presets,
        Self::Imagery,
        Self::Projection,
        Self::Server,
        Self::RemoteControl,
        Self::Shortcuts,
        Self::Menu,
        Self::Validator,
        Self::Plugins,
        Self::Backup,
        Self::Advanced,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Display => "Display",
            Self::MapStyle => "Map style",
            Self::Rendering => "Rendering",
            Self::Audio => "Audio",
            Self::Presets => "Presets",
            Self::Imagery => "Imagery",
            Self::Projection => "Projection",
            Self::Server => "Server",
            Self::RemoteControl => "Remote control",
            Self::Shortcuts => "Shortcuts",
            Self::Menu => "Menu",
            Self::Validator => "Validator",
            Self::Plugins => "Plugins",
            Self::Backup => "Backup",
            Self::Advanced => "Advanced",
        }
    }

    /// Extra words the search box matches in addition to the label.
    pub fn keywords(self) -> &'static str {
        match self {
            Self::Display => "appearance theme dark light colours colors nodes ways dock panel layout",
            Self::MapStyle => "mapcss map paint style stylesheet rendering",
            Self::Rendering => {
                "rendering frame hud fps adaptive detail lod level performance smooth \
                 threshold hysteresis vertices"
            }
            Self::Audio => {
                "audio sound player playback paplay aplay sync offset play head playhead colour color"
            }
            Self::Presets => "preset tagging tags xml sources manage groups",
            Self::Imagery => "imagery tiles providers cache wms tms background layers default",
            Self::Projection => "projection mercator wgs84 epsg 3857 4326 coordinates map view",
            Self::Server => "osm api oauth oauth2 token account server endpoint login",
            Self::RemoteControl => "remote control http port 8111 endpoint",
            Self::Shortcuts => "keyboard keys key bindings hotkeys commands",
            Self::Menu => "menu bar entries reorder show hide top level",
            Self::Validator => "validation tests checks errors warnings enable disable ignore",
            Self::Plugins => {
                "plugin plugins extension extensions module modules compiled wasm built-in builtin"
            }
            Self::Backup => {
                "backup autosave autosaving crash recovery session restore interval directory"
            }
            Self::Advanced => "config configuration file paths raw environment advanced",
        }
    }

    /// Whether the tab label or its keywords contain the search text.
    pub fn matches(self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        self.label().to_lowercase().contains(&query)
            || self.keywords().contains(&query)
    }

    /// The tab named by a script keyword or its label, ignoring case.
    pub fn from_key(key: &str) -> Option<Self> {
        let key = key.trim().to_lowercase();
        Self::ALL.into_iter().find(|tab| {
            tab.label().to_lowercase() == key
                || match (tab, key.as_str()) {
                    (Self::Display, "ui" | "appearance" | "theme") => true,
                    (Self::MapStyle, "map" | "style" | "styles" | "mapcss") => true,
                    (
                        Self::Rendering,
                        "performance" | "hud" | "fps" | "adaptive" | "lod" | "detail",
                    ) => true,
                    (
                        Self::Audio,
                        "audio" | "sound" | "player" | "paplay" | "aplay" | "playhead"
                        | "sync",
                    ) => true,
                    (Self::Presets, "preset" | "presets" | "tagging" | "tags") => true,
                    (Self::Imagery, "imagery" | "tiles" | "provider" | "cache" | "background") => true,
                    (Self::Projection, "projection" | "mercator" | "wgs84" | "epsg") => true,
                    (Self::Server, "oauth" | "account" | "osm") => true,
                    (Self::RemoteControl, "remote" | "http") => true,
                    (Self::Shortcuts, "keys" | "keyboard" | "commands") => true,
                    (Self::Menu, "menu" | "menubar" | "entries" | "reorder") => true,
                    (Self::Validator, "validation" | "checks" | "tests" | "errors") => true,
                    (
                        Self::Plugins,
                        "plugin" | "plugins" | "extension" | "extensions" | "modules" | "wasm",
                    ) => true,
                    (
                        Self::Backup,
                        "backup" | "autosave" | "recovery" | "session" | "restore",
                    ) => true,
                    (Self::Advanced, "config" | "configuration") => true,
                    _ => false,
                }
        })
    }
}

/// The Preferences dialog's transient state.
#[derive(Clone, Debug)]
pub struct PreferencesState {
    pub open: bool,
    pub tab: PreferencesTab,
    /// The tab search field.
    pub search: String,
    /// One-shot vertical scroll offset for the tab body, in points, set by the
    /// `preferences-scroll` script command and consumed by the next frame.
    pub scroll: Option<f32>,
    /// The Shortcuts tab's own filter.
    pub shortcut_filter: String,
    /// The command currently recording a new key combination.
    pub rebinding: Option<Command>,
    /// The Presets tab's catalog filter.
    pub preset_filter: String,
    /// The Imagery tab's cache-size field.
    pub imagery_cache: String,
    /// Display tab drafts: colour hex values, grid spacing and UI scale.
    pub background_hex: String,
    pub selection_hex: String,
    pub playhead_hex: String,
    pub grid_spacing: String,
    pub grid_color_hex: String,
    pub grid_origin_lat: String,
    pub grid_origin_lon: String,
    pub grid_engineering: bool,
    pub grid_spacing_m: String,
    pub grid_rotation: String,
    pub ui_scale: String,
    pub font_size: String,
    pub language: String,
    /// Direction draft: `auto`, `ltr` or `rtl`.
    pub direction: String,
    /// The Advanced tab's raw configuration text and whether it was loaded.
    pub config_text: String,
    pub config_loaded: bool,
    /// Last save or apply message.
    pub message: Option<String>,
    pub error: Option<String>,
    /// The settings as they were when the dialog opened; Cancel restores them.
    pub snapshot: Option<crate::settings::SavedSettings>,
}

impl Default for PreferencesState {
    fn default() -> Self {
        Self {
            open: false,
            tab: PreferencesTab::Display,
            search: String::new(),
            scroll: None,
            shortcut_filter: String::new(),
            rebinding: None,
            preset_filter: String::new(),
            imagery_cache: "1024".to_owned(),
            background_hex: String::new(),
            selection_hex: String::new(),
            playhead_hex: String::new(),
            grid_spacing: String::new(),
            grid_color_hex: String::new(),
            grid_origin_lat: String::new(),
            grid_origin_lon: String::new(),
            grid_engineering: false,
            grid_spacing_m: String::new(),
            grid_rotation: String::new(),
            ui_scale: "1.0".to_owned(),
            font_size: "9.0".to_owned(),
            language: crate::i18n::SYSTEM_SETTING.to_owned(),
            direction: "auto".to_owned(),
            config_text: String::new(),
            config_loaded: false,
            message: None,
            error: None,
            snapshot: None,
        }
    }
}

/// The tabs that remain after applying the search box.
pub fn visible_tabs(query: &str) -> Vec<PreferencesTab> {
    PreferencesTab::ALL
        .into_iter()
        .filter(|tab| tab.matches(query))
        .collect()
}

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.shell.preferences.open {
        return;
    }
    let tr = app.shell.language;
    let mut close = false;
    let mut cancel = false;
    let id = egui::Id::unique("preferences_dialog");
    let area = egui::Modal::default_area(id).fade_in(false);
    egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
        ui.set_min_width(560.0);
        ui.heading(tr.t("Preferences"));
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.label(RichText::new(tr.t("Find")).weak());
            ui.add(
                TextEdit::singleline(&mut app.shell.preferences.search)
                    .desired_width(260.0)
                    .hint_text(tr.t("tab, setting or keyword")),
            );
            if !app.shell.preferences.search.is_empty() && ui.button(tr.t("Clear")).clicked() {
                app.shell.preferences.search.clear();
            }
        });
        ui.add_space(2.0);

        let query = app.shell.preferences.search.clone();
        let visible = visible_tabs(&query);
        if visible.is_empty() {
            ui.label(
                RichText::new(format!("{} {query:?}.", tr.t("No preference tab matches")))
                    .color(ui.visuals().error_fg_color),
            );
        } else {
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                for tab in visible {
                    ui.selectable_value(&mut app.shell.preferences.tab, tab, tr.t(tab.label()));
                }
            });
            ui.separator();

            if !app.shell.preferences.tab.matches(&query) {
                ui.label(
                    RichText::new(tr.tf(
                        "The {0} tab does not match the search; pick one above.",
                        &[&tr.t(app.shell.preferences.tab.label())],
                    ))
                    .weak(),
                );
            } else {
                // On a tall window the body may use the room; the 370 floor
                // keeps the usual 800x600 window exactly as before.
                let body_height = (ui.available_height() - 120.0).max(370.0);
                let scroll = app.shell.preferences.scroll.take();
                let mut body = egui::ScrollArea::vertical()
                    .id_salt("preferences_body")
                    .max_height(body_height)
                    .auto_shrink([false, true]);
                if let Some(offset) = scroll {
                    body = body.vertical_scroll_offset(offset);
                }
                body.show(ui, |ui| {
                    let tab = app.shell.preferences.tab;
                    preferences_tab_body(app, ui, tab);
                });
            }
        }

        if let Some(message) = &app.shell.preferences.message {
            ui.add_space(6.0);
            ui.label(RichText::new(message).color(ui.visuals().hyperlink_color));
        }
        if let Some(error) = &app.shell.preferences.error {
            ui.add_space(6.0);
            ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
        }
        ui.separator();
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui.button(tr.t("Cancel")).clicked() {
                cancel = true;
            }
            if ui.button(tr.t("Close")).clicked() {
                close = true;
            }
            ui.label(
                RichText::new(tr.t(
                    "Close keeps the changes, which apply immediately; Cancel \
                     restores the settings from when the dialog opened. Plugin \
                     enable choices apply at the next start.",
                ))
                .weak()
                .size(11.5),
            );
        });
    });
    if cancel {
        app.cancel_preferences();
    } else if close {
        app.close_preferences();
    }
}

fn preferences_tab_body(app: &mut RosmApp, ui: &mut egui::Ui, tab: PreferencesTab) {
    match tab {
        PreferencesTab::Display => display_tab(app, ui),
        PreferencesTab::MapStyle => map_style_tab(app, ui),
        PreferencesTab::Rendering => rendering_tab(app, ui),
        PreferencesTab::Audio => audio_tab(app, ui),
        PreferencesTab::Presets => presets_tab(app, ui),
        PreferencesTab::Imagery => imagery_tab(app, ui),
        PreferencesTab::Projection => projection_tab(app, ui),
        PreferencesTab::Server => services::server_body(app, ui),
        PreferencesTab::RemoteControl => super::remote::remote_body(app, ui),
        PreferencesTab::Shortcuts => shortcuts_tab(app, ui),
        PreferencesTab::Menu => menu_tab(app, ui),
        PreferencesTab::Validator => validator_tab(app, ui),
        PreferencesTab::Plugins => plugins_tab(app, ui),
        PreferencesTab::Backup => backup_tab(app, ui),
        PreferencesTab::Advanced => advanced_tab(app, ui),
    }
}

pub(crate) fn color_hex(color: egui::Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b())
}

/// Parses `#rrggbb` or `#rgb`.
pub(crate) fn parse_hex_color(text: &str) -> Option<egui::Color32> {
    let text = text.trim().trim_start_matches('#');
    let value = u32::from_str_radix(text, 16).ok()?;
    match text.len() {
        6 => Some(egui::Color32::from_rgb(
            (value >> 16) as u8,
            (value >> 8) as u8,
            value as u8,
        )),
        3 => Some(egui::Color32::from_rgb(
            ((value >> 8) & 0xf) as u8 * 17,
            ((value >> 4) & 0xf) as u8 * 17,
            (value & 0xf) as u8 * 17,
        )),
        _ => None,
    }
}

fn display_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    if crate::ui::rtl::is_rtl() {
        // Right-align the tab's headings and standalone labels with the
        // reading edge. egui Grid does not cope with an RTL parent, so this
        // stays scoped to the tabs without a Grid.
        crate::ui::rtl::top_down(ui, |ui| display_tab_body(app, ui));
    } else {
        display_tab_body(app, ui);
    }
}

fn display_tab_body(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    ui.label(RichText::new(tr.t("Appearance")).strong());
    let mut dirty = false;
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(tr.t("Theme"));
        for theme in [ThemeMode::System, ThemeMode::Dark, ThemeMode::Light] {
            if ui
                .selectable_value(&mut app.shell.theme, theme, tr.t(theme.label()))
                .changed()
            {
                dirty = true;
            }
        }
    });
    if ui
        .checkbox(&mut app.map.show_nodes, tr.t("Show nodes"))
        .changed()
    {
        dirty = true;
    }
    if ui
        .checkbox(&mut app.map.show_ways, tr.t("Show ways"))
        .changed()
    {
        dirty = true;
    }
    if dirty {
        app.remember_ui_settings();
    }

    ui.separator();
    ui.label(RichText::new(tr.t("Map cursor")).strong());
    let effective = app.map_cursor.mode();
    let mut chosen = effective;
    crate::ui::rtl::horizontal(ui, |ui| {
        for mode in [MapCursorMode::Custom, MapCursorMode::System] {
            let hint = match mode {
                MapCursorMode::Custom => {
                    "Paint JOSM's own cursor artwork over the map and hide the system pointer while it shows"
                }
                MapCursorMode::System => "Keep the ordinary tool pointer; no sprites are painted",
            };
            ui.selectable_value(&mut chosen, mode, tr.t(mode.label()))
                .on_hover_text(tr.t(hint));
        }
    });
    if chosen != effective {
        app.map_cursor.preference = Some(chosen);
        app.remember_ui_settings();
    }
    if app.map_cursor.overridden() {
        ui.label(
            RichText::new(tr.t(
                "ROSM_MAP_CURSOR or --map-cursor overrides this for the current run.",
            ))
            .weak()
            .size(11.0),
        );
    }

    ui.separator();
    ui.label(RichText::new(tr.t("Language")).strong());
    let setting = app.shell.preferences.language.clone();
    let mut chosen: Option<String> = None;
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        let system = i18n::Language::from_setting(i18n::SYSTEM_SETTING);
        let system_label = format!("{} ({})", tr.t("System"), system.name());
        let system_selected = setting.trim().is_empty()
            || setting == i18n::SYSTEM_SETTING
            || Language::from_code(&setting).is_none();
        if ui
            .selectable_label(system_selected, system_label)
            .on_hover_text(tr.t("Follow the desktop locale when a shipped language matches"))
            .clicked()
        {
            chosen = Some(i18n::SYSTEM_SETTING.to_owned());
        }
        for language in Language::all() {
            if ui
                .selectable_label(setting == language.code(), language.label())
                .clicked()
            {
                chosen = Some(language.code().to_owned());
            }
        }
    });
    if let Some(setting) = chosen {
        app.set_language(&setting);
        app.remember_ui_settings();
    }
    ui.label(
        RichText::new(tr.t(
            "Coverage is the share of English strings the catalog carries; missing \
             strings stay English. A change applies immediately.",
        ))
        .weak()
        .size(11.0),
    );

    ui.add_space(4.0);
    ui.label(RichText::new(tr.t("Text direction")).strong());
    let mut direction = i18n::DirectionPreference::from_setting(&app.shell.preferences.direction);
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        for choice in i18n::DirectionPreference::ALL {
            ui.selectable_value(&mut direction, choice, tr.t(choice.label()));
        }
    });
    if direction != i18n::DirectionPreference::from_setting(&app.shell.preferences.direction) {
        app.shell.preferences.direction = direction.as_setting().to_owned();
        app.remember_ui_settings();
    }

    ui.separator();
    ui.label(RichText::new(tr.t("Panels")).strong());
    let mut dock_dirty = false;
    if ui
        .checkbox(&mut app.shell.right_dock_open, tr.t("Show the right dock"))
        .changed()
    {
        dock_dirty = true;
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        for section in DockSection::ALL {
            let mut open = section.is_open(&app.shell);
            if ui.checkbox(&mut open, tr.t(section.label())).changed() {
                section.set_open(&mut app.shell, open);
                dock_dirty = true;
            }
        }
    });
    if dock_dirty {
        app.remember_ui_settings();
    }

    ui.separator();
    ui.label(RichText::new(tr.t("Map colours")).strong());
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(tr.t("Background"));
        ui.add(
            TextEdit::singleline(&mut app.shell.preferences.background_hex)
                .desired_width(90.0)
                .hint_text("#181c24"),
        );
        ui.label(tr.t("Selection"));
        ui.add(
            TextEdit::singleline(&mut app.shell.preferences.selection_hex)
                .desired_width(90.0)
                .hint_text("#ff9640"),
        );
    });
    crate::ui::rtl::horizontal(ui, |ui| {
        if ui.button(tr.t("Apply colours")).clicked() {
            let background = parse_hex_color(&app.shell.preferences.background_hex);
            let selection = parse_hex_color(&app.shell.preferences.selection_hex);
            match (background, selection) {
                (Some(background), Some(selection)) => {
                    app.map.background = background;
                    app.map.selection_color = selection;
                    app.remember_ui_settings();
                    app.shell.preferences.error = None;
                    app.shell.preferences.message = Some(tr.t("Map colours updated").to_owned());
                }
                _ => {
                    app.shell.preferences.error =
                        Some("Use #rrggbb colour values".to_owned());
                }
            }
        }
        if ui.button(tr.t("Reset colours")).clicked() {
            app.map.background = crate::map::MAP_BACKGROUND;
            app.map.selection_color = crate::map::SELECTION_COLOR;
            app.shell.preferences.background_hex =
                color_hex(app.map.background);
            app.shell.preferences.selection_hex =
                color_hex(app.map.selection_color);
            app.remember_ui_settings();
        }
    });

    ui.separator();
    ui.label(RichText::new(tr.t("Grid")).strong());
    crate::ui::rtl::horizontal(ui, |ui| {
        if ui
            .checkbox(&mut app.shell.grid.visible, tr.t("Show the grid"))
            .changed()
        {
            app.remember_ui_settings();
        }
        ui.label(tr.t("Spacing"));
        ui.add(
            TextEdit::singleline(&mut app.shell.preferences.grid_spacing)
                .desired_width(70.0)
                .hint_text("0.01"),
        );
        ui.label(tr.t("degrees"));
    });
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(tr.t("Origin"));
        ui.add(
            TextEdit::singleline(&mut app.shell.preferences.grid_origin_lat)
                .desired_width(80.0)
                .hint_text("lat"),
        );
        ui.add(
            TextEdit::singleline(&mut app.shell.preferences.grid_origin_lon)
                .desired_width(80.0)
                .hint_text("lon"),
        );
        ui.label(tr.t("Colour"));
        ui.add(
            TextEdit::singleline(&mut app.shell.preferences.grid_color_hex)
                .desired_width(80.0)
                .hint_text("#a0bef0"),
        );
    });
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.checkbox(
            &mut app.shell.preferences.grid_engineering,
            tr.t("Engineering grid (east/north, metres)"),
        );
        ui.label(tr.t("Spacing"));
        ui.add(
            TextEdit::singleline(&mut app.shell.preferences.grid_spacing_m)
                .desired_width(70.0)
                .hint_text("100"),
        );
        ui.label("m");
        ui.label(tr.t("Rotation"));
        ui.add(
            TextEdit::singleline(&mut app.shell.preferences.grid_rotation)
                .desired_width(60.0)
                .hint_text("0"),
        );
        ui.label("°");
        if ui.button(tr.t("Apply grid")).clicked() {
            let spacing = app.shell.preferences.grid_spacing.trim().parse::<f64>();
            let origin_lat = app.shell.preferences.grid_origin_lat.trim().parse::<f64>();
            let origin_lon = app.shell.preferences.grid_origin_lon.trim().parse::<f64>();
            let spacing_m = if app.shell.preferences.grid_spacing_m.trim().is_empty() {
                Ok(app.shell.grid.spacing_m)
            } else {
                app.shell.preferences.grid_spacing_m.trim().parse::<f64>()
            };
            let rotation = if app.shell.preferences.grid_rotation.trim().is_empty() {
                Ok(app.shell.grid.rotation_deg)
            } else {
                app.shell.preferences.grid_rotation.trim().parse::<f64>()
            };
            let color = parse_hex_color(&app.shell.preferences.grid_color_hex);
            match (spacing, origin_lat, origin_lon, spacing_m, rotation, color) {
                (Ok(value), Ok(lat), Ok(lon), Ok(spacing_m), Ok(rotation), Some(color))
                    if value > 0.0
                        && spacing_m > 0.0
                        && rotation.is_finite()
                        && (-90.0..=90.0).contains(&lat)
                        && (-180.0..=180.0).contains(&lon) =>
                {
                    app.set_grid_spacing(value);
                    app.shell.grid.origin_lat = lat;
                    app.shell.grid.origin_lon = lon;
                    app.shell.grid.color = color;
                    app.shell.grid.engineering =
                        app.shell.preferences.grid_engineering;
                    app.set_grid_spacing_m(spacing_m);
                    app.set_grid_rotation(rotation);
                    app.remember_ui_settings();
                    app.shell.preferences.grid_spacing =
                        format!("{}", app.shell.grid.spacing_deg);
                    app.shell.preferences.grid_spacing_m =
                        format!("{}", app.shell.grid.spacing_m);
                    app.shell.preferences.grid_rotation =
                        format!("{}", app.shell.grid.rotation_deg);
                    app.shell.preferences.error = None;
                    app.shell.preferences.message =
                        Some(tr.t("Grid spacing, origin, rotation and colour updated").to_owned());
                }
                _ => {
                    app.shell.preferences.error = Some(
                        tr.t("Use a positive spacing, a valid origin, a finite rotation and a #rrggbb colour for the grid")
                            .to_owned(),
                    );
                }
            }
        }
    });

    ui.separator();
    ui.label(RichText::new(tr.t("Tag editing")).strong());
    if ui
        .checkbox(
            &mut app.tag_suggestions.enabled,
            tr.t("Autocomplete tag keys and values"),
        )
        .on_hover_text(tr.t(
            "Suggest keys and values from the data, the presets and the recently used tags",
        ))
        .changed()
    {
        if !app.tag_suggestions.enabled {
            app.tag_suggestions.popup = None;
        }
        app.remember_ui_settings();
    }

    ui.separator();
    ui.label(RichText::new(tr.t("Look and feel")).strong());
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(tr.t("Interface scale"));
        ui.add(
            TextEdit::singleline(&mut app.shell.preferences.ui_scale)
                .desired_width(60.0)
                .hint_text("1.0"),
        );
        if ui.button(tr.t("Apply scale")).clicked() {
            match app.shell.preferences.ui_scale.trim().parse::<f32>() {
                Ok(value) if (0.7..=2.0).contains(&value) => {
                    app.shell.ui_scale = value;
                    ui.ctx().set_pixels_per_point(theme::pixels_per_point(
                        value,
                        ui.ctx().native_pixels_per_point(),
                    ));
                    app.remember_ui_settings();
                    app.shell.preferences.error = None;
                    app.shell.preferences.message =
                        Some(format!("{}: {value}", tr.t("Interface scale")));
                }
                _ => {
                    app.shell.preferences.error =
                        Some(tr.t("The interface scale must be between 0.7 and 2.0").to_owned());
                }
            }
        }
    });
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(tr.t("Font size"));
        let font_scale = app.shell.chrome_scale();
        ui.add(
            TextEdit::singleline(&mut app.shell.preferences.font_size)
                .desired_width(60.0 * font_scale)
                .hint_text("9.0"),
        );
        ui.label("pt");
        if ui.button(tr.t("Apply font size")).clicked() {
            match app.shell.preferences.font_size.trim().parse::<f32>() {
                Ok(value) if (9.0..=24.0).contains(&value) => {
                    app.shell.font_size = value;
                    app.remember_ui_settings();
                    app.shell.preferences.error = None;
                    app.shell.preferences.message =
                        Some(format!("{}: {value} pt", tr.t("Font size")));
                }
                _ => {
                    app.shell.preferences.error =
                        Some(tr.t("The font size must be between 9 and 24 pt").to_owned());
                }
            }
        }
    });
}

/// Preferences → Rendering: the frame HUD and the adaptive-detail policy.
fn rendering_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let mut settings = app.shell.performance;
    let mut dirty = false;

    ui.label(RichText::new(tr.t("Frame statistics")).strong());
    if ui
        .checkbox(&mut settings.hud, tr.t("Show the frame HUD"))
        .on_hover_text(tr.t(
            "Overlay the smoothed frame time, fps, UI build time, drawn vertices \
             and adaptive level at the bottom-left of the map",
        ))
        .changed()
    {
        dirty = true;
    }

    ui.separator();
    ui.label(RichText::new(tr.t("Adaptive detail")).strong());
    ui.label(
        RichText::new(tr.t(
            "When frames stay slow, simplify way geometry; labels, node symbols \
             and every way stay drawn. Restore detail when frames stay fast. \
             The vertex budget remains the hard cap.",
        ))
        .weak()
        .size(11.5),
    );
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(tr.t("Policy"));
        for (enabled, label) in [(false, "Off"), (true, "Auto")] {
            if ui
                .selectable_value(&mut settings.adaptive, enabled, tr.t(label))
                .changed()
            {
                dirty = true;
            }
        }
    });
    ui.add_enabled_ui(settings.adaptive, |ui| {
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.label(tr.t("Drop a level when the smoothed frame time is above"));
            if ui
                .add(
                    egui::DragValue::new(&mut settings.drop_ms)
                        .range(5.0..=1000.0)
                        .speed(0.5)
                        .suffix(" ms"),
                )
                .changed()
            {
                dirty = true;
            }
            ui.label(tr.t("for"));
            if ui
                .add(egui::DragValue::new(&mut settings.drop_frames).range(1..=600))
                .changed()
            {
                dirty = true;
            }
            ui.label(tr.t("frames"));
        });
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.label(tr.t("Restore a level when it stays below"));
            if ui
                .add(
                    egui::DragValue::new(&mut settings.recover_ms)
                        .range(0.0..=1000.0)
                        .speed(0.5)
                        .suffix(" ms"),
                )
                .changed()
            {
                dirty = true;
            }
            ui.label(tr.t("for"));
            if ui
                .add(egui::DragValue::new(&mut settings.recover_frames).range(1..=3600))
                .changed()
            {
                dirty = true;
            }
            ui.label(tr.t("frames"));
        });
    });
    if dirty {
        // The recovery threshold is clamped below the drop threshold and the
        // recovery count at least to the drop count (the hysteresis).
        app.shell.performance = settings.sanitized();
        let level = if app.shell.performance.adaptive {
            app.perf.level()
        } else {
            crate::adaptive::Level::Full
        };
        app.map.set_adaptive_level(level);
        app.remember_ui_settings();
    }
}

fn audio_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    ui.label(RichText::new(tr.t("Detected players")).strong());
    let players = crate::audio::available_players();
    if players.is_empty() {
        ui.label(
            RichText::new(tr.t(
                "No audio player found: install paplay (PulseAudio) or aplay (ALSA)",
            ))
            .color(egui::Color32::from_rgb(240, 120, 120)),
        );
    } else {
        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
            let selected = app.media.preferred_player.clone();
            if ui
                .selectable_label(selected.is_none(), tr.t("Automatic (first installed)"))
                .clicked()
            {
                app.media.preferred_player = None;
                app.remember_ui_settings();
            }
            for player in &players {
                let name = player.kind.binary();
                let label = format!("{} ({})", name, player.path.display());
                if ui
                    .selectable_label(selected.as_deref() == Some(name), label)
                    .clicked()
                {
                    app.media.preferred_player = Some(name.to_owned());
                    app.remember_ui_settings();
                }
            }
        });
        ui.label(
            RichText::new(tr.t(
                "paplay decodes WAV, FLAC and OGG; aplay decodes WAV only. A format the \
                 chosen player cannot decode falls back to another installed player.",
            ))
            .weak()
            .size(11.0),
        );
    }

    ui.separator();
    ui.label(RichText::new(tr.t("Default sync offset")).strong());
    let mut offset = app.media.default_sync_offset;
    if ui
        .add(
            egui::DragValue::new(&mut offset)
                .speed(0.1)
                .range(-3600.0..=3600.0)
                .suffix(" s"),
        )
        .changed()
    {
        app.media.default_sync_offset = offset;
        app.remember_ui_settings();
    }
    ui.label(
        RichText::new(tr.t(
            "New recordings start with this offset against the GPX clock; each \
             recording's offset can still be changed in the audio window.",
        ))
        .weak()
        .size(11.0),
    );

    ui.separator();
    ui.label(RichText::new(tr.t("Play-head colour")).strong());
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.shell.preferences.playhead_hex)
                .desired_width(90.0)
                .hint_text("#ff5a5a"),
        );
        if ui.button(tr.t("Apply")).clicked() {
            match parse_hex_color(&app.shell.preferences.playhead_hex) {
                Some(color) => {
                    app.map.playhead_color = color;
                    app.remember_ui_settings();
                    app.shell.preferences.error = None;
                    app.shell.preferences.message =
                        Some(tr.t("Play-head colour updated").to_owned());
                }
                None => {
                    app.shell.preferences.error =
                        Some(tr.t("Use #rrggbb colour values").to_owned());
                }
            }
        }
        if ui.button(tr.t("Reset")).clicked() {
            app.map.playhead_color = crate::map::PLAYHEAD_COLOR;
            app.shell.preferences.playhead_hex =
                color_hex(crate::map::PLAYHEAD_COLOR);
            app.remember_ui_settings();
        }
    });
}

fn map_style_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    ui.label(RichText::new(tr.t("Active style")).strong());
    ui.label(format!(
        "{} ({})",
        tr.t(&app.map.style.name),
        app.map.style.source_id
    ));
    ui.separator();
    let entries = app.map.style.entries.clone();
    let current = app.map.style.source_id.clone();
    for entry in entries {
        let selected = entry.id() == current;
        if ui
            .selectable_label(selected, tr.t(&entry.name))
            .clicked()
            && !selected
        {
            match select_style(app, &entry.id()) {
                Ok(()) => {
                    app.shell.preferences.error = None;
                    app.shell.preferences.message =
                        Some(format!(
                            "{}: {}",
                            tr.t("Map style"),
                            tr.t(&app.map.style.name)
                        ));
                }
                Err(error) => app.shell.preferences.error = Some(error),
            }
        }
    }
    ui.separator();
    let mut area_fill_percent = app.map.area_fill_opacity * 100.0;
    if ui
        .add(
            egui::Slider::new(&mut area_fill_percent, 0.0..=100.0)
                .suffix("%")
                .text(tr.t("Area fill opacity")),
        )
        .on_hover_text(tr.t(
            "Alpha of polygon fills only; casings, outlines, labels and selections keep full strength",
        ))
        .changed()
    {
        app.map.area_fill_opacity = (area_fill_percent / 100.0).clamp(0.0, 1.0);
        app.remember_ui_settings();
    }
    ui.label(
        RichText::new(tr.t(
            "Polygon fills fade so imagery shows through; lines, labels, nodes and \
             selection highlights stay opaque.",
        ))
        .weak()
        .size(11.5),
    );
    ui.separator();
    crate::ui::rtl::horizontal(ui, |ui| {
        if ui.button(tr.t("Load a stylesheet…")).clicked() {
            app.shell.style_dialog = true;
            app.shell.style_error = None;
        }
        if !app.map.style.settings().is_empty()
            && ui.button(tr.t("Style settings…")).clicked()
        {
            app.shell.style_settings_dialog = true;
            app.shell.style_settings_error = None;
        }
    });
    ui.label(
        RichText::new(tr.t(
            "The active stylesheet, its setting::* toggles and loaded .mapcss \
             files are the same catalog as View -> Style -> Map style…",
        ))
        .weak()
        .size(11.5),
    );
}

fn presets_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    app.ensure_presets();
    let tr = app.shell.language;
    ui.label(RichText::new(tr.t("Tagging presets")).strong());
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        let mut fill = app.preset_fill_default;
        if ui
            .checkbox(&mut fill, tr.t("Fill default values for tagged primitives"))
            .on_hover_text(
                "taggingpreset.fill-default-for-tagged-primitives",
            )
            .changed()
        {
            app.preset_fill_default = fill;
            app.remember_ui_settings();
        }
        let mut sort = app.preset_sort_menu;
        if ui
            .checkbox(&mut sort, tr.t("Sort the Presets menu"))
            .on_hover_text("taggingpreset.sortvalues")
            .changed()
        {
            app.preset_sort_menu = sort;
            app.remember_ui_settings();
        }
        let mut in_tags = app.preset_search_in_tags;
        if ui
            .checkbox(&mut in_tags, tr.t("Search in tags"))
            .on_hover_text("taggingpreset.dialog.search-in-tags")
            .changed()
        {
            app.preset_search_in_tags = in_tags;
            app.remember_ui_settings();
        }
        let mut only = app.preset_only_applicable;
        if ui
            .checkbox(&mut only, tr.t("Show only applicable to selection"))
            .on_hover_text("taggingpreset.dialog.only-applicable-to-selection")
            .changed()
        {
            app.preset_only_applicable = only;
            app.remember_ui_settings();
        }
    });
    ui.label(
        RichText::new(tr.tf(
            "{0} preset(s) from the built-in catalog and the installed XML files.",
            &[&app.presets.len()],
        ))
        .weak()
        .size(11.5),
    );
    let folder = rosm_core::preset::xml::presets_dir();
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(RichText::new(tr.t("Preset folder")).weak());
        ui.monospace(folder.display().to_string());
        if ui
            .button(tr.t("Open folder"))
            .on_hover_text(tr.t("Open the preset directory in the file manager"))
            .clicked()
        {
            match open_preset_folder(&folder) {
                Ok(()) => {
                    app.shell.preferences.message =
                        Some(format!("Opened {}", folder.display()));
                    app.shell.preferences.error = None;
                }
                Err(error) => app.shell.preferences.error = Some(error.to_string()),
            }
        }
    });
    crate::ui::rtl::horizontal(ui, |ui| {
        if ui
            .button(tr.t("Reload presets"))
            .on_hover_text(tr.t("Re-read the preset directory without restarting"))
            .clicked()
        {
            app.reload_installed_presets();
            let errors = app
                .presets
                .sources
                .iter()
                .filter(|source| source.error.is_some())
                .count();
            app.shell.preferences.message = Some(if errors == 0 {
                format!("Reloaded {} preset(s)", app.presets.len())
            } else {
                format!(
                    "Reloaded {} preset(s); {} file(s) with errors",
                    app.presets.len(),
                    errors
                )
            });
            app.shell.preferences.error = None;
        }
        if ui
            .button(tr.t("Load preset file…"))
            .on_hover_text(tr.t("Add a JOSM preset XML file to the catalog"))
            .clicked()
        {
            app.pick_preset_file();
        }
        ui.label(RichText::new(tr.t("Filter")).weak());
        ui.add(
            TextEdit::singleline(&mut app.shell.preferences.preset_filter)
                .desired_width(220.0)
                .hint_text(tr.t("preset name or group")),
        );
    });
    if let Some(message) = &app.shell.preferences.message {
        ui.label(RichText::new(message).weak().size(11.5));
    }
    if let Some(error) = &app.shell.preferences.error {
        ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
    }
    ui.separator();
    ui.label(RichText::new(tr.t("Loaded preset sources")).strong());
    egui::ScrollArea::vertical()
        .id_salt("preferences_preset_sources")
        .max_height(120.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for source in &app.presets.sources {
                let row = preset_source_row(source);
                if source.error.is_some() {
                    ui.label(
                        RichText::new(row)
                            .color(ui.visuals().warn_fg_color)
                            .size(11.5),
                    );
                } else {
                    ui.label(RichText::new(row).weak().size(11.5));
                }
            }
        });
    let query = app.shell.preferences.preset_filter.clone();
    let pt = crate::preset_text::PresetTr::new(tr);
    let found: Vec<&rosm_core::preset::xml::PresetItem> = app
        .presets
        .items
        .iter()
        .filter(|item| {
            item.matches_query(&query)
                || item.matches_query_with(&query, &app.presets, &pt)
        })
        .collect();
    ui.label(
        RichText::new(format!("{} match(es)", found.len()))
            .weak()
            .size(11.5),
    );
    egui::ScrollArea::vertical()
        .id_salt("preferences_presets")
        .max_height(220.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::Grid::new("preferences_preset_grid")
                .num_columns(2)
                .spacing([14.0, 3.0])
                .striped(true)
                .show(ui, |ui| {
                    for item in found {
                        ui.label(pt.item_name(item));
                        ui.label(RichText::new(pt.group_path(&app.presets, &item.group)).weak());
                        ui.end_row();
                    }
                });
        });
    ui.separator();
    ui.label(
        RichText::new(
            tr.t(
                "Files are discovered in ROSM_PRESETS_DIR (default \
                 ~/.config/rosm/presets) at startup and on reload; F3 searches \
                 the same catalog.",
            ),
        )
        .weak()
        .size(11.5),
    );
}

/// One line of the Preferences → Presets source list.
fn preset_source_row(source: &rosm_core::preset::xml::PresetSource) -> String {
    let mut row = format!("{}: {} preset(s)", source.name, source.preset_count);
    if let Some(error) = &source.error {
        row.push_str(&format!(" — error: {error}"));
    }
    if !source.notes.is_empty() {
        row.push_str(&format!(" — {}", source.notes.join("; ")));
    }
    row
}

/// Opens (creating it when needed) the preset directory in the file manager.
fn open_preset_folder(path: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(target_os = "windows")]
    let opener = "explorer";
    #[cfg(target_os = "macos")]
    let opener = "open";
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let opener = "xdg-open";
    std::process::Command::new(opener)
        .arg(path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
}

fn imagery_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    crate::ui::rtl::horizontal(ui, |ui| {
        if ui.button(tr.t("Reload providers")).clicked() {
            app.layers.load_installed_imagery();
            app.shell.preferences.message =
                Some(tr.t("Imagery provider list reloaded").to_owned());
        }
        if ui
            .button(tr.t("Add default layer now"))
            .on_hover_text(tr.t("Add the selected default provider as a background layer"))
            .clicked()
        {
            match app.layers.add_default_imagery() {
                Some(_) => {
                    app.shell.preferences.message =
                        Some(tr.t("Added the default imagery layer").to_owned());
                }
                None => {
                    app.shell.preferences.message =
                        Some(tr.t("No default provider is configured, or it is already open").to_owned());
                }
            }
        }
        ui.label(
            RichText::new(format!(
                "{} provider(s), {} cached tile(s)",
                app.layers.imagery_presets.len(),
                app.layers.cached_imagery_tiles()
            ))
            .weak(),
        );
    });
    ui.label(
        RichText::new(
            tr.t(
                "Providers come from the built-in list plus ROSM_IMAGERY, \
                 ~/.config/rosm/imagery.xml and ~/.josm/imagery.xml.",
            ),
        )
        .weak()
        .size(11.0),
    );

    ui.separator();
    ui.label(RichText::new(tr.t("Default imagery layer")).strong());
    let default = app.layers.default_imagery.clone();
    let presets: Vec<(String, String)> = app
        .layers
        .imagery_presets
        .iter()
        .map(|preset| (preset.name.clone(), preset.url.clone()))
        .collect();
    let mut chosen_default: Option<Option<String>> = None;
    egui::ScrollArea::vertical()
        .id_salt("preferences_imagery_defaults")
        .max_height(130.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            if ui
                .selectable_label(default.is_none(), tr.t("No default layer"))
                .clicked()
            {
                chosen_default = Some(None);
            }
            for (name, url) in &presets {
                if ui
                    .selectable_label(default.as_deref() == Some(url.as_str()), name)
                    .on_hover_text(url)
                    .clicked()
                {
                    chosen_default = Some(Some(url.clone()));
                }
            }
        });
    if let Some(value) = chosen_default {
        app.layers.set_default_imagery(value.as_deref());
        if let Err(error) = app.persist_settings() {
            app.shell.preferences.error = Some(error);
        } else {
            app.shell.preferences.message = Some(match value {
                Some(_) => tr.t("Default imagery provider saved").to_owned(),
                None => tr.t("Default imagery provider cleared").to_owned(),
            });
        }
    }

    ui.separator();
    ui.label(RichText::new(tr.t("Providers")).strong());
    let mut enabled_change = None;
    let mut add_now = None;
    egui::ScrollArea::vertical()
        .id_salt("preferences_imagery_providers")
        .max_height(170.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::Grid::new("preferences_imagery_grid")
                .num_columns(3)
                .spacing([12.0, 3.0])
                .striped(true)
                .show(ui, |ui| {
                    for preset in &app.layers.imagery_presets {
                        let mut enabled =
                            !app.layers.disabled_imagery.contains(&preset.name);
                        if ui
                            .checkbox(&mut enabled, &preset.name)
                            .on_hover_text(&preset.url)
                            .changed()
                        {
                            enabled_change = Some((preset.name.clone(), enabled));
                        }
                        if ui.small_button(tr.t("Add")).clicked() {
                            add_now = Some((preset.name.clone(), preset.url.clone()));
                        }
                        ui.label(RichText::new(&preset.url).weak().size(10.5));
                        ui.end_row();
                    }
                });
        });
    if let Some((name, enabled)) = enabled_change {
        app.layers.set_imagery_enabled(&name, enabled);
        if let Err(error) = app.persist_settings() {
            app.shell.preferences.error = Some(error);
        }
    }
    if let Some((name, url)) = add_now {
        match app.layers.add_imagery_named(&name, &url) {
            Ok(index) => {
                crate::layer_dock::place_new_layer(
                    app,
                    crate::layer_dock::LayerRef::Extra(index),
                );
                app.shell.preferences.message =
                    Some(format!("{} {name}", tr.t("Added imagery layer")));
            }
            Err(error) => app.shell.preferences.error = Some(error),
        }
    }

    ui.separator();
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(RichText::new(tr.t("JOSM catalogue providers")).strong());
        if ui
            .button(tr.t("Reset to JOSM defaults"))
            .on_hover_text(tr.t("Enable exactly the providers JOSM enables by default"))
            .clicked()
        {
            let entries = app.layers.imagery_catalogue.catalogue.entries.clone();
            app.layers.reset_imagery_defaults(&entries);
            if let Err(error) = app.persist_settings() {
                app.shell.preferences.error = Some(error);
            } else {
                app.shell.preferences.message =
                    Some(tr.t("Imagery providers reset to JOSM defaults").to_owned());
            }
        }
    });
    ui.label(
        RichText::new(tr.t(
            "Only providers JOSM marks as default start enabled; the others \
             stay listed but disabled until you enable them here.",
        ))
        .weak()
        .size(11.0),
    );
    let entries = app.layers.imagery_catalogue.catalogue.entries.clone();
    let enabled: Vec<bool> = entries
        .iter()
        .map(|entry| {
            app.layers
                .imagery_provider_enabled(&entry.name, entry.default)
        })
        .collect();
    let mut toggle: Option<(String, bool, bool)> = None;
    let row_height =
        ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y;
    egui::ScrollArea::vertical()
        .id_salt("preferences_imagery_catalogue")
        .max_height(180.0)
        .auto_shrink([false, true])
        .show_rows(ui, row_height, entries.len(), |ui, range| {
            for index in range {
                let entry = &entries[index];
                let mut checked = enabled[index];
                let label = if entry.default {
                    format!("{} ({})", entry.name, tr.t("JOSM default"))
                } else {
                    entry.name.clone()
                };
                if ui
                    .checkbox(&mut checked, label)
                    .on_hover_text(entry.rosm_url())
                    .changed()
                {
                    toggle = Some((entry.name.clone(), entry.default, checked));
                }
            }
        });
    if let Some((name, default, enabled)) = toggle {
        app.layers
            .set_catalogue_imagery_enabled(&name, default, enabled);
        if let Err(error) = app.persist_settings() {
            app.shell.preferences.error = Some(error);
        }
    }

    ui.separator();
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(tr.t("Tile cache per layer"));
        ui.add(
            TextEdit::singleline(&mut app.shell.preferences.imagery_cache)
                .desired_width(70.0)
                .hint_text("1024"),
        );
        if ui.button(tr.t("Apply")).clicked() {
            match app.shell.preferences.imagery_cache.trim().parse::<usize>() {
                Ok(value) if value >= 16 => {
                    app.layers.set_imagery_cache_tiles(value);
                    app.shell.preferences.imagery_cache =
                        app.layers.imagery_cache_tiles.to_string();
                    if let Err(error) = app.persist_settings() {
                        app.shell.preferences.error = Some(error);
                    } else {
                        app.shell.preferences.message = Some(format!(
                            "{} {} {}",
                            tr.t("Tile cache:"),
                            app.layers.imagery_cache_tiles,
                            tr.t("tiles per layer")
                        ));
                    }
                }
                _ => {
                    app.shell.preferences.error =
                        Some(tr.t("The tile cache needs a number of at least 16").to_owned());
                }
            }
        }
        if ui.button(tr.t("Clear tile cache")).clicked() {
            app.layers.clear_imagery_caches();
            app.shell.preferences.message = Some(tr.t("Imagery tile caches cleared").to_owned());
        }
        if ui
            .button(tr.t("Imagery cache…"))
            .on_hover_text(tr.t("The on-disk tile cache: size, Clear and the current view"))
            .clicked()
        {
            app.layers.refresh_tile_cache_stats();
            app.layers.imagery_cache_dialog = true;
            app.layers.imagery_cache_message = None;
        }
    });
    ui.label(
        RichText::new(
            tr.t(
                "Tiles are fetched on demand and kept in memory; the oldest are \
                 dropped when a layer reaches the limit.",
            ),
        )
        .weak()
        .size(11.0),
    );
}

fn projection_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;    ui.label(RichText::new(tr.t("Map projection")).strong());
    ui.label(
        RichText::new(
            tr.t(
                "Changing the projection re-renders the same geographic data; the \
                 centre stays put.",
            ),
        )
        .weak()
        .size(11.5),
    );
    let current = app.map.projection;
    for projection in crate::map::Projection::ALL {
        let selected = projection == current;
        let label = format!("{} (EPSG:{})", projection.label(), projection.epsg());
        if ui
            .selectable_label(selected, label)
            .on_hover_text(projection.description())
            .clicked()
            && !selected
        {
            app.map.set_projection(projection);
            match app.persist_settings() {
                Ok(()) => {
                    app.shell.preferences.error = None;
                    app.shell.preferences.message =
                        Some(format!("Projection: {}", projection.label()));
                }
                Err(error) => app.shell.preferences.error = Some(error),
            }
        }
    }
    ui.separator();
    ui.label(
        RichText::new(format!(
            "Active: {} (EPSG:{}). {}",
            current.label(),
            current.epsg(),
            current.description()
        ))
        .weak()
        .size(11.5),
    );
    ui.label(
        RichText::new(
            tr.t(
                "The tile layer still fetches Web-Mercator tiles; the viewport maps \
                 their corners into the chosen projection.",
            ),
        )
        .weak()
        .size(11.5),
    );
}

fn shortcuts_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(RichText::new(tr.t("Filter")).weak());
        ui.add(
            TextEdit::singleline(&mut app.shell.preferences.shortcut_filter)
                .desired_width(220.0)
                .hint_text(tr.t("command or key")),
        );
        if ui
            .button(tr.t("Reset all"))
            .on_hover_text(tr.t("Restore every default binding"))
            .clicked()
        {
            app.reset_all_shortcuts();
        }
    });
    let filter = app.shell.preferences.shortcut_filter.to_lowercase();
    let mut rebind = None;
    let mut reset = None;
    egui::ScrollArea::vertical()
        .id_salt("preferences_shortcuts")
        .max_height(300.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::Grid::new("preferences_shortcut_grid")
                .num_columns(4)
                .spacing([14.0, 4.0])
                .striped(true)
                .show(ui, |ui| {
                    for command in Command::ALL {
                        let title = tr.t(command.title());
                        let keys = app.shell.shortcuts.label(command);
                        if !filter.is_empty()
                            && !title.to_lowercase().contains(&filter)
                            && !keys.to_lowercase().contains(&filter)
                        {
                            continue;
                        }
                        ui.label(title);
                        ui.monospace(&keys);
                        let recording = app.shell.preferences.rebinding == Some(command);
                        if ui
                            .small_button(if recording { tr.t("Press…") } else { tr.t("Rebind") })
                            .on_hover_text(tr.t("Click, then press the new key combination"))
                            .clicked()
                        {
                            rebind = Some(command);
                        }
                        if ui
                            .add_enabled(
                                !app.shell.shortcuts.is_default(command),
                                egui::Button::new(tr.t("Reset")).small(),
                            )
                            .clicked()
                        {
                            reset = Some(command);
                        }
                        ui.end_row();
                    }
                });
        });
    if let Some(command) = rebind {
        app.start_shortcut_rebind(command);
    }
    if let Some(command) = reset {
        app.reset_shortcut(command);
    }
    ui.separator();
    ui.label(
        RichText::new(
            tr.t(
                "Click Rebind and press the new combination. Bindings are saved in \
                 the config file and the menus and shortcut window follow them.",
            ),
        )
        .weak()
        .size(11.5),
    );
}

/// The Menu tab: JOSM's toolbar-editor model applied to the top menu bar.
/// Every menu and its File/Edit/View/Help entries can be shown, hidden and
/// moved; the Presets, Imagery and Plugins menus have dynamic contents and are
/// configurable as a whole.
fn menu_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    use crate::ui::menu_layout::{MenuBar, MenuEntry};

    let tr = app.shell.language;
    ui.add(
        egui::Label::new(
            RichText::new(tr.t(
                "Show or hide the menus and their entries, and move them up or down. \
                 A hidden entry stays reachable from its keyboard shortcut and from \
                 Search menu items.",
            ))
            .weak()
            .size(11.5),
        )
        .wrap(),
    );
    ui.separator();

    #[derive(Clone, Copy)]
    enum Action {
        MenuVisible(MenuBar, bool),
        MenuMove(usize, isize),
        EntryVisible(MenuEntry, bool),
        EntryMove(MenuBar, usize, isize),
        Reset,
    }
    let mut actions: Vec<Action> = Vec::new();
    let order = app.shell.menu.bar_order.clone();
    for (menu_index, menu) in order.iter().copied().enumerate() {
        let visible = app.shell.menu.is_menu_visible(menu);
        crate::ui::rtl::horizontal(ui, |ui| {
            let mut shown = visible;
            if ui
                .checkbox(&mut shown, RichText::new(tr.t(menu.label())).strong())
                .on_hover_text(tr.t("Show or hide this menu"))
                .changed()
            {
                actions.push(Action::MenuVisible(menu, shown));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(menu_index + 1 < order.len(), egui::Button::new(tr.t("Move down")))
                    .clicked()
                {
                    actions.push(Action::MenuMove(menu_index, 1));
                }
                if ui
                    .add_enabled(menu_index > 0, egui::Button::new(tr.t("Move up")))
                    .clicked()
                {
                    actions.push(Action::MenuMove(menu_index, -1));
                }
            });
        });
        let entries = app
            .shell
            .menu
            .entries
            .get(&menu)
            .cloned()
            .unwrap_or_default();
        let entries_count = entries.len();
        let indent = 16.0 * app.shell.chrome_scale();
        for (entry_index, entry) in entries.into_iter().enumerate() {
            let visible = app.shell.menu.is_entry_visible(entry);
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.add_space(indent);
                let mut shown = visible;
                if ui
                    .checkbox(&mut shown, tr.t(entry.label()))
                    .on_hover_text(tr.t("Show or hide this entry"))
                    .changed()
                {
                    actions.push(Action::EntryVisible(entry, shown));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(entry_index + 1 < entries_count, egui::Button::new(tr.t("Move down")))
                        .clicked()
                    {
                        actions.push(Action::EntryMove(menu, entry_index, 1));
                    }
                    if ui
                        .add_enabled(entry_index > 0, egui::Button::new(tr.t("Move up")))
                        .clicked()
                    {
                        actions.push(Action::EntryMove(menu, entry_index, -1));
                    }
                });
            });
        }
        ui.separator();
    }
    if ui.button(tr.t("Restore the default menu")).clicked() {
        actions.push(Action::Reset);
    }

    let mut changed = false;
    for action in actions {
        match action {
            Action::MenuVisible(menu, visible) => app.shell.menu.set_menu_visible(menu, visible),
            Action::MenuMove(index, delta) => app.shell.menu.move_menu(index, delta),
            Action::EntryVisible(entry, visible) => {
                app.shell.menu.set_entry_visible(entry, visible)
            }
            Action::EntryMove(menu, index, delta) => app.shell.menu.move_entry(menu, index, delta),
            Action::Reset => app.shell.menu.reset(),
        }
        changed = true;
    }
    if changed {
        app.remember_ui_settings();
    }
}

fn validator_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    crate::ui::rtl::horizontal(ui, |ui| {
        if ui.button(tr.t("Enable all")).clicked() {
            app.validator.disabled_tests.clear();
            app.persist_validator_preferences();
        }
        if ui.button(tr.t("Disable all")).clicked() {
            app.validator.disabled_tests = app.validator.test_names().into_iter().collect();
            app.persist_validator_preferences();
        }
    });
    ui.label(
        RichText::new(
            tr.t(
                "Switched-off checks are left out of every validation run, like JOSM's \
                 Validator preferences. The severity column overrides a check's own \
                 error/warning level; Default keeps it.",
            ),
        )
        .weak()
        .size(11.5),
    );
    ui.separator();
    let mut changed = None;
    let mut severity_changed: Option<(String, Option<rosm_core::validation::Severity>)> = None;
    egui::ScrollArea::vertical()
        .id_salt("preferences_validator_tests")
        .max_height(260.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::Grid::new("preferences_validator_grid")
                .num_columns(2)
                .spacing([16.0, 3.0])
                .striped(true)
                .show(ui, |ui| {
                    for name in app.validator.test_names() {
                        let mut enabled = app.validator.test_enabled(&name);
                        if ui.checkbox(&mut enabled, &name).changed() {
                            changed = Some((name.clone(), enabled));
                        }
                        let current = app.validator.severity_override(&name);
                        let label = current
                            .map(|severity| severity.label())
                            .unwrap_or("Default");
                        egui::ComboBox::from_id_salt(("validator_severity", &name))
                            .width(92.0)
                            .selected_text(label)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(current.is_none(), tr.t("Default"))
                                    .clicked()
                                {
                                    severity_changed = Some((name.clone(), None));
                                }
                                for severity in [
                                    rosm_core::validation::Severity::Error,
                                    rosm_core::validation::Severity::Warning,
                                    rosm_core::validation::Severity::Other,
                                ] {
                                    if ui
                                        .selectable_label(current == Some(severity), severity.label())
                                        .clicked()
                                    {
                                        severity_changed = Some((name.clone(), Some(severity)));
                                    }
                                }
                            });
                        ui.end_row();
                    }
                });
        });
    if let Some((name, enabled)) = changed {
        app.validator.set_test_enabled(&name, enabled);
        app.persist_validator_preferences();
    }
    if let Some((name, severity)) = severity_changed {
        app.validator.set_severity_override(&name, severity);
        app.persist_validator_preferences();
    }

    ui.separator();
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(RichText::new(tr.t("Tag checker rules")).strong());
        if ui.small_button(tr.t("Enable all")).clicked() {
            app.validator.disabled_checker_styles.clear();
            app.persist_validator_preferences();
        }
        if ui.small_button(tr.t("Disable all")).clicked() {
            app.validator.disabled_checker_styles = crate::mapcss::checker::STYLESHEETS
                .iter()
                .map(|(id, _)| (*id).to_owned())
                .collect();
            app.persist_validator_preferences();
        }
    });
    ui.label(
        RichText::new(
            tr.t(
                "The MapCSS tag-checker stylesheets from JOSM's validator rules. \
                 Untick one to leave its rules out of every run.",
            ),
        )
        .weak()
        .size(11.0),
    );
    let mut style_change = None;
    egui::Grid::new("preferences_checker_grid")
        .num_columns(2)
        .spacing([16.0, 3.0])
        .striped(true)
        .show(ui, |ui| {
            for (id, label) in crate::mapcss::checker::STYLESHEETS {
                let mut enabled = app.validator.checker_style_enabled(id);
                if ui.checkbox(&mut enabled, *label).changed() {
                    style_change = Some(((*id).to_owned(), enabled));
                }
                ui.label("");
                ui.end_row();
            }
        });
    if let Some((id, enabled)) = style_change {
        app.validator.set_checker_style_enabled(&id, enabled);
        app.persist_validator_preferences();
    }
}

fn plugins_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    ui.label(RichText::new(tr.t("Plugins")).strong());
    ui.label(
        RichText::new(
            tr.t(
                "Built-in Rust modules and WASM plugins loaded from the plugin directory. \
                 A change here is saved immediately; Reload plugins applies it without \
                 restarting ROSM.",
            ),
        )
        .weak()
        .size(11.5),
    );
    if let Some(dir) = &app.plugin_dir {
        ui.label(
            RichText::new(format!("WASM directory: {}", dir.display()))
                .weak()
                .size(10.5),
        );
    }
    if ui
        .button(tr.t("Reload plugins"))
        .on_hover_text(tr.t("Rescan the WASM directory and start or stop the plugins enabled here now"))
        .clicked()
    {
        app.reload_plugins();
    }
    if ui
        .button(tr.t("Show log"))
        .on_hover_text(tr.t("Open the per-plugin log panel"))
        .clicked()
    {
        app.shell.plugin_log_open = true;
    }
    ui.separator();

    let user_dir = rosm_core::plugin::wasm::user_plugins_dir();
    let entries: Vec<_> = app
        .plugins
        .all()
        .map(|plugin| {
            (
                plugin.id().to_owned(),
                plugin.name().to_owned(),
                plugin.description().to_owned(),
                app.plugins.preference(plugin.id()).unwrap_or(false),
                app.plugins.is_active(plugin.id()),
                plugin.source_path().map(std::path::Path::to_path_buf),
                plugin.content_hash().map(str::to_owned),
                plugin.is_trusted(),
                plugin.trust_reason().map(str::to_owned),
            )
        })
        .collect();
    if entries.is_empty() {
        ui.label(RichText::new(tr.t("This build has no plugins registered.")).weak());
        return;
    }
    // A blocked module needs attention, so it goes above the ready ones.
    let mut entries = entries;
    entries.sort_by(|a, b| a.7.cmp(&b.7).then_with(|| a.1.cmp(&b.1)));

    let mut changed = false;
    let mut trust_request: Option<(std::path::PathBuf, String)> = None;
    let mut untrusted = Vec::new();
    for (id, name, description, mut enabled, active, source, hash, is_trusted, reason) in entries {
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.add_enabled_ui(is_trusted, |ui| {
                if ui.checkbox(&mut enabled, &name).changed() {
                    app.plugins.set_preference(&id, enabled);
                    changed = true;
                }
            });
            if !is_trusted {
                ui.label(RichText::new(tr.t("blocked: untrusted")).weak().size(10.5));
            } else if enabled != active {
                ui.label(RichText::new(tr.t("pending: Reload plugins")).weak().size(10.5));
            } else if active {
                ui.label(RichText::new(tr.t("running")).weak().size(10.5));
            }
        });
        crate::ui::rtl::horizontal(ui, |ui| {
            if let Some(hash) = &hash {
                ui.label(
                    RichText::new(format!("SHA-256: {hash}"))
                        .monospace()
                        .weak()
                        .size(10.0),
                )
                .on_hover_text(tr.t("Identity recorded by the trust allow-list"));
            }
            if !is_trusted
                && let (Some(hash), Some(source)) = (&hash, &source)
                && ui
                    .button(tr.t("Trust this build"))
                    .on_hover_text(tr.t("Add this module's SHA-256 to the config allow-list and rescan"))
                    .clicked()
            {
                trust_request = Some((source.clone(), hash.clone()));
            }
        });
        ui.label(RichText::new(description).weak().size(11.0));
        if let Some(source) = &source {
            let outside = match &user_dir {
                Some(dir) => source.parent() != Some(dir.as_path()),
                None => true,
            };
            if outside {
                untrusted.push(format!("{} ({id}) is loaded from {}", name, source.display()));
            }
            if !is_trusted {
                let full_reason = reason
                    .as_deref()
                    .unwrap_or("not in the trusted allow-list");
                // The hash is already on its own line, so the short reason
                // keeps the tab compact; the full text is the tooltip.
                let short_reason = full_reason
                    .split(" (SHA-256")
                    .next()
                    .unwrap_or(full_reason)
                    .trim_end_matches(';');
                ui.colored_label(
                    egui::Color32::from_rgb(230, 160, 40),
                    RichText::new(format!("Disabled: {short_reason}")).size(10.5),
                )
                .on_hover_text(full_reason);
            }
        }
        ui.add_space(5.0);
    }
    if changed {
        app.remember_ui_settings();
    }
    if let Some((path, hash)) = trust_request {
        app.trust_plugin(&path, &hash);
    }

    if !untrusted.is_empty() {
        ui.separator();
        ui.colored_label(
            egui::Color32::from_rgb(230, 160, 40),
            RichText::new(tr.t("Plugins outside the user plugin directory")).strong(),
        );
        let trusted = user_dir
            .as_ref()
            .map(|dir| dir.display().to_string())
            .unwrap_or_else(|| "the user plugin directory".to_owned());
        ui.label(
            RichText::new(tr.tf(
                "Trusted location: {0}. A guest elsewhere stays disabled until its \
                 SHA-256 is on the allow-list; it never runs silently.",
                &[&trusted],
            ))
            .weak()
            .size(10.5),
        );
        for line in &untrusted {
            ui.colored_label(egui::Color32::from_rgb(230, 160, 40), line)
                .on_hover_text(tr.t("This module is outside the user plugin directory"));
        }
    }

    if !app.plugin_errors.is_empty() {
        ui.separator();
        ui.label(RichText::new(tr.t("Skipped WASM plugins")).strong());
        for error in &app.plugin_errors {
            ui.label(RichText::new(error).weak().size(10.5));
        }
    }

    if !app.plugin_mode_errors.is_empty() {
        ui.separator();
        ui.label(RichText::new(tr.t("Plugin map mode problems")).strong());
        for error in &app.plugin_mode_errors {
            ui.label(RichText::new(error).weak().size(10.5));
        }
    }

    if !app.plugins.disabled_plugins().is_empty() {
        ui.separator();
        ui.label(RichText::new(tr.t("Disabled this session")).strong());
        for (id, reason) in app.plugins.disabled_plugins() {
            ui.label(
                RichText::new(format!("{id}: {reason}"))
                    .weak()
                    .size(10.5),
            );
        }
    }

    buildings_tools_settings(app, ui);

    ui.separator();
    ui.label(
        RichText::new(
            tr.t(
                "A plugin can add validator checks, map overlays and map modes. See DESIGN.md, \
                 section Plugins, for the trait, the WASM ABI and how to build a guest.",
            ),
        )
        .weak()
        .size(11.0),
    );
}

/// The Buildings tools options, shown when the bundled guest is registered.
///
/// The values go into the guest's own setting store, which the map mode reads
/// on every event, so a change applies to the next building without a reload.
fn buildings_tools_settings(app: &mut RosmApp, ui: &mut egui::Ui) {
    const ID: &str = "buildings-tools";
    let Some(plugin) = app.plugins.plugin(ID) else {
        return;
    };
    let settings = plugin.plugin_settings();
    let enabled = app.plugins.preference(ID).unwrap_or(false);
    ui.separator();
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(RichText::new("Buildings tools options").strong());
        ui.label(
            RichText::new(if enabled { "enabled" } else { "disabled" })
                .weak()
                .size(10.5),
        );
    });
    ui.label(
        RichText::new(
            "The plugin's own settings; the Buildings map mode reads them on every event.",
        )
        .weak()
        .size(11.0),
    );

    let mut writes: Vec<(&'static str, String)> = Vec::new();

    ui.label(
        RichText::new("Tags applied to every new building")
            .strong()
            .size(11.5),
    );
    let mut tags: std::collections::BTreeMap<String, String> = match settings.get("tags") {
        Some(text) => serde_json::from_str(text).unwrap_or_default(),
        // No stored value: show the default the guest would use.
        None => std::collections::BTreeMap::from([(
            "building".to_owned(),
            "yes".to_owned(),
        )]),
    };
    let mut tags_changed = false;
    let mut remove: Option<String> = None;
    egui::Grid::new("buildings_tools_tags")
        .num_columns(3)
        .spacing([8.0, 3.0])
        .show(ui, |ui| {
            for (key, value) in tags.iter_mut() {
                ui.label(RichText::new(key.as_str()).monospace());
                if ui
                    .add(egui::TextEdit::singleline(value).desired_width(180.0))
                    .changed()
                {
                    tags_changed = true;
                }
                if ui.small_button("x").on_hover_text("Remove this tag").clicked() {
                    remove = Some(key.clone());
                }
                ui.end_row();
            }
        });
    if let Some(key) = remove {
        tags.remove(&key);
        tags_changed = true;
    }
    let key_id = ui.scope_id().with("buildings-tools-new-tag-key");
    let value_id = ui.scope_id().with("buildings-tools-new-tag-value");
    let mut new_key: String = ui.data(|data| data.get_temp(key_id).unwrap_or_default());
    let mut new_value: String = ui.data(|data| data.get_temp(value_id).unwrap_or_default());
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.add(egui::TextEdit::singleline(&mut new_key).hint_text("key").desired_width(120.0));
        ui.add(
            egui::TextEdit::singleline(&mut new_value)
                .hint_text("value")
                .desired_width(180.0),
        );
        if ui.button("Add tag").clicked() && !new_key.trim().is_empty() {
            tags.insert(new_key.trim().to_owned(), new_value.clone());
            tags_changed = true;
            new_key.clear();
            new_value.clear();
        }
    });
    ui.data_mut(|data| {
        data.insert_temp(key_id, new_key);
        data.insert_temp(value_id, new_value);
    });
    if tags_changed && let Ok(text) = serde_json::to_string(&tags) {
        writes.push(("tags", text));
    }

    let mut width: f64 = settings
        .get("width")
        .and_then(|text| text.parse().ok())
        .unwrap_or(0.0);
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label("Width");
        if ui
            .add(
                egui::DragValue::new(&mut width)
                    .speed(0.5)
                    .range(-10_000.0..=10_000.0)
                    .suffix(" m"),
            )
            .changed()
        {
            writes.push(("width", width.to_string()));
        }
        ui.label(
            RichText::new("0 uses the drag gestures; a negative width flips the side")
                .weak()
                .size(10.5),
        );
    });

    let mut step: f64 = settings
        .get("length_step")
        .and_then(|text| text.parse().ok())
        .unwrap_or(0.0);
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label("Length step");
        if ui
            .add(
                egui::DragValue::new(&mut step)
                    .speed(0.5)
                    .range(0.0..=10_000.0)
                    .suffix(" m"),
            )
            .changed()
        {
            writes.push(("length_step", step.to_string()));
        }
        ui.label(RichText::new("0 disables the snap").weak().size(10.5));
    });

    let mut auto_select = settings
        .get("auto_select")
        .map(|text| text == "true")
        .unwrap_or(true);
    if ui
        .checkbox(&mut auto_select, "Select newly drawn building")
        .changed()
    {
        writes.push(("auto_select", auto_select.to_string()));
    }
    let mut replace = settings
        .get("auto_select_replace")
        .map(|text| text == "true")
        .unwrap_or(false);
    if ui
        .checkbox(&mut replace, "The selection replaces the existing one")
        .changed()
    {
        writes.push(("auto_select_replace", replace.to_string()));
    }
    let mut shape = settings
        .get("shape")
        .map(|text| text.to_ascii_lowercase())
        .unwrap_or_else(|| "rectangle".to_owned());
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label("Shape");
        let before = shape.clone();
        ui.radio_value(&mut shape, "rectangle".to_owned(), "Rectangle");
        ui.radio_value(&mut shape, "circle".to_owned(), "Circle");
        if shape != before {
            writes.push(("shape", shape.clone()));
        }
    });
    let mut big = settings
        .get("big_buildings")
        .map(|text| text == "true")
        .unwrap_or(false);
    if ui
        .checkbox(&mut big, "Big buildings mode")
        .on_hover_text("Shift on the second click uses the wall as the building's diagonal")
        .changed()
    {
        writes.push(("big_buildings", big.to_string()));
    }

    ui.add_space(4.0);
    ui.label(RichText::new("Address").strong().size(11.5));
    let mut use_address = settings
        .get("use_address")
        .map(|text| text == "true")
        .unwrap_or(false);
    if ui
        .checkbox(&mut use_address, "Use address")
        .on_hover_text("Write the street and house number on every new building")
        .changed()
    {
        writes.push(("use_address", use_address.to_string()));
    }
    let mut street = settings.get("street").cloned().unwrap_or_default();
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label("Street");
        if ui
            .add(
                egui::TextEdit::singleline(&mut street)
                    .hint_text("addr:street")
                    .desired_width(180.0),
            )
            .changed()
        {
            writes.push(("street", street.clone()));
        }
    });
    let mut number = settings
        .get("next_house_number")
        .cloned()
        .unwrap_or_default();
    let mut step: i64 = settings
        .get("step")
        .and_then(|text| text.parse().ok())
        .unwrap_or(2);
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label("Next house number");
        if ui
            .add(
                egui::TextEdit::singleline(&mut number)
                    .hint_text("12a")
                    .desired_width(80.0),
            )
            .changed()
        {
            writes.push(("next_house_number", number.clone()));
        }
        ui.label("Step");
        if ui
            .add(
                egui::DragValue::new(&mut step)
                    .speed(1.0)
                    .range(-1000..=1000),
            )
            .changed()
        {
            writes.push(("step", step.to_string()));
        }
    });
    ui.label(
        RichText::new("The number advances by Step after each building; a letter suffix is kept.")
            .weak()
            .size(10.5),
    );
    let mut use_nodes = settings
        .get("use_address_nodes")
        .map(|text| text == "true")
        .unwrap_or(false);
    if ui
        .checkbox(&mut use_nodes, "Use address nodes under buildings")
        .on_hover_text(
            "Merge a tagged address node inside the new building: copy its address \
             tags, move its relation memberships and delete it",
        )
        .changed()
    {
        writes.push(("use_address_nodes", use_nodes.to_string()));
    }
    ui.label(
        RichText::new(
            "While the mode is active, Alt+Z switches to Circle and Alt+R back to Rectangle.",
        )
        .weak()
        .size(10.5),
    );

    let changed = !writes.is_empty();
    let mut refused = false;
    for (key, value) in writes {
        if !app.plugins.set_plugin_setting(ID, key, &value) {
            refused = true;
        }
    }
    if changed {
        app.remember_ui_settings();
    }
    if refused {
        ui.colored_label(
            egui::Color32::from_rgb(230, 160, 40),
            "The plugin refused one setting: it is over the host limit",
        );
    }
}

fn backup_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    ui.label(RichText::new(tr.t("Autosave")).strong());
    let mut changed = ui
        .checkbox(
            &mut app.backup.enabled,
            tr.t("Periodically snapshot modified layers"),
        )
        .changed();
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(tr.t("Every"));
        let mut minutes = app.backup.interval_secs.div_ceil(60).max(1);
        if ui
            .add(
                egui::DragValue::new(&mut minutes)
                    .range(1..=120)
                    .suffix(" min"),
            )
            .changed()
        {
            app.backup.interval_secs = minutes * 60;
            changed = true;
        }
        if app.backup.last.is_some() {
            ui.label(
                RichText::new(
                    app.backup
                        .last_result
                        .clone()
                        .unwrap_or_else(|| "Autosave active".to_owned()),
                )
                .weak()
                .size(11.0),
            );
        }
    });
    let directory = app
        .autosave_dir()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "(no home directory)".to_owned());
    ui.label(
        RichText::new(format!("Directory: {directory}"))
            .weak()
            .size(11.5),
    );
    crate::ui::rtl::horizontal(ui, |ui| {
        if ui.button(tr.t("Save now")).clicked() {
            match app.autosave_now() {
                Ok(0) => {
                    app.shell.preferences.message =
                        Some(tr.t("No modified layer to autosave").to_owned());
                    app.shell.preferences.error = None;
                }
                Ok(count) => {
                    app.shell.preferences.message =
                        Some(format!("{} {count}", tr.t("Autosaved")));
                    app.shell.preferences.error = None;
                }
                Err(error) => {
                    app.shell.preferences.error = Some(error);
                    app.shell.preferences.message = None;
                }
            }
        }
    });

    ui.separator();
    ui.label(RichText::new(tr.t("Session restore")).strong());
    let mut policy_changed = false;
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        for policy in crate::autosave::RestorePolicy::ALL {
            if ui
                .selectable_value(&mut app.backup.restore_policy, policy, tr.t(policy.label()))
                .changed()
            {
                policy_changed = true;
            }
        }
    });
    ui.label(
        RichText::new(
            tr.t(
                "The open data layers, their sources and the viewport are remembered on \
                 exit. \"Always restore\" reopens them without asking, \"Ask\" shows the \
                 session prompt, \"Never restore\" keeps the last session ignored.",
            ),
        )
        .weak()
        .size(11.5),
    );
    if let Some(path) = crate::session::default_session_path() {
        ui.label(
            RichText::new(format!("Session file: {}", path.display()))
                .weak()
                .size(11.0),
        );
    }

    ui.separator();
    ui.label(
        RichText::new(
            tr.t(
                "Autosave keeps one OSM XML file per modified layer plus a manifest. On \
                 a crash the recovery dialog offers them back; after a normal save or \
                 discard they are deleted.",
            ),
        )
        .weak()
        .size(11.5),
    );
    if changed || policy_changed {
        app.remember_ui_settings();
    }
}

fn advanced_tab(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let path = app
        .settings_path
        .clone()
        .or_else(crate::settings::SavedSettings::default_path);
    let overrides: usize = app
        .map
        .style
        .setting_overrides()
        .values()
        .map(std::collections::HashMap::len)
        .sum();
    ui.separator();
    crate::ui::rtl::horizontal(ui, |ui| {
        if ui.button(tr.t("Save configuration now")).clicked() {
            match app.persist_settings() {
                Ok(()) => {
                    app.shell.preferences.error = None;
                    app.shell.preferences.message =
                        Some(tr.t("Configuration saved.").to_owned());
                }
                Err(error) => app.shell.preferences.error = Some(error),
            }
        }
        if ui
            .button(tr.t("Load style settings…"))
            .on_hover_text(tr.t("Open the active style's setting::* toggles"))
            .clicked()
        {
            app.shell.style_settings_dialog = true;
            app.shell.style_settings_error = None;
        }
    });
    ui.separator();
    ui.label(RichText::new(tr.t("Raw configuration")).strong());
    if !app.shell.preferences.config_loaded {
        app.shell.preferences.config_text = path
            .as_ref()
            .filter(|path| path.exists())
            .and_then(|path| std::fs::read_to_string(path).ok())
            .unwrap_or_default();
        app.shell.preferences.config_loaded = true;
    }
    ui.label(
        RichText::new(
            tr.t(
                "Edit the config file as text. Apply validates the file, writes it \
                 and reloads every setting; a rejected file changes nothing.",
            ),
        )
        .weak()
        .size(11.5),
    );
    ui.add(
        egui::TextEdit::multiline(&mut app.shell.preferences.config_text)
            .code_editor()
            .desired_width(f32::INFINITY)
            .desired_rows(8),
    );
    crate::ui::rtl::horizontal(ui, |ui| {
        if ui.button(tr.t("Apply text")).clicked() {
            let text = app.shell.preferences.config_text.clone();
            match app.apply_config_text(&text) {
                Ok(()) => {
                    app.shell.preferences.error = None;
                    app.shell.preferences.message =
                        Some(tr.t("Configuration text applied.").to_owned());
                }
                Err(error) => {
                    app.shell.preferences.error = Some(error);
                    app.shell.preferences.message = None;
                }
            }
        }
        if ui.button(tr.t("Reload from file")).clicked() {
            app.shell.preferences.config_loaded = false;
            app.shell.preferences.error = None;
        }
    });
    ui.separator();
    egui::Grid::new("preferences_advanced")
        .num_columns(2)
        .spacing([18.0, 5.0])
        .striped(true)
        .show(ui, |ui| {
            ui.label(tr.t("Config file"));
            ui.monospace(
                path.as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| tr.t("not configured").to_owned()),
            );
            ui.end_row();
            ui.label(tr.t("OSM API"));
            ui.monospace(app.api.config().base_url.clone());
            ui.end_row();
            ui.label(tr.t("Map style id"));
            ui.monospace(app.map.style.source_id.clone());
            ui.end_row();
            ui.label(tr.t("Style setting overrides"));
            ui.monospace(overrides.to_string());
            ui.end_row();
            ui.label(tr.t("Remote control"));
            ui.monospace(match app.remote_control.bound_port() {
                Some(port) => format!("http://127.0.0.1:{port}/"),
                None => tr.t("off").to_owned(),
            });
            ui.end_row();
            ui.label(tr.t("Styles directory"));
            ui.monospace(
                std::env::var("ROSM_STYLES_DIR")
                    .unwrap_or_else(|_| "~/.config/rosm/styles".to_owned()),
            );
            ui.end_row();
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn tabs_have_unique_labels_and_keywords() {
        let labels: HashSet<_> = PreferencesTab::ALL.iter().map(|tab| tab.label()).collect();
        assert_eq!(labels.len(), PreferencesTab::ALL.len());
        assert_eq!(PreferencesTab::default(), PreferencesTab::Display);
        for tab in PreferencesTab::ALL {
            assert!(!tab.keywords().is_empty(), "{tab:?}");
        }
    }

    #[test]
    fn search_matches_labels_and_keywords() {
        assert!(PreferencesTab::Display.matches("theme"));
        assert!(PreferencesTab::Display.matches("WAYS"));
        assert!(PreferencesTab::Server.matches("oauth"));
        assert!(PreferencesTab::Server.matches("token"));
        assert!(PreferencesTab::RemoteControl.matches("port"));
        assert!(PreferencesTab::Shortcuts.matches("keyboard"));
        assert!(PreferencesTab::MapStyle.matches("mapcss"));
        assert!(PreferencesTab::Rendering.matches("hud"));
        assert!(PreferencesTab::Rendering.matches("adaptive"));
        assert!(PreferencesTab::Audio.matches("paplay"));
        assert!(PreferencesTab::Audio.matches("sync"));
        assert!(PreferencesTab::Audio.matches("play head"));
        assert!(PreferencesTab::Presets.matches("tagging"));
        assert!(PreferencesTab::Presets.matches("preset"));
        assert!(PreferencesTab::Projection.matches("mercator"));
        assert!(PreferencesTab::Projection.matches("epsg"));
        assert!(PreferencesTab::Advanced.matches("config"));
        assert!(!PreferencesTab::Display.matches("oauth"));
        assert!(PreferencesTab::Display.matches("  "));
    }

    #[test]
    fn visible_tabs_filter_in_order() {
        assert_eq!(visible_tabs(""), PreferencesTab::ALL.to_vec());
        assert_eq!(visible_tabs("oauth"), vec![PreferencesTab::Server]);
        assert_eq!(visible_tabs("theme"), vec![PreferencesTab::Display]);
        assert_eq!(visible_tabs("port"), vec![PreferencesTab::RemoteControl]);
        assert_eq!(visible_tabs("plugin"), vec![PreferencesTab::Plugins]);
        assert!(visible_tabs("nonsense").is_empty());
    }

    #[test]
    fn script_keys_select_a_tab() {        assert_eq!(
            PreferencesTab::from_key("display"),
            Some(PreferencesTab::Display)
        );
        assert_eq!(
            PreferencesTab::from_key("Map style"),
            Some(PreferencesTab::MapStyle)
        );
        assert_eq!(
            PreferencesTab::from_key("presets"),
            Some(PreferencesTab::Presets)
        );
        assert_eq!(
            PreferencesTab::from_key("tagging"),
            Some(PreferencesTab::Presets)
        );
        assert_eq!(
            PreferencesTab::from_key("projection"),
            Some(PreferencesTab::Projection)
        );
        assert_eq!(
            PreferencesTab::from_key("wgs84"),
            Some(PreferencesTab::Projection)
        );
        assert_eq!(
            PreferencesTab::from_key("oauth"),
            Some(PreferencesTab::Server)
        );
        assert_eq!(
            PreferencesTab::from_key("remote"),
            Some(PreferencesTab::RemoteControl)
        );
        assert_eq!(
            PreferencesTab::from_key("keys"),
            Some(PreferencesTab::Shortcuts)
        );
        assert_eq!(
            PreferencesTab::from_key("validation"),
            Some(PreferencesTab::Validator)
        );
        assert!(PreferencesTab::Validator.matches("checks"));
        assert_eq!(
            PreferencesTab::from_key("plugin"),
            Some(PreferencesTab::Plugins)
        );
        assert_eq!(
            PreferencesTab::from_key("extensions"),
            Some(PreferencesTab::Plugins)
        );
        assert_eq!(
            PreferencesTab::from_key("config"),
            Some(PreferencesTab::Advanced)
        );
        assert_eq!(PreferencesTab::from_key("no such tab"), None);
        assert_eq!(
            PreferencesTab::from_key("performance"),
            Some(PreferencesTab::Rendering)
        );
        assert_eq!(
            PreferencesTab::from_key("hud"),
            Some(PreferencesTab::Rendering)
        );
        assert_eq!(
            PreferencesTab::from_key("audio"),
            Some(PreferencesTab::Audio)
        );
        assert_eq!(
            PreferencesTab::from_key("aplay"),
            Some(PreferencesTab::Audio)
        );
    }

    #[test]
    fn preset_sources_show_counts_errors_and_notes() {
        use rosm_core::preset::xml::PresetSource;
        let builtin = PresetSource {
            name: "Built-in catalogue".to_owned(),
            preset_count: 914,
            ..PresetSource::default()
        };
        assert_eq!(preset_source_row(&builtin), "Built-in catalogue: 914 preset(s)");
        let broken = PresetSource {
            name: "/tmp/broken.xml".to_owned(),
            error: Some("empty or malformed preset XML".to_owned()),
            ..PresetSource::default()
        };
        assert!(preset_source_row(&broken).contains("error: empty or malformed preset XML"));
        let clash = PresetSource {
            name: "/tmp/mine.xml".to_owned(),
            preset_count: 1,
            notes: vec!["renamed Bench [node] to Bench (custom)".to_owned()],
            ..PresetSource::default()
        };
        assert!(preset_source_row(&clash).contains("renamed Bench"));
    }

    #[test]
    fn colour_hex_values_parse_and_format() {
        let color = parse_hex_color("#102030").unwrap();
        assert_eq!(color, egui::Color32::from_rgb(0x10, 0x20, 0x30));
        assert_eq!(color_hex(color), "#102030");
        assert_eq!(
            parse_hex_color("#f80"),
            Some(egui::Color32::from_rgb(255, 136, 0))
        );
        assert_eq!(parse_hex_color("not a colour"), None);
    }

    fn painted_texts(app: &mut RosmApp) -> Vec<String> {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        // Tall enough that every menu row paints, not just the first screen.
        input.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1024.0, 4000.0),
        ));
        let mut output = ctx.run_ui(input, |ui| {
            crate::ui::theme::apply(ui.ctx(), app.shell.theme, app.shell.font_size);
            egui::ScrollArea::vertical().show(ui, |ui| menu_tab(app, ui));
        });
        output.textures_delta.clear();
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
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut texts);
        }
        texts
    }

    #[test]
    fn the_menu_tab_lists_menus_entries_and_the_reset() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        let texts = painted_texts(&mut app);
        for expected in ["File", "Edit", "View", "Help", "Open…", "Selection"] {
            assert!(
                texts.iter().any(|text| text == expected),
                "{expected:?} missing from the Menu tab: {texts:?}"
            );
        }
        // The dynamic menus are configurable as a whole.
        assert!(texts.iter().any(|text| text == "Presets"), "{texts:?}");
        // Hiding a menu only unticks it: the row stays so it can be shown
        // again without restoring every default.
        app.shell
            .menu
            .set_menu_visible(crate::ui::menu_layout::MenuBar::Help, false);
        let texts = painted_texts(&mut app);
        assert!(texts.iter().any(|text| text == "Help"), "{texts:?}");
    }

    #[test]
    fn grid_spacing_is_clamped_to_a_usable_range() {
        let mut grid = crate::ui::GridSettings::default();
        grid.set_spacing(0.0);
        assert!((grid.spacing_deg - 1e-5).abs() < 1e-12);
        grid.set_spacing(90.0);
        assert_eq!(grid.spacing_deg, 10.0);
        grid.set_spacing_m(0.0);
        assert_eq!(grid.spacing_m, 1.0);
        grid.set_spacing_m(1e9);
        assert_eq!(grid.spacing_m, 1_000_000.0);
        grid.set_rotation(-20.0);
        assert!((grid.rotation_deg - 70.0).abs() < 1e-9);
        grid.set_rotation(100.0);
        assert!((grid.rotation_deg - 10.0).abs() < 1e-9);
        grid.set_rotation(90.0);
        assert_eq!(grid.rotation_deg, 0.0);
        grid.set_rotation(f64::NAN);
        assert_eq!(grid.rotation_deg, 0.0);
    }
}
