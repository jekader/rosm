//! The toolbar row and its Preferences editor.
//!
//! JOSM's `ToolbarPreferences` lets the user add, remove and reorder toolbar
//! buttons; this port covers the buttons the ROSM shell has. The order and
//! hidden set live in [`ToolbarPrefs`] so they can be persisted and restored
//! without a window, and the toolbar renders the same list the editor shows.

use std::collections::BTreeSet;

use egui::{Button, Margin, RichText};

use super::icons;
use super::shortcuts::Command;
use super::theme;
use crate::app::RosmApp;

/// One configurable toolbar button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ToolbarItem {
    Open,
    Save,
    Download,
    Upload,
    Undo,
    Redo,
    Search,
    Preferences,
    Split,
    Combine,
    Close,
    Reverse,
    Mirror,
}

impl ToolbarItem {
    pub const ALL: [Self; 13] = [
        Self::Open,
        Self::Save,
        Self::Download,
        Self::Upload,
        Self::Undo,
        Self::Redo,
        Self::Search,
        Self::Preferences,
        Self::Split,
        Self::Combine,
        Self::Close,
        Self::Reverse,
        Self::Mirror,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Save => "save",
            Self::Download => "download",
            Self::Upload => "upload",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Search => "search",
            Self::Preferences => "preferences",
            Self::Split => "split",
            Self::Combine => "combine",
            Self::Close => "close",
            Self::Reverse => "reverse",
            Self::Mirror => "mirror",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|item| item.key() == key.trim())
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Save => "Save",
            Self::Download => "Download",
            Self::Upload => "Upload",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
            Self::Search => "Search",
            Self::Preferences => "Preferences",
            Self::Split => "Split",
            Self::Combine => "Combine",
            Self::Close => "Close",
            Self::Reverse => "Reverse",
            Self::Mirror => "Mirror",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Open => "Open an OSM file",
            Self::Save => "Save the active layer",
            Self::Download => "Open the download dialog",
            Self::Upload => "Upload the pending changes",
            Self::Undo => "Undo the last edit",
            Self::Redo => "Redo the last undone edit",
            Self::Search => "Search for objects",
            Self::Preferences => "Open the preferences",
            Self::Split => "Split the selected way",
            Self::Combine => "Combine the selected ways",
            Self::Close => "Close the selected open way",
            Self::Reverse => "Reverse the selected ways",
            Self::Mirror => "Mirror the selection east-west",
        }
    }

    /// The inlined JOSM icon drawn by the toolbar button.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Save => "save",
            Self::Download => "download",
            Self::Upload => "upload",
            Self::Undo => "undo",
            Self::Redo => "redo",
            // JOSM's default toolbar puts the search dialog and the
            // preferences right after undo/redo.
            Self::Search => "dialogs/search",
            Self::Preferences => "preference",
            Self::Split => "mapmode/splitway",
            Self::Combine => "combineway",
            Self::Close => "closedway",
            Self::Reverse => "wayflip",
            Self::Mirror => "mirror",
        }
    }

    /// Whether moving from this item to the previous one should insert a
    /// separator in the default order.
    fn starts_group(self) -> bool {
        matches!(
            self,
            Self::Download | Self::Undo | Self::Search | Self::Split
        )
    }
}

/// The customizable toolbar order and hidden buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolbarPrefs {
    pub order: Vec<ToolbarItem>,
    pub hidden: BTreeSet<ToolbarItem>,
    /// Whether the Toolbar preferences window is open.
    pub open: bool,
}

impl Default for ToolbarPrefs {
    fn default() -> Self {
        Self {
            order: ToolbarItem::ALL.to_vec(),
            hidden: BTreeSet::new(),
            open: false,
        }
    }
}

