//! The user-editable layout of the top menu bar.
//!
//! JOSM lets the user rebuild its toolbar from the list of available actions
//! (`ToolbarPreferences`): reorder rows, hide them and reset to the default.
//! ROSM ports that model to the menu bar itself: every top-level menu and
//! every entry inside the File, Edit, View and Help menus can be shown, hidden
//! and moved. The Presets, Imagery and Plugins menus have dynamic contents
//! (a preset catalogue, an imagery index, plugin commands), so only the menu
//! itself is configurable there.
//!
//! Hidden entries never disappear from the application: their keyboard
//! shortcut and the "Search menu items" dialog still reach them.

use std::collections::{BTreeMap, BTreeSet};

/// One top-level menu of the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MenuBar {
    File,
    Edit,
    View,
    Presets,
    Imagery,
    Plugins,
    Help,
}

impl MenuBar {
    pub const ALL: [Self; 7] = [
        Self::File,
        Self::Edit,
        Self::View,
        Self::Presets,
        Self::Imagery,
        Self::Plugins,
        Self::Help,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Edit => "edit",
            Self::View => "view",
            Self::Presets => "presets",
            Self::Imagery => "imagery",
            Self::Plugins => "plugins",
            Self::Help => "help",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|menu| menu.key() == key.trim().to_ascii_lowercase())
    }

    /// The English msgid of the menu's title, translated at draw time.
    pub fn label(self) -> &'static str {
        match self {
            Self::File => "File",
            Self::Edit => "Edit",
            Self::View => "View",
            Self::Presets => "Presets",
            Self::Imagery => "Imagery",
            Self::Plugins => "Plugins",
            Self::Help => "Help",
        }
    }
}

/// One configurable entry inside a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MenuEntry {
    // File
    FileOpen,
    FileSave,
    FileDownload,
    FileUpdate,
    FileUpload,
    FileChangesets,
    FileNotes,
    FileMedia,
    FileSession,
    FileExportGpx,
    FileRestart,
    FileQuit,
    // Edit
    EditUndoRedo,
    EditHistory,
    EditObjectHistory,
    EditSelection,
    EditClipboard,
    EditGeometry,
    EditDelete,
    EditTools,
    // View
    ViewZoom,
    ViewMode,
    ViewPanels,
    ViewData,
    ViewGrid,
    ViewStyle,
    ViewNavigate,
    ViewFollowPointer,
    ViewBoundaries,
    ViewHud,
    ViewRemoteControl,
    // Help
    HelpHelp,
    HelpMenuSearch,
    HelpShortcuts,
    HelpAbout,
}

