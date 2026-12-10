//! Help → Keyboard shortcuts: the searchable shortcut cheat sheet.
//!
//! The rows are generated from [`Command::ALL`], the user's live bindings and
//! [`menu::command_menu_path`], so a rebound key or a moved menu action shows
//! up here without a second list to maintain.

use egui::{RichText, TextEdit};

use super::menu;
use super::shortcuts::{Command, ShortcutBindings};
use crate::app::RosmApp;
use crate::i18n::Language;

/// The menu families, in the order the menu bar shows them.
pub const CATEGORIES: [&str; 4] = ["File", "Edit", "View", "Help"];

/// One generated cheat-sheet row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheatSheetRow {
    pub command: Command,
    pub title: &'static str,
    pub keys: String,
    pub category: &'static str,
    pub menu_path: String,
}

/// The submenu name for a command, or `None` when it sits at the top of its
/// menu family.
fn submenu(command: Command) -> Option<&'static str> {
    match menu::command_menu_path(command) {
        "" | "edit" => None,
        "edit selection" => Some("Selection"),
        "edit clipboard" => Some("Clipboard"),
        "edit geometry" => Some("Geometry"),
        "edit delete" => Some("Delete"),
        "edit tools" => Some("Tools"),
        "view zoom" => Some("Zoom"),
        "view panels" => Some("Panels"),
        "view data" => Some("Data"),
        "view navigate" => Some("Navigate"),
        "view mode" => Some("Mode"),
        _ => None,
    }
}

/// The full menu path shown in the cheat sheet, e.g. `Edit → Geometry`.
pub fn menu_path(command: Command, tr: Language) -> String {
    match submenu(command) {
        Some(submenu) => format!("{} > {}", tr.t(command.category()), tr.t(submenu)),
        None => tr.t(command.category()).to_owned(),
    }
}

/// Every command matching the filter, in menu order. The filter is
/// case-insensitive and matches the action, keys, menu path and category.
pub fn rows(bindings: &ShortcutBindings, tr: Language, filter: &str) -> Vec<CheatSheetRow> {
    let tokens: Vec<String> = filter
        .split_whitespace()
        .map(|token| token.to_lowercase())
        .collect();
    Command::ALL
        .into_iter()
        .filter_map(|command| {
            let title = tr.t(command.title());
            let keys = bindings.label(command);
            let category = command.category();
            let menu_path = menu_path(command, tr);
            if !tokens.is_empty() {
                let haystack = format!(
                    "{} {} {} {}",
                    title.to_lowercase(),
                    keys.to_lowercase(),
                    menu_path.to_lowercase(),
                    category.to_lowercase()
                );
                if !tokens.iter().all(|token| haystack.contains(token)) {
                    return None;
                }
            }
            Some(CheatSheetRow {
                command,
                title,
                keys,
                category,
                menu_path,
            })
        })
        .collect()
}