impl ToolbarPrefs {
    pub fn visible(&self) -> impl Iterator<Item = ToolbarItem> + '_ {
        self.order
            .iter()
            .copied()
            .filter(|item| !self.hidden.contains(item))
    }

    pub fn is_visible(&self, item: ToolbarItem) -> bool {
        !self.hidden.contains(&item)
    }

    pub fn set_visible(&mut self, item: ToolbarItem, visible: bool) {
        if visible {
            self.hidden.remove(&item);
            if !self.order.contains(&item) {
                self.order.push(item);
            }
        } else {
            self.hidden.insert(item);
        }
    }

    /// Moves `index` by `delta` (`-1` up, `+1` down), clamped to the ends.
    pub fn move_item(&mut self, index: usize, delta: isize) {
        if index >= self.order.len() {
            return;
        }
        let target = index as isize + delta;
        if target < 0 || target as usize >= self.order.len() {
            return;
        }
        self.order.swap(index, target as usize);
    }

    pub fn reset(&mut self) {
        self.order = ToolbarItem::ALL.to_vec();
        self.hidden.clear();
    }

    pub fn order_keys(&self) -> Vec<String> {
        self.order
            .iter()
            .map(|item| item.key().to_owned())
            .collect()
    }

    pub fn hidden_keys(&self) -> Vec<String> {
        self.hidden
            .iter()
            .map(|item| item.key().to_owned())
            .collect()
    }

    /// Restores a saved order/hidden set, ignoring unknown keys and appending
    /// buttons a newer build added so none disappears silently.
    pub fn restore(&mut self, order: &[String], hidden: &[String]) {
        let mut restored: Vec<ToolbarItem> = order
            .iter()
            .filter_map(|key| ToolbarItem::from_key(key))
            .collect();
        for item in ToolbarItem::ALL {
            if !restored.contains(&item) {
                restored.push(item);
            }
        }
        self.order = restored;
        self.hidden = hidden
            .iter()
            .filter_map(|key| ToolbarItem::from_key(key))
            .collect();
    }
}

pub fn show(app: &mut RosmApp, ui: &mut egui::Ui) {
    let scale = app.shell.chrome_scale();
    egui::Panel::top("toolbar")
        .frame(
            egui::Frame::new()
                .fill(theme::toolbar_bg(ui.visuals().dark_mode))
                .inner_margin(theme::scaled_margin(
                    app.shell.font_size,
                    Margin::symmetric(8, 4),
                )),
        )
        .show(ui, |ui| {
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                let items: Vec<ToolbarItem> = app.shell.toolbar.visible().collect();
                for (index, item) in items.iter().copied().enumerate() {
                    if index > 0 && item.starts_group() {
                        ui.separator();
                    }
                    toolbar_button(app, ui, item);
                }
                // Plugin map modes are dynamic, so they sit after the
                // configurable buttons instead of in the ToolbarPrefs order.
                if !app.plugin_map_modes.is_empty() {
                    ui.separator();
                    let modes = app.plugin_map_modes.clone();
                    for (plugin_id, mode) in modes {
                        let Some(icon) = icons::map_mode_icon(&mode.icon) else {
                            continue;
                        };
                        let active = app.plugin_mode.as_ref().is_some_and(|active| {
                            active.plugin_id == plugin_id && active.mode.id == mode.id
                        });
                        let shortcut = mode
                            .shortcut
                            .as_deref()
                            .map(|text| format!(" ({text})"))
                            .unwrap_or_default();
                        let label = format!("{} map mode{shortcut}", mode.name);
                        if icons::icon_button(
                            ui,
                            icon,
                            active,
                            true,
                            egui::vec2(26.0, 22.0) * scale,
                            &label,
                        ) {
                            app.toggle_plugin_map_mode(&plugin_id, &mode.id);
                        }
                    }
                }
            });
        });
}

