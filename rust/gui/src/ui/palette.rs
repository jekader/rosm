//! Command palette: JOSM's `MenuItemSearchDialog`.
//!
//! Every menu action is registered with the words a user might type, and the
//! search matches all query tokens against the label and keywords. The list is
//! plain data so the ranking can be unit-tested without a window.

use egui::{Key, RichText, TextEdit};

use super::shortcuts::Command;
use crate::app::RosmApp;

/// A non-command entry that opens a window or runs a shell action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellAction {
    SaveLayers,
    ToolbarPreferences,
    Download,
    DownloadPrimitive,
    DownloadAlong,
    UpdateData,
    Upload,
    UploadSelection,
    Changesets,
    Notes,
    Session,
    Relations,
    UserList,
    Validator,
    ValidatorManagement,
    MapStyle,
    MapStyleSettings,
    Imagery,
    Gpx,
    Geocode,
    RemoteControl,
    About,
    Shortcuts,
}

/// What choosing an entry does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteAction {
    Command(Command),
    Shell(ShellAction),
}

/// One searchable menu entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaletteEntry {
    pub label: &'static str,
    pub keywords: &'static str,
    pub action: PaletteAction,
}

const SHELL_ENTRIES: &[PaletteEntry] = &[
    PaletteEntry {
        label: "Toolbar…",
        keywords: "view toolbar customize buttons reorder hide",
        action: PaletteAction::Shell(ShellAction::ToolbarPreferences),
    },
    PaletteEntry {
        label: "Save layers…",
        keywords: "file save all data layers multiple files",
        action: PaletteAction::Shell(ShellAction::SaveLayers),
    },
    PaletteEntry {
        label: "Download from OSM…",
        keywords: "file download area osm modal",
        action: PaletteAction::Shell(ShellAction::Download),
    },
    PaletteEntry {
        label: "Download primitive…",
        keywords: "file download object node way relation",
        action: PaletteAction::Shell(ShellAction::DownloadPrimitive),
    },
    PaletteEntry {
        label: "Download along way…",
        keywords: "file download buffer track corridor",
        action: PaletteAction::Shell(ShellAction::DownloadAlong),
    },
    PaletteEntry {
        label: "Update data",
        keywords: "file reload refresh download active layer",
        action: PaletteAction::Shell(ShellAction::UpdateData),
    },
    PaletteEntry {
        label: "Upload changes…",
        keywords: "file upload osm changeset send",
        action: PaletteAction::Shell(ShellAction::Upload),
    },
    PaletteEntry {
        label: "Upload selection…",
        keywords: "file upload selected objects",
        action: PaletteAction::Shell(ShellAction::UploadSelection),
    },
    PaletteEntry {
        label: "Changeset manager…",
        keywords: "file changeset history changes list",
        action: PaletteAction::Shell(ShellAction::Changesets),
    },
    PaletteEntry {
        label: "Notes…",
        keywords: "file notes comments map",
        action: PaletteAction::Shell(ShellAction::Notes),
    },
    PaletteEntry {
        label: "Session…",
        keywords: "file session save load workspace",
        action: PaletteAction::Shell(ShellAction::Session),
    },
    PaletteEntry {
        label: "Relations…",
        keywords: "edit relation list members",
        action: PaletteAction::Shell(ShellAction::Relations),
    },
    PaletteEntry {
        label: "Users…",
        keywords: "edit data set users list uid last editor",
        action: PaletteAction::Shell(ShellAction::UserList),
    },
    PaletteEntry {
        label: "Validator…",
        keywords: "edit validation errors warnings checks",
        action: PaletteAction::Shell(ShellAction::Validator),
    },
    PaletteEntry {
        label: "Validator list management…",
        keywords: "edit validation ignored errors rules checks",
        action: PaletteAction::Shell(ShellAction::ValidatorManagement),
    },
    PaletteEntry {
        label: "Map style…",
        keywords: "view mapcss style stylesheet rendering",
        action: PaletteAction::Shell(ShellAction::MapStyle),
    },
    PaletteEntry {
        label: "Map style settings…",
        keywords: "view mapcss settings style options",
        action: PaletteAction::Shell(ShellAction::MapStyleSettings),
    },
    PaletteEntry {
        label: "Add imagery layer…",
        keywords: "file imagery background tiles wms layer",
        action: PaletteAction::Shell(ShellAction::Imagery),
    },
    PaletteEntry {
        label: "Import GPX…",
        keywords: "file gpx track route import",
        action: PaletteAction::Shell(ShellAction::Gpx),
    },
    PaletteEntry {
        label: "Go to place…",
        keywords: "view geocode nominatim search place address",
        action: PaletteAction::Shell(ShellAction::Geocode),
    },
    PaletteEntry {
        label: "Remote control…",
        keywords: "view remote control http endpoint",
        action: PaletteAction::Shell(ShellAction::RemoteControl),
    },
    PaletteEntry {
        label: "Keyboard shortcuts",
        keywords: "help keys bindings",
        action: PaletteAction::Shell(ShellAction::Shortcuts),
    },
    PaletteEntry {
        label: "About ROSM",
        keywords: "help version about",
        action: PaletteAction::Shell(ShellAction::About),
    },
];