impl MenuEntry {
    /// Every entry, grouped by menu in the default order.
    pub const ALL: [Self; 35] = [
        Self::FileOpen,
        Self::FileSave,
        Self::FileDownload,
        Self::FileUpdate,
        Self::FileUpload,
        Self::FileChangesets,
        Self::FileNotes,
        Self::FileMedia,
        Self::FileSession,
        Self::FileExportGpx,
        Self::FileRestart,
        Self::FileQuit,
        Self::EditUndoRedo,
        Self::EditHistory,
        Self::EditObjectHistory,
        Self::EditSelection,
        Self::EditClipboard,
        Self::EditGeometry,
        Self::EditDelete,
        Self::EditTools,
        Self::ViewZoom,
        Self::ViewMode,
        Self::ViewPanels,
        Self::ViewData,
        Self::ViewGrid,
        Self::ViewStyle,
        Self::ViewNavigate,
        Self::ViewFollowPointer,
        Self::ViewBoundaries,
        Self::ViewHud,
        Self::ViewRemoteControl,
        Self::HelpHelp,
        Self::HelpMenuSearch,
        Self::HelpShortcuts,
        Self::HelpAbout,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::FileOpen => "file.open",
            Self::FileSave => "file.save",
            Self::FileDownload => "file.download",
            Self::FileUpdate => "file.update",
            Self::FileUpload => "file.upload",
            Self::FileChangesets => "file.changesets",
            Self::FileNotes => "file.notes",
            Self::FileMedia => "file.media",
            Self::FileSession => "file.session",
            Self::FileExportGpx => "file.export-gpx",
            Self::FileRestart => "file.restart",
            Self::FileQuit => "file.quit",
            Self::EditUndoRedo => "edit.undo-redo",
            Self::EditHistory => "edit.history",
            Self::EditObjectHistory => "edit.object-history",
            Self::EditSelection => "edit.selection",
            Self::EditClipboard => "edit.clipboard",
            Self::EditGeometry => "edit.geometry",
            Self::EditDelete => "edit.delete",
            Self::EditTools => "edit.tools",
            Self::ViewZoom => "view.zoom",
            Self::ViewMode => "view.mode",
            Self::ViewPanels => "view.panels",
            Self::ViewData => "view.data",
            Self::ViewGrid => "view.grid",
            Self::ViewStyle => "view.style",
            Self::ViewNavigate => "view.navigate",
            Self::ViewFollowPointer => "view.follow-pointer",
            Self::ViewBoundaries => "view.boundaries",
            Self::ViewHud => "view.hud",
            Self::ViewRemoteControl => "view.remote-control",
            Self::HelpHelp => "help.help",
            Self::HelpMenuSearch => "help.menu-search",
            Self::HelpShortcuts => "help.shortcuts",
            Self::HelpAbout => "help.about",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|entry| entry.key() == key.trim().to_ascii_lowercase())
    }

    /// The menu this entry belongs to.
    pub fn menu(self) -> MenuBar {
        match self {
            Self::FileOpen
            | Self::FileSave
            | Self::FileDownload
            | Self::FileUpdate
            | Self::FileUpload
            | Self::FileChangesets
            | Self::FileNotes
            | Self::FileMedia
            | Self::FileSession
            | Self::FileExportGpx
            | Self::FileRestart
            | Self::FileQuit => MenuBar::File,
            Self::EditUndoRedo
            | Self::EditHistory
            | Self::EditObjectHistory
            | Self::EditSelection
            | Self::EditClipboard
            | Self::EditGeometry
            | Self::EditDelete
            | Self::EditTools => MenuBar::Edit,
            Self::ViewZoom
            | Self::ViewMode
            | Self::ViewPanels
            | Self::ViewData
            | Self::ViewGrid
            | Self::ViewStyle
            | Self::ViewNavigate
            | Self::ViewFollowPointer
            | Self::ViewBoundaries
            | Self::ViewHud
            | Self::ViewRemoteControl => MenuBar::View,
            Self::HelpHelp | Self::HelpMenuSearch | Self::HelpShortcuts | Self::HelpAbout => {
                MenuBar::Help
            }
        }
    }

    /// The English msgid shown in the menu and in the editor. Existing menu
    /// strings are reused, so the editor reads exactly like the menu.
    pub fn label(self) -> &'static str {
        match self {
            Self::FileOpen => "Open…",
            Self::FileSave => "Save",
            Self::FileDownload => "Download",
            Self::FileUpdate => "Update",
            Self::FileUpload => "Upload",
            Self::FileChangesets => "Changesets",
            Self::FileNotes => "Notes…",
            Self::FileMedia => "Photos/audio…",
            Self::FileSession => "Session…",
            Self::FileExportGpx => "Export GPX…",
            Self::FileRestart => "Restart",
            Self::FileQuit => "Quit",
            Self::EditUndoRedo => "Undo",
            Self::EditHistory => "History…",
            Self::EditObjectHistory => "Object history…",
            Self::EditSelection => "Selection",
            Self::EditClipboard => "Clipboard",
            Self::EditGeometry => "Geometry",
            Self::EditDelete => "Delete",
            Self::EditTools => "Tools",
            Self::ViewZoom => "Zoom",
            Self::ViewMode => "Mode",
            Self::ViewPanels => "Panels",
            Self::ViewData => "Data",
            Self::ViewGrid => "Grid",
            Self::ViewStyle => "Style",
            Self::ViewNavigate => "Navigate",
            Self::ViewFollowPointer => "Follow the pointer",
            Self::ViewBoundaries => "Downloaded data boundaries",
            Self::ViewHud => "Frame HUD",
            Self::ViewRemoteControl => "Remote control…",
            Self::HelpHelp => "Help",
            Self::HelpMenuSearch => "Search menu items…",
            Self::HelpShortcuts => "Keyboard shortcuts",
            Self::HelpAbout => "About ROSM",
        }
    }

    /// Whether a separator belongs before this entry in the default layout.
    /// The separator is drawn only between visible entries, so hiding a group
    /// never leaves a dangling rule.
    pub fn starts_group(self) -> bool {
        matches!(
            self,
            Self::FileDownload
                | Self::FileMedia
                | Self::FileRestart
                | Self::EditSelection
                | Self::EditTools
                | Self::ViewFollowPointer
                | Self::ViewRemoteControl
                | Self::HelpShortcuts
        )
    }
}