fn toolbar_button(app: &mut RosmApp, ui: &mut egui::Ui, item: ToolbarItem) {
    let tr = app.shell.language;
    let icon_size = egui::vec2(26.0, 22.0) * app.shell.chrome_scale();
    let enabled = match item {
        ToolbarItem::Open
        | ToolbarItem::Save
        | ToolbarItem::Download
        | ToolbarItem::Undo
        | ToolbarItem::Redo
        | ToolbarItem::Search
        | ToolbarItem::Preferences => true,
        ToolbarItem::Upload => app.can_upload(),
        ToolbarItem::Split => app.can_split_way(),
        ToolbarItem::Combine => app.can_combine_ways(),
        ToolbarItem::Close => app.can_close_way(),
        ToolbarItem::Reverse => app.can_reverse_ways(),
        ToolbarItem::Mirror => app.can_mirror_selection(),
    };
    // Undo and redo name what they would undo, the rest keep their action name.
    let label = match item {
        ToolbarItem::Open => tr.t("Open an OSM file (Ctrl+O)").to_owned(),
        ToolbarItem::Save => tr.t("Save the OSM file (Ctrl+S)").to_owned(),
        ToolbarItem::Download => tr.t("Download from OSM…").to_owned(),
        ToolbarItem::Upload => {
            if enabled {
                tr.t("Upload the pending changes to OSM").to_owned()
            } else {
                tr.t("Upload changes (no changes yet)").to_owned()
            }
        }
        ToolbarItem::Undo => match app.editor.undo_label() {
            Some(last) => format!("{} {last} (Ctrl+Z)", tr.t("Undo")),
            None => format!("{} (Ctrl+Z)", tr.t("Undo")),
        },
        ToolbarItem::Redo => match app.editor.redo_label() {
            Some(last) => format!("{} {last} (Ctrl+Y)", tr.t("Redo")),
            None => format!("{} (Ctrl+Y)", tr.t("Redo")),
        },
        ToolbarItem::Split => tr
            .t("Split the selected way at the selected nodes (P)")
            .to_owned(),
        ToolbarItem::Combine => tr.t("Combine the selected ways (C)").to_owned(),
        ToolbarItem::Close => tr.t("Close the selected open way (Shift+C)").to_owned(),
        ToolbarItem::Reverse => tr.t("Reverse the selected ways (R)").to_owned(),
        ToolbarItem::Mirror => tr.t("Mirror the selection east-west (Shift+M)").to_owned(),
        ToolbarItem::Search => tr.t("Search for objects (Ctrl+F)").to_owned(),
        ToolbarItem::Preferences => tr.t("Preferences (Ctrl+,)").to_owned(),
    };
    let clicked = if item == ToolbarItem::Save && app.dirty {
        icons::icon_button_with_badge(ui, item.icon(), false, enabled, icon_size, &label)
    } else {
        icons::icon_button(ui, item.icon(), false, enabled, icon_size, &label)
    };
    if !clicked {
        return;
    }
    match item {
        ToolbarItem::Download => app.open_download_dialog(),
        ToolbarItem::Upload => app.open_upload_dialog(),
        ToolbarItem::Open => app.run_command(Command::Open, ui.ctx()),
        ToolbarItem::Save => app.run_command(Command::Save, ui.ctx()),
        ToolbarItem::Undo => app.run_command(Command::Undo, ui.ctx()),
        ToolbarItem::Redo => app.run_command(Command::Redo, ui.ctx()),
        ToolbarItem::Split => app.run_command(Command::SplitWay, ui.ctx()),
        ToolbarItem::Combine => app.run_command(Command::CombineWays, ui.ctx()),
        ToolbarItem::Close => app.run_command(Command::CloseWay, ui.ctx()),
        ToolbarItem::Reverse => app.run_command(Command::ReverseWay, ui.ctx()),
        ToolbarItem::Mirror => app.run_command(Command::Mirror, ui.ctx()),
        ToolbarItem::Search => app.run_command(Command::Search, ui.ctx()),
        ToolbarItem::Preferences => app.run_command(Command::Preferences, ui.ctx()),
    }
}