/// Every command from the menus plus the shell-only entries.
pub fn entries() -> Vec<PaletteEntry> {
    Command::ALL
        .into_iter()
        .map(|command| PaletteEntry {
            label: command.title(),
            keywords: command.shortcut_label(),
            action: PaletteAction::Command(command),
        })
        .chain(SHELL_ENTRIES.iter().copied())
        .collect()
}

/// Why an entry matched, used to keep exact word matches first.
fn score(entry: &PaletteEntry, tokens: &[String]) -> Option<usize> {
    let label = entry.label.to_lowercase();
    let haystack = format!(
        "{label} {} {}",
        entry.keywords.to_lowercase(),
        menu_path(entry.action).to_lowercase()
    );
    let mut score = 0;
    for token in tokens {
        if !haystack.contains(token.as_str()) {
            return None;
        }
        if label.split_whitespace().any(|word| word == token.as_str()) {
            score += 2;
        } else if label.contains(token.as_str()) {
            score += 1;
        }
    }
    Some(score)
}

/// The submenu path an entry lives in, so a search for "edit geometry" finds
/// the commands grouped there. Command paths come from the menu itself.
fn menu_path(action: PaletteAction) -> &'static str {
    match action {
        PaletteAction::Command(command) => crate::ui::menu::command_menu_path(command),
        PaletteAction::Shell(action) => match action {
            ShellAction::SaveLayers
            | ShellAction::Download
            | ShellAction::DownloadPrimitive
            | ShellAction::DownloadAlong
            | ShellAction::UpdateData
            | ShellAction::Upload
            | ShellAction::UploadSelection
            | ShellAction::Changesets
            | ShellAction::Notes
            | ShellAction::Session
            | ShellAction::Imagery
            | ShellAction::Gpx => "file",
            ShellAction::Relations
            | ShellAction::UserList
            | ShellAction::Validator
            | ShellAction::ValidatorManagement => "edit tools",
            ShellAction::MapStyle | ShellAction::MapStyleSettings => "view style",
            ShellAction::ToolbarPreferences => "view panels",
            ShellAction::Geocode => "view navigate",
            ShellAction::RemoteControl => "view",
            ShellAction::About | ShellAction::Shortcuts => "help",
        },
    }
}

/// The entries matching every whitespace-separated token, best first.
pub fn search(query: &str) -> Vec<PaletteEntry> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|token| token.to_lowercase())
        .collect();
    if tokens.is_empty() {
        return entries();
    }
    let mut found: Vec<(usize, usize, PaletteEntry)> = entries()
        .into_iter()
        .enumerate()
        .filter_map(|(index, entry)| score(&entry, &tokens).map(|score| (score, index, entry)))
        .collect();
    found.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.cmp(&right.1)));
    found.into_iter().map(|(_, _, entry)| entry).collect()
}

/// Draws the dialog and runs the chosen entry.
pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.shell.menu_search {
        return;
    }
    let tr = app.shell.language;
    let results = search(&app.shell.menu_search_query);
    if app.shell.menu_search_highlight >= results.len() {
        app.shell.menu_search_highlight = results.len().saturating_sub(1);
    }
    let mut run = false;
    let mut close = false;
    let id = egui::Id::unique("menu_item_search");
    let area = egui::Modal::default_area(id).fade_in(false);
    egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
        ui.set_min_width(520.0);
        ui.heading(tr.t("Search menu items"));
        let response = ui.add(
            TextEdit::singleline(&mut app.shell.menu_search_query)
                .desired_width(460.0)
                .hint_text(tr.t("Split way, download, preferences…")),
        );
        if !response.has_focus() {
            response.request_focus();
        }
        if ui.input(|input| input.key_pressed(Key::Enter)) {
            run = true;
        }
        if ui.input(|input| input.key_pressed(Key::ArrowDown)) {
            app.shell.menu_search_highlight =
                (app.shell.menu_search_highlight + 1).min(results.len().saturating_sub(1));
        }
        if ui.input(|input| input.key_pressed(Key::ArrowUp)) {
            app.shell.menu_search_highlight = app.shell.menu_search_highlight.saturating_sub(1);
        }
        ui.separator();
        if results.is_empty() {
            ui.label(RichText::new(tr.t("No menu item matches.")).weak());
        } else {
            egui::ScrollArea::vertical()
                .id_salt("menu_item_search_rows")
                .max_height(300.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (index, entry) in results.iter().enumerate() {
                        let selected = index == app.shell.menu_search_highlight;
                        let text = match entry.action {
                            PaletteAction::Command(command) => format!(
                                "{}    {}",
                                tr.t(entry.label),
                                command.shortcut_label()
                            ),
                            PaletteAction::Shell(_) => tr.t(entry.label).to_owned(),
                        };
                        if ui.selectable_label(selected, RichText::new(text)).clicked() {
                            app.shell.menu_search_highlight = index;
                            run = true;
                        }
                    }
                });
        }
        ui.separator();
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui.button(tr.t("Close")).clicked() {
                close = true;
            }
            ui.label(
                RichText::new(tr.t("Enter runs the highlighted item; up/down move the highlight."))
                    .weak()
                    .size(11.0),
            );
        });
    });
    if close {
        app.shell.menu_search = false;
    }
    if run {
        if let Some(entry) = results.get(app.shell.menu_search_highlight).copied() {
            app.shell.menu_search = false;
            run_action(app, ui.ctx(), entry.action);
        }
    }
}

