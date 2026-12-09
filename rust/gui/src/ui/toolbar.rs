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
    Split,
    Combine,
    Close,
    Reverse,
    Mirror,
}

impl ToolbarItem {
    pub const ALL: [Self; 11] = [
        Self::Open,
        Self::Save,
        Self::Download,
        Self::Upload,
        Self::Undo,
        Self::Redo,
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
            Self::Split => "split",
            Self::Combine => "combine",
            Self::Close => "close",
            Self::Reverse => "reverse",
            Self::Mirror => "mirror",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|item| item.key() == key.trim())
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Save => "Save",
            Self::Download => "Download",
            Self::Upload => "Upload",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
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
            Self::Split => "Split the selected way",
            Self::Combine => "Combine the selected ways",
            Self::Close => "Close the selected open way",
            Self::Reverse => "Reverse the selected ways",
            Self::Mirror => "Mirror the selection east-west",
        }
    }

    /// Whether moving from this item to the previous one should insert a
    /// separator in the default order.
    fn starts_group(self) -> bool {
        matches!(
            self,
            Self::Download | Self::Undo | Self::Split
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
        self.order.iter().map(|item| item.key().to_owned()).collect()
    }

    pub fn hidden_keys(&self) -> Vec<String> {
        self.hidden.iter().map(|item| item.key().to_owned()).collect()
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
    egui::Panel::top("toolbar")
        .frame(
            egui::Frame::new()
                .fill(theme::toolbar_bg(ui.visuals().dark_mode))
                .inner_margin(Margin::symmetric(8, 4)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let items: Vec<ToolbarItem> = app.shell.toolbar.visible().collect();
                for (index, item) in items.iter().copied().enumerate() {
                    if index > 0 && item.starts_group() {
                        ui.separator();
                    }
                    toolbar_button(app, ui, item);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .selectable_label(app.shell.right_dock_open, "Dock")
                        .on_hover_text("Show or hide the right dock")
                        .clicked()
                    {
                        app.shell.toggle_right_dock();
                        app.remember_ui_settings();
                    }
                });
            });
        });
}

fn toolbar_button(app: &mut RosmApp, ui: &mut egui::Ui, item: ToolbarItem) {
    let icon_size = egui::vec2(26.0, 22.0);
    match item {
        ToolbarItem::Open => {
            if action(ui, "Open", "Open an OSM file (Ctrl+O)") {
                app.run_command(Command::Open, ui.ctx());
            }
        }
        ToolbarItem::Save => {
            let label = if app.dirty { "Save •" } else { "Save" };
            if action(ui, label, "Save the OSM file (Ctrl+S)") {
                app.run_command(Command::Save, ui.ctx());
            }
        }
        ToolbarItem::Download => {
            if icons::icon_button(
                ui,
                "download_in_view",
                false,
                true,
                icon_size,
                "Download from OSM…",
            ) {
                app.open_download_dialog();
            }
        }
        ToolbarItem::Upload => {
            let enabled = app.can_upload();
            if icons::icon_button(
                ui,
                "upload",
                false,
                enabled,
                icon_size,
                if enabled {
                    "Upload the pending changes to OSM"
                } else {
                    "Upload changes (no changes yet)"
                },
            ) {
                app.open_upload_dialog();
            }
        }
        ToolbarItem::Undo => {
            let label = match app.editor.undo_label() {
                Some(label) => format!("Undo {label}"),
                None => "Undo".to_owned(),
            };
            if icons::icon_button(
                ui,
                "undo",
                false,
                app.editor.can_undo(),
                icon_size,
                &format!("{label} (Ctrl+Z)"),
            ) {
                app.run_command(Command::Undo, ui.ctx());
            }
        }
        ToolbarItem::Redo => {
            let label = match app.editor.redo_label() {
                Some(label) => format!("Redo {label}"),
                None => "Redo".to_owned(),
            };
            if icons::icon_button(
                ui,
                "redo",
                false,
                app.editor.can_redo(),
                icon_size,
                &format!("{label} (Ctrl+Y)"),
            ) {
                app.run_command(Command::Redo, ui.ctx());
            }
        }
        ToolbarItem::Split => {
            if action_enabled(
                ui,
                "Split",
                app.can_split_way(),
                "Split the selected way at the selected nodes (P)",
            ) {
                app.run_command(Command::SplitWay, ui.ctx());
            }
        }
        ToolbarItem::Combine => {
            if action_enabled(
                ui,
                "Combine",
                app.can_combine_ways(),
                "Combine the selected ways (C)",
            ) {
                app.run_command(Command::CombineWays, ui.ctx());
            }
        }
        ToolbarItem::Close => {
            if action_enabled(
                ui,
                "Close",
                app.can_close_way(),
                "Close the selected open way (Shift+C)",
            ) {
                app.run_command(Command::CloseWay, ui.ctx());
            }
        }
        ToolbarItem::Reverse => {
            if action_enabled(
                ui,
                "Reverse",
                app.can_reverse_ways(),
                "Reverse the selected ways (R)",
            ) {
                app.run_command(Command::ReverseWay, ui.ctx());
            }
        }
        ToolbarItem::Mirror => {
            if action_enabled(
                ui,
                "Mirror",
                app.can_mirror_selection(),
                "Mirror the selection east-west (Shift+M)",
            ) {
                app.run_command(Command::Mirror, ui.ctx());
            }
        }
    }
}

/// JOSM's Toolbar preferences: reorder and show/hide buttons.
pub fn preferences_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.shell.toolbar.open {
        return;
    }
    let mut open = true;
    let mut move_item: Option<(usize, isize)> = None;
    let mut visibility: Option<(ToolbarItem, bool)> = None;
    let mut reset = false;
    egui::Window::new("Toolbar")
        .collapsible(false)
        .resizable(false)
        .default_width(460.0)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label(
                RichText::new(
                    "Tick the buttons the toolbar shows and move them up or down. \
                     The left-to-right order here is the toolbar order.",
                )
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
                        ui.horizontal(|ui| {
                            let mut visible = app.shell.toolbar.is_visible(item);
                            if ui.checkbox(&mut visible, item.label()).changed() {
                                visibility = Some((item, visible));
                            }
                            ui.label(
                                RichText::new(item.description()).weak().size(11.0),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add_enabled(
                                            index + 1 < app.shell.toolbar.order.len(),
                                            Button::new("↓"),
                                        )
                                        .clicked()
                                    {
                                        move_item = Some((index, 1));
                                    }
                                    if ui
                                        .add_enabled(index > 0, Button::new("↑"))
                                        .clicked()
                                    {
                                        move_item = Some((index, -1));
                                    }
                                },
                            );
                        });
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Reset to the default toolbar").clicked() {
                    reset = true;
                }
                if ui.button("Close").clicked() {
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

fn action(ui: &mut egui::Ui, label: &str, tooltip: &str) -> bool {
    action_enabled(ui, label, true, tooltip)
}

fn action_enabled(ui: &mut egui::Ui, label: &str, enabled: bool, tooltip: &str) -> bool {
    ui.add_enabled(
        enabled,
        Button::new(RichText::new(label).size(13.0))
            .min_size(egui::vec2(0.0, 22.0))
            .frame(false),
    )
    .on_hover_text(tooltip)
    .clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_toolbar_lists_every_button_in_order() {
        let prefs = ToolbarPrefs::default();
        assert_eq!(prefs.visible().collect::<Vec<_>>(), ToolbarItem::ALL);
        assert_eq!(prefs.order_keys().len(), ToolbarItem::ALL.len());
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