/// The persisted menu layout: visible order of the menus, the entry order of
/// each menu and the hidden nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuPrefs {
    pub bar_order: Vec<MenuBar>,
    pub entries: BTreeMap<MenuBar, Vec<MenuEntry>>,
    pub hidden_menus: BTreeSet<MenuBar>,
    pub hidden_entries: BTreeSet<MenuEntry>,
}

impl Default for MenuPrefs {
    fn default() -> Self {
        let mut entries = BTreeMap::new();
        for menu in MenuBar::ALL {
            entries.insert(
                menu,
                MenuEntry::ALL
                    .into_iter()
                    .filter(|entry| entry.menu() == menu)
                    .collect(),
            );
        }
        Self {
            bar_order: MenuBar::ALL.to_vec(),
            entries,
            hidden_menus: BTreeSet::new(),
            hidden_entries: BTreeSet::new(),
        }
    }
}

impl MenuPrefs {
    /// The menus to draw, in order, skipping hidden ones.
    pub fn visible_menus(&self) -> Vec<MenuBar> {
        self.bar_order
            .iter()
            .copied()
            .filter(|menu| !self.hidden_menus.contains(menu))
            .collect()
    }

    /// The entries of `menu` to draw, in order, skipping hidden ones.
    pub fn visible_entries(&self, menu: MenuBar) -> Vec<MenuEntry> {
        self.entries
            .get(&menu)
            .into_iter()
            .flatten()
            .copied()
            .filter(|entry| !self.hidden_entries.contains(entry))
            .collect()
    }

    pub fn is_menu_visible(&self, menu: MenuBar) -> bool {
        !self.hidden_menus.contains(&menu)
    }

    pub fn is_entry_visible(&self, entry: MenuEntry) -> bool {
        !self.hidden_entries.contains(&entry)
    }

    pub fn set_menu_visible(&mut self, menu: MenuBar, visible: bool) {
        if visible {
            self.hidden_menus.remove(&menu);
            if !self.bar_order.contains(&menu) {
                self.bar_order.push(menu);
            }
        } else {
            self.hidden_menus.insert(menu);
        }
    }

    pub fn set_entry_visible(&mut self, entry: MenuEntry, visible: bool) {
        if visible {
            self.hidden_entries.remove(&entry);
            let entries = self.entries.entry(entry.menu()).or_default();
            if !entries.contains(&entry) {
                entries.push(entry);
            }
        } else {
            self.hidden_entries.insert(entry);
        }
    }

    /// Moves a top-level menu by `delta`, clamped to the ends.
    pub fn move_menu(&mut self, index: usize, delta: isize) {
        move_in(&mut self.bar_order, index, delta);
    }

    /// Moves one entry of `menu` by `delta`, clamped to the ends.
    pub fn move_entry(&mut self, menu: MenuBar, index: usize, delta: isize) {
        if let Some(entries) = self.entries.get_mut(&menu) {
            move_in(entries, index, delta);
        }
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn order_keys(&self) -> Vec<String> {
        self.bar_order
            .iter()
            .map(|menu| menu.key().to_owned())
            .collect()
    }

    /// One `menu=entry,entry` line per menu, for the settings file.
    pub fn entries_keys(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|(menu, entries)| {
                let list: Vec<&str> = entries.iter().map(|entry| entry.key()).collect();
                format!("{}={}", menu.key(), list.join(","))
            })
            .collect()
    }