pub fn run_action(app: &mut RosmApp, ctx: &egui::Context, action: PaletteAction) {
    match action {
        PaletteAction::Command(command) => app.run_command(command, ctx),
        PaletteAction::Shell(action) => match action {
            ShellAction::SaveLayers => app.open_save_layers_dialog(),
            ShellAction::ToolbarPreferences => app.open_toolbar_preferences(),
            ShellAction::Download => app.open_download_dialog(),
            ShellAction::DownloadPrimitive => app.open_download_primitive_dialog(),
            ShellAction::DownloadAlong => app.open_download_along_dialog(),
            ShellAction::UpdateData => app.update_data(),
            ShellAction::Upload => app.open_upload_dialog(),
            ShellAction::UploadSelection => app.open_upload_selection_dialog(),
            ShellAction::Changesets => app.open_changeset_manager(),
            ShellAction::Notes => app.open_notes_dialog(),
            ShellAction::Session => app.session.dialog = true,
            ShellAction::Relations => app.open_relation_list(),
            ShellAction::UserList => app.open_user_list(),
            ShellAction::Validator => app.open_validator(),
            ShellAction::ValidatorManagement => app.open_validator_management(),
            ShellAction::MapStyle => {
                app.shell.style_dialog = true;
                app.shell.style_error = None;
            }
            ShellAction::MapStyleSettings => {
                app.shell.style_settings_dialog = true;
                app.shell.style_settings_error = None;
            }
            ShellAction::Imagery => app.layers.imagery_dialog = true,
            ShellAction::Gpx => app.layers.gpx_dialog = true,
            ShellAction::Geocode => app.open_geocode_dialog(),
            ShellAction::RemoteControl => app.remote_control.dialog = true,
            ShellAction::About => app.shell.about_dialog = true,
            ShellAction::Shortcuts => app.shell.shortcuts_dialog = true,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_is_in_the_palette() {
        let entries = entries();
        for command in Command::ALL {
            assert!(
                entries.iter().any(|entry| entry.action
                    == PaletteAction::Command(command)),
                "{} is missing",
                command.title()
            );
        }
    }

    #[test]
    fn search_matches_the_submenu_paths() {
        let geometry = search("edit geometry");
        assert!(
            geometry
                .iter()
                .any(|entry| entry.action == PaletteAction::Command(Command::SplitWay)),
            "{geometry:?}"
        );
        assert!(
            geometry
                .iter()
                .any(|entry| entry.action == PaletteAction::Command(Command::CreateCircle)),
        );

        let selection = search("edit selection");
        assert!(
            selection
                .iter()
                .any(|entry| entry.action == PaletteAction::Command(Command::SelectAll)),
            "{selection:?}"
        );

        let zoom = search("view zoom");
        assert!(
            zoom
                .iter()
                .any(|entry| entry.action == PaletteAction::Command(Command::ZoomIn)),
            "{zoom:?}"
        );

        let style = search("view style");
        assert!(
            style
                .iter()
                .any(|entry| entry.action == PaletteAction::Shell(ShellAction::MapStyle)),
            "{style:?}"
        );
    }

    #[test]
    fn search_matches_labels_and_keywords() {
        let split = search("split");
        assert!(
            split
                .iter()
                .any(|entry| entry.action == PaletteAction::Command(Command::SplitWay)),
            "{split:?}"
        );

        let download = search("download");
        assert!(download.iter().any(|entry| entry.label == "Download from OSM…"));
        assert!(
            download
                .iter()
                .any(|entry| entry.action == PaletteAction::Command(Command::ZoomToDownload))
        );
        assert!(download.iter().any(|entry| entry.label == "Update data"));
    }

    #[test]
    fn search_is_case_insensitive_and_requires_every_token() {
        assert_eq!(search("SPLIT WAY"), search("split way"));
        let prefs = search("preferences");
        assert!(
            prefs
                .iter()
                .any(|entry| entry.action == PaletteAction::Command(Command::Preferences))
        );
        assert!(search("split overpass").is_empty());
        assert_eq!(search("").len(), entries().len());
    }

    #[test]
    fn exact_word_matches_come_first() {
        let results = search("open");
        assert!(!results.is_empty());
        assert!(
            results[0].label.to_lowercase().contains("open"),
            "{}",
            results[0].label
        );
    }
}