/// JOSM's Toolbar preferences: reorder and show/hide buttons.
pub fn preferences_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.shell.toolbar.open {
        return;
    }
    let mut open = true;
    let mut move_item: Option<(usize, isize)> = None;
    let mut visibility: Option<(ToolbarItem, bool)> = None;
    let mut reset = false;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "toolbar_preferences",
        tr.t("Toolbar"),
        egui::vec2(460.0, 420.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| {
        ui.label(
            RichText::new(tr.t(
                "Tick the buttons the toolbar shows and move them up or down. \
                     The left-to-right order here is the toolbar order.",
            ))
            .weak()
            .size(11.5),
        );
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("toolbar_prefs_rows")
            .max_height(360.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (index, item) in app.shell.toolbar.order.clone().into_iter().enumerate() {
                    crate::ui::rtl::horizontal(ui, |ui| {
                        let mut visible = app.shell.toolbar.is_visible(item);
                        if ui.checkbox(&mut visible, tr.t(item.label())).changed() {
                            visibility = Some((item, visible));
                        }
                        ui.label(RichText::new(tr.t(item.description())).weak().size(11.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    index + 1 < app.shell.toolbar.order.len(),
                                    Button::new(tr.t("Down")),
                                )
                                .clicked()
                            {
                                move_item = Some((index, 1));
                            }
                            if ui.add_enabled(index > 0, Button::new(tr.t("Up"))).clicked() {
                                move_item = Some((index, -1));
                            }
                        });
                    });
                }
            });
        ui.separator();
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui.button(tr.t("Reset to the default toolbar")).clicked() {
                reset = true;
            }
            if ui.button(tr.t("Close")).clicked() {
                app.shell.toolbar.open = false;
            }
        });
    });
    if !open {
        app.shell.toolbar.open = false;
    }
    if let Some((index, delta)) = move_item {
        app.shell.toolbar.move_item(index, delta);
        app.remember_ui_settings();
    }
    if let Some((item, visible)) = visibility {
        app.shell.toolbar.set_visible(item, visible);
        app.remember_ui_settings();
    }
    if reset {
        app.shell.toolbar.reset();
        app.remember_ui_settings();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_toolbar_item_has_a_drawable_icon_and_label() {
        for item in ToolbarItem::ALL {
            assert!(!item.label().is_empty(), "{item:?} has a label");
            assert!(!item.description().is_empty(), "{item:?} has a description");
            let shape = icons::load(item.icon())
                .unwrap_or_else(|| panic!("{item:?}: {} parses", item.icon()));
            assert!(!shape.is_empty(), "{item:?}: {} draws", item.icon());
        }
    }

    #[test]
    fn the_default_toolbar_lists_every_button_in_order() {
        let prefs = ToolbarPrefs::default();
        assert_eq!(prefs.visible().collect::<Vec<_>>(), ToolbarItem::ALL);
        assert_eq!(prefs.order_keys().len(), ToolbarItem::ALL.len());
    }

    #[test]
    fn search_and_preferences_sit_where_josms_toolbar_has_them() {
        // JOSM's default toolbar: open save download upload | undo redo |
        // search preference | split …
        let prefs = ToolbarPrefs::default();
        let position = |item: ToolbarItem| {
            prefs
                .order
                .iter()
                .position(|candidate| *candidate == item)
                .unwrap()
        };
        assert_eq!(position(ToolbarItem::Search), position(ToolbarItem::Redo) + 1);
        assert_eq!(
            position(ToolbarItem::Preferences),
            position(ToolbarItem::Search) + 1
        );
        assert_eq!(position(ToolbarItem::Split), position(ToolbarItem::Preferences) + 1);
        assert!(ToolbarItem::Search.starts_group());
        assert!(ToolbarItem::Split.starts_group());
        assert_eq!(ToolbarItem::Search.key(), "search");
        assert_eq!(ToolbarItem::Preferences.key(), "preferences");
        // The actions behind them are the search dialog and the preferences.
        assert_eq!(ToolbarItem::Search.icon(), "dialogs/search");
        assert_eq!(ToolbarItem::Preferences.icon(), "preference");
    }

    #[test]
    fn moving_and_hiding_buttons_changes_the_visible_order() {
        let mut prefs = ToolbarPrefs::default();
        prefs.move_item(0, 1);
        assert_eq!(prefs.order[0], ToolbarItem::Save);
        assert_eq!(prefs.order[1], ToolbarItem::Open);
        prefs.move_item(1, -1);
        assert_eq!(prefs.order[0], ToolbarItem::Open);

        prefs.set_visible(ToolbarItem::Save, false);
        assert!(!prefs.visible().any(|item| item == ToolbarItem::Save));
        assert_eq!(prefs.hidden_keys(), vec!["save"]);
        prefs.set_visible(ToolbarItem::Save, true);
        assert!(prefs.visible().any(|item| item == ToolbarItem::Save));

        prefs.set_visible(ToolbarItem::Mirror, false);
        prefs.reset();
        assert_eq!(prefs.visible().collect::<Vec<_>>(), ToolbarItem::ALL);
    }

    #[test]
    fn restore_keeps_known_keys_and_appends_new_buttons() {
        let mut prefs = ToolbarPrefs::default();
        prefs.restore(
            &["mirror".to_owned(), "open".to_owned(), "unknown".to_owned()],
            &["split".to_owned(), "nope".to_owned()],
        );
        assert_eq!(prefs.order[0], ToolbarItem::Mirror);
        assert_eq!(prefs.order[1], ToolbarItem::Open);
        assert_eq!(prefs.order.len(), ToolbarItem::ALL.len());
        assert!(prefs.order.contains(&ToolbarItem::Split));
        assert!(!prefs.is_visible(ToolbarItem::Split));
        assert!(!prefs.hidden_keys().contains(&"nope".to_owned()));
        assert!(prefs.is_visible(ToolbarItem::Mirror));
    }

    #[test]
    fn the_preferences_window_is_a_transient_flag() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        app.shell.toolbar.open = true;
        assert!(app.shell.toolbar.open);
        app.shell.toolbar.open = false;
        assert!(!app.shell.toolbar.open);
    }
}