/// Draws the cheat-sheet window when Help → Keyboard shortcuts is open.
pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.shell.shortcuts_dialog {
        return;
    }
    let tr = app.shell.language;
    let ctx = ui.ctx().clone();
    let rows = rows(&app.shell.shortcuts, tr, &app.shell.shortcut_filter);
    let mut open = true;
    egui::Window::new(tr.t("Keyboard shortcuts"))
        .collapsible(false)
        .resizable(true)
        .fade_in(false)
        .default_width(760.0)
        .default_height(520.0)
        .open(&mut open)
        .show(&ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr.t("Filter")).weak());
                ui.add(
                    TextEdit::singleline(&mut app.shell.shortcut_filter)
                        .desired_width(300.0)
                        .hint_text(tr.t("Filter by action, key or menu")),
                );
                if !app.shell.shortcut_filter.is_empty() && ui.button(tr.t("Clear")).clicked() {
                    app.shell.shortcut_filter.clear();
                }
                ui.label(
                    RichText::new(format!("{} {}", rows.len(), tr.t("shortcut(s)")))
                        .weak()
                        .size(11.5),
                );
            });
            ui.separator();
            if rows.is_empty() {
                ui.label(RichText::new(tr.t("No shortcut matches the filter")).weak());
                return;
            }
            ui.label(
                RichText::new(tr.t(
                    "Every menu action with its live key binding; rebind keys in Preferences > Shortcuts.",
                ))
                .weak()
                .size(11.5),
            );
            egui::ScrollArea::vertical()
                .id_salt("keyboard_cheatsheet")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for category in CATEGORIES {
                        let group: Vec<&CheatSheetRow> = rows
                            .iter()
                            .filter(|row| row.category == category)
                            .collect();
                        if group.is_empty() {
                            continue;
                        }
                        ui.add_space(6.0);
                        ui.label(RichText::new(tr.t(category)).strong());
                        egui::Grid::new(("keyboard_cheatsheet_grid", category))
                            .num_columns(3)
                            .spacing([20.0, 4.0])
                            .striped(true)
                            .show(ui, |ui| {
                                ui.label(RichText::new(tr.t("Action")).weak());
                                ui.label(RichText::new(tr.t("Keys")).weak());
                                ui.label(RichText::new(tr.t("Menu path")).weak());
                                ui.end_row();
                                for row in group {
                                    ui.label(tr.t(row.title));
                                    ui.monospace(&row.keys);
                                    ui.label(RichText::new(&row.menu_path).weak());
                                    ui.end_row();
                                }
                            });
                    }
                });
        });
    if !open {
        app.shell.shortcuts_dialog = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tr() -> Language {
        Language::english()
    }

    #[test]
    fn every_command_has_a_row_and_a_menu_path() {
        let rows = rows(&ShortcutBindings::default(), tr(), "");
        assert_eq!(rows.len(), Command::ALL.len());
        assert!(rows.iter().all(|row| !row.menu_path.is_empty()));
        for category in CATEGORIES {
            assert!(
                rows.iter().any(|row| row.category == category),
                "{category} has no command"
            );
        }
    }

    #[test]
    fn menu_paths_name_the_family_and_the_submenu() {
        assert_eq!(menu_path(Command::SplitWay, tr()), "Edit > Geometry");
        assert_eq!(menu_path(Command::ZoomIn, tr()), "View > Zoom");
        assert_eq!(menu_path(Command::Open, tr()), "File");
        assert_eq!(menu_path(Command::Help, tr()), "Help");
    }

    #[test]
    fn the_filter_matches_action_keys_and_menu_path() {
        let bindings = ShortcutBindings::default();
        let zoom = rows(&bindings, tr(), "zoom");
        assert!(zoom.iter().any(|row| row.command == Command::ZoomIn));
        assert!(zoom.iter().all(|row| {
            format!(
                "{} {} {} {}",
                row.title, row.keys, row.menu_path, row.category
            )
            .to_lowercase()
            .contains("zoom")
        }));

        let by_key = rows(&bindings, tr(), "ctrl+shift+m");
        assert_eq!(by_key.len(), 1);
        assert_eq!(by_key[0].command, Command::MergeSelection);
        let by_words = rows(&bindings, tr(), "ctrl shift m");
        assert!(
            by_words.iter().any(|row| row.command == Command::MergeSelection),
            "whitespace-separated words all have to match"
        );

        let by_path = rows(&bindings, tr(), "edit geometry");
        assert!(!by_path.is_empty());
        assert!(by_path.iter().all(|row| row.menu_path.starts_with("Edit > Geometry")));
    }

    #[test]
    fn a_rebound_key_shows_in_the_sheet() {
        let mut bindings = ShortcutBindings::default();
        bindings.set(
            Command::Open,
            super::super::shortcuts::KeyBinding::new(true, true, false, egui::Key::J),
        );
        let rows = rows(&bindings, tr(), "ctrl+alt+j");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].command, Command::Open);
        assert_eq!(rows[0].keys, "Ctrl+Alt+J");
    }
}