    /// Hidden nodes as `menu` or `menu.entry` keys.
    pub fn hidden_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self
            .hidden_menus
            .iter()
            .map(|menu| menu.key().to_owned())
            .chain(
                self.hidden_entries
                    .iter()
                    .map(|entry| entry.key().to_owned()),
            )
            .collect();
        keys.sort();
        keys
    }

    /// Restores a saved layout, ignoring unknown keys and appending menus and
    /// entries a newer build added so none disappears silently.
    pub fn restore(&mut self, order: &[String], entries: &[String], hidden: &[String]) {
        let mut restored: Vec<MenuBar> = order
            .iter()
            .filter_map(|key| MenuBar::from_key(key))
            .collect();
        for menu in MenuBar::ALL {
            if !restored.contains(&menu) {
                restored.push(menu);
            }
        }
        self.bar_order = restored;

        let mut by_menu: BTreeMap<MenuBar, Vec<MenuEntry>> = BTreeMap::new();
        for line in entries {
            let Some((menu, list)) = line.split_once('=') else {
                continue;
            };
            let Some(menu) = MenuBar::from_key(menu) else {
                continue;
            };
            let rows = by_menu.entry(menu).or_default();
            for key in list.split(',') {
                if let Some(entry) = MenuEntry::from_key(key)
                    && entry.menu() == menu
                    && !rows.contains(&entry)
                {
                    rows.push(entry);
                }
            }
        }
        for menu in MenuBar::ALL {
            let rows = by_menu.entry(menu).or_default();
            for entry in MenuEntry::ALL {
                if entry.menu() == menu && !rows.contains(&entry) {
                    rows.push(entry);
                }
            }
        }
        self.entries = by_menu;

        self.hidden_menus.clear();
        self.hidden_entries.clear();
        for key in hidden {
            if let Some(menu) = MenuBar::from_key(key) {
                self.hidden_menus.insert(menu);
            } else if let Some(entry) = MenuEntry::from_key(key) {
                self.hidden_entries.insert(entry);
            }
        }
    }
}

fn move_in<T>(items: &mut [T], index: usize, delta: isize) {
    if index >= items.len() {
        return;
    }
    let target = index as isize + delta;
    if target < 0 || target as usize >= items.len() {
        return;
    }
    items.swap(index, target as usize);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_belongs_to_exactly_one_menu_in_default_order() {
        let prefs = MenuPrefs::default();
        assert_eq!(prefs.visible_menus(), MenuBar::ALL);
        let mut seen = BTreeSet::new();
        for menu in MenuBar::ALL {
            for entry in prefs.visible_entries(menu) {
                assert_eq!(entry.menu(), menu, "{entry:?} listed under {menu:?}");
                assert!(seen.insert(entry), "{entry:?} listed twice");
            }
        }
        assert_eq!(seen.len(), MenuEntry::ALL.len());
        assert_eq!(MenuEntry::ALL.len(), 35);
    }

    #[test]
    fn hiding_and_moving_menus_and_entries_changes_the_visible_order() {
        let mut prefs = MenuPrefs::default();
        prefs.move_menu(0, 1);
        assert_eq!(prefs.visible_menus()[0], MenuBar::Edit);
        assert_eq!(prefs.visible_menus()[1], MenuBar::File);
        prefs.set_menu_visible(MenuBar::Edit, false);
        assert!(!prefs.visible_menus().contains(&MenuBar::Edit));

        prefs.move_entry(MenuBar::File, 0, 1);
        assert_eq!(prefs.visible_entries(MenuBar::File)[0], MenuEntry::FileSave);
        prefs.set_entry_visible(MenuEntry::FileSave, false);
        assert!(
            !prefs
                .visible_entries(MenuBar::File)
                .contains(&MenuEntry::FileSave)
        );
        prefs.set_entry_visible(MenuEntry::FileSave, true);
        assert!(
            prefs
                .visible_entries(MenuBar::File)
                .contains(&MenuEntry::FileSave)
        );

        prefs.reset();
        assert_eq!(prefs, MenuPrefs::default());
    }

    #[test]
    fn restore_keeps_known_keys_and_appends_new_nodes() {
        let mut prefs = MenuPrefs::default();
        prefs.restore(
            &["help".to_owned(), "file".to_owned(), "unknown".to_owned()],
            &["file=file.quit,file.open,nope".to_owned()],
            &["view".to_owned(), "file.save".to_owned(), "nope".to_owned()],
        );
        assert_eq!(prefs.bar_order[0], MenuBar::Help);
        assert_eq!(prefs.bar_order[1], MenuBar::File);
        assert_eq!(prefs.bar_order.len(), MenuBar::ALL.len());
        let file = prefs.visible_entries(MenuBar::File);
        assert_eq!(file[0], MenuEntry::FileQuit);
        assert_eq!(file[1], MenuEntry::FileOpen);
        assert!(
            file.contains(&MenuEntry::FileDownload),
            "new entries append"
        );
        assert!(!prefs.is_menu_visible(MenuBar::View));
        assert!(!prefs.is_entry_visible(MenuEntry::FileSave));
        assert!(prefs.is_menu_visible(MenuBar::Edit));
    }
}
