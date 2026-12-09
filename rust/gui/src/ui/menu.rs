//! Top menu bar and the small shell dialogs (open file, save file, about, shortcuts).

use std::path::PathBuf;

use egui::{Button, Margin, RichText};

use super::shortcuts::Command;
use super::theme;
use crate::app::RosmApp;
use crate::osm::PrimitiveRef;

/// Draws File / Edit / View / Help.
pub fn show(app: &mut RosmApp, ui: &mut egui::Ui) {
    egui::Panel::top("menu_bar")
        .frame(
            egui::Frame::new()
                .fill(theme::menu_bg(ui.visuals().dark_mode))
                .inner_margin(Margin::symmetric(6, 2)),
        )
        .show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                file_menu(app, ui);
                edit_menu(app, ui);
                view_menu(app, ui);
                help_menu(app, ui);
            });
        });
}

fn file_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    ui.menu_button("File", |ui| {
        if item(app, ui, "Open…", Command::Open).clicked() {
            app.run_command(Command::Open, ui.ctx());
            ui.close();
        }
        if item(app, ui, "Save", Command::Save).clicked() {
            app.run_command(Command::Save, ui.ctx());
            ui.close();
        }
        if ui.button("Save layers…").clicked() {
            app.open_save_layers_dialog();
            ui.close();
        }
        let recent = app.shell.recent_files.clone();
        ui.add_enabled_ui(!recent.is_empty(), |ui| {
            ui.menu_button("Open recent", |ui| {
                let mut chosen = None;
                for path in &recent {
                    if ui
                        .button(path.display().to_string())
                        .on_hover_text(path.display().to_string())
                        .clicked()
                    {
                        chosen = Some(path.clone());
                    }
                }
                ui.separator();
                if ui.button("Clear recent").clicked() {
                    app.shell.clear_recent_files();
                    app.remember_ui_settings();
                    ui.close();
                }
                if let Some(path) = chosen {
                    match app.open_path(&path) {
                        Ok(()) => {}
                        Err(error) => app
                            .shell
                            .set_status(format!("Could not open {}: {error}", path.display())),
                    }
                    ui.close();
                }
            });
        });
        ui.separator();
        if ui.button("Download from OSM…").clicked() {
            app.open_download_dialog();
            ui.close();
        }
        if ui.button("Download primitive…").clicked() {
            app.open_download_primitive_dialog();
            ui.close();
        }
        if ui
            .add_enabled(
                !app.shell.selection.is_empty(),
                Button::new("Download along way…"),
            )
            .on_hover_text("Download the area around the selected ways")
            .clicked()
        {
            app.open_download_along_dialog();
            ui.close();
        }
        if ui
            .add_enabled(app.data_bounds().is_some(), Button::new("Update data"))
            .on_hover_text(
                "Re-download the active layer's area and merge the result, keeping local edits",
            )
            .clicked()
        {
            app.update_data();
            ui.close();
        }
        let saved_selection = app
            .shell
            .selection
            .items()
            .iter()
            .any(|primitive| primitive.id() > 0);
        if ui
            .add_enabled(
                saved_selection,
                Button::new("Download parent ways/relations…").shortcut_text(
                    app.shell.shortcuts.label(Command::DownloadReferrers),
                ),
            )
            .on_hover_text("Download the ways and relations that refer to the selection")
            .clicked()
        {
            app.run_command(Command::DownloadReferrers, ui.ctx());
            ui.close();
        }
        if ui
            .add_enabled(
                saved_selection,
                Button::new("Update selection").shortcut_text(
                    app.shell.shortcuts.label(Command::UpdateSelection),
                ),
            )
            .on_hover_text("Re-download the selected objects from the server")
            .clicked()
        {
            app.run_command(Command::UpdateSelection, ui.ctx());
            ui.close();
        }
        if ui
            .add_enabled(
                app.can_update_modified(),
                Button::new("Update modified").shortcut_text(
                    app.shell.shortcuts.label(Command::UpdateModified),
                ),
            )
            .on_hover_text("Re-download the locally modified saved objects")
            .clicked()
        {
            app.run_command(Command::UpdateModified, ui.ctx());
            ui.close();
        }
        if ui.button("Upload changes…").clicked() {
            app.open_upload_dialog();
            ui.close();
        }
        if ui
            .add_enabled(
                !app.shell.selection.is_empty(),
                Button::new("Upload selection…"),
            )
            .on_hover_text("Upload only the selected primitives and their members")
            .clicked()
        {
            app.open_upload_selection_dialog();
            ui.close();
        }
        if ui.button("Changeset manager…").clicked() {
            app.open_changeset_manager();
            ui.close();
        }
        if ui.button("Close changeset…").clicked() {
            app.open_close_changeset_dialog();
            ui.close();
        }
        if ui.button("Notes…").clicked() {
            app.open_notes_dialog();
            ui.close();
        }
        ui.separator();
        if ui.button("Photos/audio…").clicked() {
            app.open_media_dialog();
            ui.close();
        }
        if ui.button("Session…").clicked() {
            app.session.dialog = true;
            app.session.error = None;
            ui.close();
        }
        ui.separator();
        if item(app, ui, "Quit", Command::Quit).clicked() {
            app.run_command(Command::Quit, ui.ctx());
            ui.close();
        }
    });
}

fn edit_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    ui.menu_button("Edit", |ui| {
        let undo = match app.editor.undo_label() {
            Some(label) => format!("Undo {label}"),
            None => "Undo".to_owned(),
        };
        if ui
            .add_enabled(
                app.editor.can_undo(),
                Button::new(undo).shortcut_text(app.shell.shortcuts.label(Command::Undo)),
            )
            .clicked()
        {
            app.run_command(Command::Undo, ui.ctx());
            ui.close();
        }
        let redo = match app.editor.redo_label() {
            Some(label) => format!("Redo {label}"),
            None => "Redo".to_owned(),
        };
        if ui
            .add_enabled(
                app.editor.can_redo(),
                Button::new(redo).shortcut_text(app.shell.shortcuts.label(Command::Redo)),
            )
            .clicked()
        {
            app.run_command(Command::Redo, ui.ctx());
            ui.close();
        }
        if item(app, ui, "History…", Command::History).clicked() {
            app.run_command(Command::History, ui.ctx());
            ui.close();
        }
        if item(app, ui, "Object history…", Command::ObjectHistory).clicked() {
            app.run_command(Command::ObjectHistory, ui.ctx());
            ui.close();
        }
        ui.separator();
        ui.menu_button("Selection", |ui| edit_selection_menu(app, ui));
        ui.menu_button("Clipboard", |ui| edit_clipboard_menu(app, ui));
        ui.menu_button("Geometry", |ui| edit_geometry_menu(app, ui));
        ui.menu_button("Delete", |ui| edit_delete_menu(app, ui));
        ui.separator();
        ui.menu_button("Tools", |ui| edit_tools_menu(app, ui));
    });
}

/// Edit → Selection.
fn edit_selection_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    if item(app, ui, "Select all", Command::SelectAll).clicked() {
        app.run_command(Command::SelectAll, ui.ctx());
        ui.close();
    }
    if item(app, ui, "Invert selection", Command::InvertSelection).clicked() {
        app.run_command(Command::InvertSelection, ui.ctx());
        ui.close();
    }
    let has_way = app
        .shell
        .selection
        .items()
        .iter()
        .any(|primitive| matches!(primitive, PrimitiveRef::Way(_)));
    if ui
        .add_enabled(
            has_way,
            Button::new("Non-branching way sequences").shortcut_text(
                app.shell
                    .shortcuts
                    .label(Command::SelectNonBranchingWaySequences),
            ),
        )
        .on_hover_text("Extend the selected ways along their unambiguous continuations")
        .clicked()
    {
        app.run_command(Command::SelectNonBranchingWaySequences, ui.ctx());
        ui.close();
    }
    if ui
        .add_enabled(
            !app.shell.selection.is_empty(),
            Button::new("Select shared child objects"),
        )
        .on_hover_text("Select the nodes and members shared by the whole selection")
        .clicked()
    {
        app.select_shared_child_objects();
        ui.close();
    }
    if ui.button("Unselect all").clicked() {
        app.clear_selection();
        ui.close();
    }
    ui.separator();
    if item(app, ui, "Search…", Command::Search).clicked() {
        app.run_command(Command::Search, ui.ctx());
        ui.close();
    }
    if item(app, ui, "Selection list…", Command::SelectionList).clicked() {
        app.run_command(Command::SelectionList, ui.ctx());
        ui.close();
    }
    if ui.button("Relations…").clicked() {
        app.open_relation_list();
        ui.close();
    }
    if ui.button("Users…").clicked() {
        app.open_user_list();
        ui.close();
    }
}

/// Edit → Clipboard.
fn edit_clipboard_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    for (label, command) in [
        ("Copy", Command::Copy),
        ("Paste", Command::Paste),
        ("Paste at source", Command::PasteAtSource),
        ("Paste tags", Command::PasteTags),
        ("Duplicate", Command::Duplicate),
    ] {
        if item(app, ui, label, command).clicked() {
            app.run_command(command, ui.ctx());
            ui.close();
        }
    }
    ui.separator();
    let has_node = app
        .shell
        .selection
        .items()
        .iter()
        .any(|primitive| matches!(primitive, crate::osm::PrimitiveRef::Node(_)));
    let has_saved = app
        .shell
        .selection
        .items()
        .iter()
        .any(|primitive| primitive.id() > 0);
    if ui
        .add_enabled(
            has_node,
            Button::new("Copy coordinates")
                .shortcut_text(app.shell.shortcuts.label(Command::CopyCoordinates)),
        )
        .clicked()
    {
        app.run_command(Command::CopyCoordinates, ui.ctx());
        ui.close();
    }
    if ui
        .add_enabled(
            has_saved,
            Button::new("Copy server URLs").shortcut_text(app.shell.shortcuts.label(Command::CopyUrl)),
        )
        .clicked()
    {
        app.run_command(Command::CopyUrl, ui.ctx());
        ui.close();
    }
    if ui.button("Move selection to coordinates…").clicked() {
        app.open_move_dialog();
        ui.close();
    }
}

/// Edit → Geometry: the direction, shape and merge actions.
fn edit_geometry_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    for (label, command) in [
        ("Follow line", Command::FollowLine),
        ("Align nodes in line", Command::AlignInLine),
        ("Align nodes in circle", Command::AlignInCircle),
        ("Create circle", Command::CreateCircle),
        ("Orthogonalize shape", Command::Orthogonalize),
        ("Create multipolygon", Command::CreateMultipolygon),
        ("Update multipolygon", Command::UpdateMultipolygon),
        ("Join areas", Command::JoinAreas),
        ("Simplify way…", Command::SimplifyWay),
        ("Distribute nodes", Command::DistributeNodes),
        ("Mirror", Command::Mirror),
        ("Split way", Command::SplitWay),
        ("Combine ways", Command::CombineWays),
        ("Close way", Command::CloseWay),
        ("Reverse ways", Command::ReverseWay),
        ("Merge nodes", Command::MergeNodes),
        ("Merge selection…", Command::MergeSelection),
        ("Join node to way", Command::JoinNodeToWay),
        ("Move node onto way", Command::MoveNodeOntoWay),
        ("Unglue node", Command::UnglueNode),
        ("Disconnect node from way", Command::UnjoinNodeFromWay),
    ] {
        let enabled =
            command != Command::UpdateMultipolygon || app.can_update_multipolygon();
        if ui
            .add_enabled(
                enabled,
                Button::new(label).shortcut_text(app.shell.shortcuts.label(command)),
            )
            .clicked()
        {
            app.run_command(command, ui.ctx());
            ui.close();
        }
    }
}

/// Edit → Delete.
fn edit_delete_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    if item(app, ui, "Delete selection", Command::Delete).clicked() {
        app.run_command(Command::Delete, ui.ctx());
        ui.close();
    }
    if item(
        app,
        ui,
        "Delete selection with references",
        Command::DeleteWithReferences,
    )
    .clicked()
    {
        app.run_command(Command::DeleteWithReferences, ui.ctx());
        ui.close();
    }
    if item(app, ui, "Purge", Command::Purge).clicked() {
        app.run_command(Command::Purge, ui.ctx());
        ui.close();
    }
}

/// Edit → Tools: the configuration and data list windows.
fn edit_tools_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    if item(app, ui, "Presets…", Command::Presets).clicked() {
        app.run_command(Command::Presets, ui.ctx());
        ui.close();
    }
    if ui.button("Validator…").clicked() {
        app.open_validator();
        ui.close();
    }
    if ui.button("Validator list management…").clicked() {
        app.open_validator_management();
        ui.close();
    }
    ui.separator();
    if item(app, ui, "Preferences…", Command::Preferences).clicked() {
        app.run_command(Command::Preferences, ui.ctx());
        ui.close();
    }
}

fn view_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    ui.menu_button("View", |ui| {
        ui.menu_button("Zoom", |ui| view_zoom_menu(app, ui));
        ui.menu_button("Panels", |ui| view_panels_menu(app, ui));
        ui.menu_button("Data", |ui| view_data_menu(app, ui));
        ui.menu_button("Grid", |ui| view_grid_menu(app, ui));
        ui.menu_button("Style", |ui| view_style_menu(app, ui));
        ui.menu_button("Navigate", |ui| view_navigate_menu(app, ui));
        ui.separator();
        if ui.button("Remote control…").clicked() {
            app.remote_control.dialog = true;
            ui.close();
        }
    });
}

/// View → Zoom.
fn view_zoom_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    for (label, command) in [
        ("Zoom in", Command::ZoomIn),
        ("Zoom out", Command::ZoomOut),
        ("Zoom to selection", Command::ZoomToSelection),
        ("Fit map to data", Command::Fit),
        ("Zoom to layer", Command::ZoomToLayer),
        ("Zoom to download", Command::ZoomToDownload),
        ("Zoom to conflict", Command::ZoomToConflict),
        ("Zoom to problem", Command::ZoomToProblem),
        ("Zoom to previous", Command::ZoomPrevious),
        ("Zoom to next", Command::ZoomNext),
    ] {
        if item(app, ui, label, command).clicked() {
            app.run_command(command, ui.ctx());
            ui.close();
        }
    }
}

/// View → Panels: the right dock and its sections.
fn view_panels_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let mut right_open = app.shell.right_dock_open;
    if ui
        .checkbox(&mut right_open, "Right dock")
        .on_hover_text("Show or hide the whole right dock")
        .changed()
    {
        app.shell.right_dock_open = right_open;
        app.remember_ui_settings();
    }
    ui.separator();
    ui.label(RichText::new("Dock sections").weak().size(11.5));
    for section in crate::ui::DockSection::ALL {
        let mut open = section.is_open(&app.shell);
        if ui
            .checkbox(&mut open, section.label())
            .on_hover_text(match section {
                crate::ui::DockSection::DataBrowser => {
                    "List every primitive; hidden by default for large data sets"
                }
                _ => "Show or hide this dock section",
            })
            .changed()
        {
            section.set_open(&mut app.shell, open);
            app.remember_ui_settings();
        }
    }
    ui.separator();
    let mut minimap = app.shell.minimap_open;
    if ui
        .checkbox(&mut minimap, "Minimap")
        .on_hover_text("Overview map of the data and the current view")
        .changed()
    {
        app.shell.minimap_open = minimap;
        ui.close();
    }
    if item(app, ui, "Fullscreen", Command::Fullscreen).clicked() {
        app.run_command(Command::Fullscreen, ui.ctx());
        ui.close();
    }
    if item(app, ui, "Toolbar…", Command::ToolbarPreferences).clicked() {
        app.run_command(Command::ToolbarPreferences, ui.ctx());
        ui.close();
    }
}

/// View → Data: the information windows and overlays.
fn view_data_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    if item(app, ui, "Advanced info…", Command::Inspect).clicked() {
        app.run_command(Command::Inspect, ui.ctx());
        ui.close();
    }
    if item(app, ui, "Advanced info (web)", Command::InfoWeb).clicked() {
        app.run_command(Command::InfoWeb, ui.ctx());
        ui.close();
    }
    if item(app, ui, "History (web)", Command::HistoryWeb).clicked() {
        app.run_command(Command::HistoryWeb, ui.ctx());
        ui.close();
    }
    if item(app, ui, "Filter…", Command::Filter).clicked() {
        app.run_command(Command::Filter, ui.ctx());
        ui.close();
    }
}

/// View → Grid: the overlay and the engineering-grid rotation.
fn view_grid_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let mut grid = app.shell.grid.visible;
    if ui
        .checkbox(&mut grid, "Grid")
        .on_hover_text("Latitude/longitude grid overlay")
        .changed()
    {
        app.set_grid_visible(grid);
        ui.close();
    }
    let mut engineering = app.shell.grid.engineering;
    if ui
        .checkbox(&mut engineering, "Engineering grid")
        .on_hover_text(
            "Constant east/north lines at a spacing in metres, optionally rotated",
        )
        .changed()
    {
        app.set_grid_engineering(engineering);
        ui.close();
    }
    if ui
        .button("Align grid rotation to selection")
        .on_hover_text("Rotate the grid so its lines are parallel to a selected way or two nodes")
        .clicked()
    {
        app.align_grid_rotation();
        ui.close();
    }
}

/// View → Style: the map paint styles and the toolbar editor.
fn view_style_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    if ui.button("Map style…").clicked() {
        app.shell.style_dialog = true;
        app.shell.style_error = None;
        ui.close();
    }
    if ui.button("Map style settings…").clicked() {
        app.shell.style_settings_dialog = true;
        app.shell.style_settings_error = None;
        ui.close();
    }
}

/// View → Navigate.
fn view_navigate_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    if item(app, ui, "Jump to position…", Command::JumpToPosition).clicked() {
        app.run_command(Command::JumpToPosition, ui.ctx());
        ui.close();
    }
    if ui.button("Go to place…").clicked() {
        app.open_geocode_dialog();
        ui.close();
    }
}

/// The submenu an action lives in, for the menu search index. Commands that
/// stay at the top of File, Edit, View or Help return an empty path.
pub fn command_menu_path(command: Command) -> &'static str {
    if matches!(command, Command::History | Command::ObjectHistory) {
        "edit"
    } else if matches!(
        command,
        Command::SelectAll
            | Command::InvertSelection
            | Command::SelectNonBranchingWaySequences
            | Command::Search
            | Command::SelectionList
    ) {
        "edit selection"
    } else if matches!(
        command,
        Command::Copy
            | Command::Paste
            | Command::PasteAtSource
            | Command::PasteTags
            | Command::Duplicate
            | Command::CopyCoordinates
            | Command::CopyUrl
    ) {
        "edit clipboard"
    } else if matches!(
        command,
        Command::FollowLine
            | Command::AlignInLine
            | Command::AlignInCircle
            | Command::CreateCircle
            | Command::Orthogonalize
            | Command::CreateMultipolygon
            | Command::UpdateMultipolygon
            | Command::JoinAreas
            | Command::SimplifyWay
            | Command::DistributeNodes
            | Command::Mirror
            | Command::SplitWay
            | Command::CombineWays
            | Command::CloseWay
            | Command::ReverseWay
            | Command::MergeNodes
            | Command::MergeSelection
            | Command::JoinNodeToWay
            | Command::MoveNodeOntoWay
            | Command::UnglueNode
            | Command::UnjoinNodeFromWay
    ) {
        "edit geometry"
    } else if matches!(
        command,
        Command::Delete | Command::DeleteWithReferences | Command::Purge
    ) {
        "edit delete"
    } else if matches!(command, Command::Presets | Command::Preferences) {
        "edit tools"
    } else if matches!(
        command,
        Command::ZoomIn
            | Command::ZoomOut
            | Command::ZoomToSelection
            | Command::Fit
            | Command::ZoomToLayer
            | Command::ZoomToDownload
            | Command::ZoomToConflict
            | Command::ZoomToProblem
            | Command::ZoomPrevious
            | Command::ZoomNext
    ) {
        "view zoom"
    } else if matches!(command, Command::Inspect | Command::InfoWeb | Command::HistoryWeb | Command::Filter) {
        "view data"
    } else if matches!(command, Command::Fullscreen | Command::ToolbarPreferences) {
        "view panels"
    } else if matches!(command, Command::JumpToPosition) {
        "view navigate"
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_actions_have_a_submenu_path() {
        for command in [
            Command::SelectAll,
            Command::SelectNonBranchingWaySequences,
            Command::Copy,
            Command::SplitWay,
            Command::UpdateMultipolygon,
            Command::Delete,
            Command::Purge,
            Command::Preferences,
        ] {
            assert!(!command_menu_path(command).is_empty(), "{command:?}");
        }
    }

    #[test]
    fn view_actions_have_a_submenu_path() {
        for command in [
            Command::ZoomIn,
            Command::Fit,
            Command::ZoomPrevious,
            Command::Inspect,
            Command::Filter,
            Command::Fullscreen,
            Command::ToolbarPreferences,
            Command::JumpToPosition,
        ] {
            assert!(command_menu_path(command).starts_with("view"), "{command:?}");
        }
    }

    #[test]
    fn file_and_help_actions_stay_top_level() {
        for command in [Command::Open, Command::Save, Command::Quit, Command::Help] {
            assert_eq!(command_menu_path(command), "");
        }
    }
}

fn help_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    ui.menu_button("Help", |ui| {
        if item(app, ui, "Help", Command::Help).clicked() {
            app.run_command(Command::Help, ui.ctx());
            ui.close();
        }
        if item(app, ui, "Search menu items…", Command::MenuSearch).clicked() {
            app.run_command(Command::MenuSearch, ui.ctx());
            ui.close();
        }
        ui.separator();
        if ui.button("Keyboard shortcuts").clicked() {
            app.shell.shortcuts_dialog = true;
            ui.close();
        }
        if ui.button("About ROSM").clicked() {
            app.shell.about_dialog = true;
            ui.close();
        }
    });
}

fn item(app: &RosmApp, ui: &mut egui::Ui, text: &str, command: Command) -> egui::Response {
    ui.add(Button::new(text).shortcut_text(app.shell.shortcuts.label(command)))
}

/// The open/save/about/shortcut windows, drawn after the panels.
pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    super::styles::windows(app, ui);

    if app.shell.open_dialog {
        let mut open = true;
        egui::Window::new("Open OSM file")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(&ctx, |ui| {
                ui.label("Path to an OSM XML or PBF file:");
                let response = ui.add(
                    egui::TextEdit::singleline(&mut app.shell.path_input)
                        .desired_width(380.0)
                        .hint_text("/path/to/file.osm or /path/to/file.osm.pbf"),
                );
                let submitted =
                    response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.horizontal(|ui| {
                    if ui.button("Browse…").clicked() {
                        app.pick_open_file();
                    }
                    if ui.button("Open").clicked() || submitted {
                        open_path(app);
                    }
                    if ui.button("Cancel").clicked() {
                        app.shell.open_dialog = false;
                    }
                });
                if let Some(source) = &app.source {
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("Currently open: {}", source.display())).weak());
                }
            });
        if !open {
            app.shell.open_dialog = false;
        }
    }

    if app.shell.save_dialog {
        let mut open = true;
        let mut confirm = false;
        egui::Window::new("Save OSM file")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(&ctx, |ui| {
                ui.label("Path to save the OSM XML file:");
                let response = ui.add(
                    egui::TextEdit::singleline(&mut app.shell.save_path_input)
                        .desired_width(380.0)
                        .hint_text("/path/to/file.osm"),
                );
                let submitted =
                    response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.horizontal(|ui| {
                    if ui.button("Browse…").clicked() {
                        app.pick_save_file();
                    }
                    if ui.button("Save").clicked() || submitted {
                        confirm = true;
                    }
                    if ui.button("Cancel").clicked() {
                        app.shell.save_dialog = false;
                    }
                });
                if let Some(source) = &app.source {
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("Currently open: {}", source.display())).weak());
                }
            });
        if confirm {
            let input = app.shell.save_path_input.trim();
            let path = if input.is_empty() {
                app.source.clone()
            } else {
                Some(PathBuf::from(input))
            };
            match path {
                Some(path) => {
                    if let Err(error) = app.save_as(&path) {
                        app.shell.set_status(error);
                    }
                }
                None => app.shell.set_status("Enter a path to save the OSM file"),
            }
        }
        if !open {
            app.shell.save_dialog = false;
        }
    }

    if app.shell.move_dialog {
        let mut open = true;
        egui::Window::new("Move selection")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(&ctx, |ui| {
                ui.label("Latitude and longitude of the first selected node:");
                ui.horizontal(|ui| {
                    ui.label("Lat");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.shell.move_lat)
                            .desired_width(110.0)
                            .hint_text("52.9003523"),
                    );
                    ui.label("Lon");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.shell.move_lon)
                            .desired_width(110.0)
                            .hint_text("8.4055171"),
                    );
                });
                ui.horizontal(|ui| {
                    if ui.button("Move").clicked() {
                        app.apply_move_dialog();
                    }
                    if ui.button("Cancel").clicked() {
                        app.shell.move_dialog = false;
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Every other selected node keeps its offset to the first one.",
                    )
                    .weak(),
                );
            });
        if !open {
            app.shell.move_dialog = false;
        }
    }

    if app.shell.simplify_dialog {
        let mut open = true;
        egui::Window::new("Simplify way")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(&ctx, |ui| {
                ui.label("Maximum error in meters (larger removes more nodes):");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut app.shell.simplify_error)
                            .desired_width(90.0)
                            .hint_text("3.0"),
                    );
                    ui.label("m");
                });
                ui.horizontal(|ui| {
                    if ui.button("Simplify").clicked() {
                        app.apply_simplify_dialog();
                    }
                    if ui.button("Cancel").clicked() {
                        app.shell.simplify_dialog = false;
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Douglas-Peucker over the selected ways; tagged nodes, shared nodes \
                         and repeated nodes are kept.",
                    )
                    .weak(),
                );
            });
        if !open {
            app.shell.simplify_dialog = false;
        }
    }

    if app.shell.search_dialog {
        let mut open = true;
        egui::Window::new("Search")
            .collapsible(false)
            .resizable(true)
            .default_width(430.0)
            .open(&mut open)
            .show(&ctx, |ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut app.shell.search_query)
                        .desired_width(410.0)
                        .hint_text("highway=residential type:way")
                        .font(egui::TextStyle::Monospace),
                );
                if response.changed() {
                    app.refresh_search();
                }
                if let Some(error) = &app.shell.search_error {
                    ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
                } else if !app.shell.search_query.trim().is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "{} result(s)",
                            app.shell.search_results.len()
                        ))
                        .weak(),
                    );
                }
                ui.horizontal(|ui| {
                    let found = !app.shell.search_results.is_empty();
                    if ui
                        .add_enabled(found, Button::new("Select"))
                        .on_hover_text("Replace the selection with the results")
                        .clicked()
                    {
                        app.select_search_results(false);
                    }
                    if ui
                        .add_enabled(found, Button::new("Add to selection"))
                        .clicked()
                    {
                        app.select_search_results(true);
                    }
                    if ui.button("Close").clicked() {
                        app.shell.search_dialog = false;
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(220.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for primitive in app.shell.search_results.clone() {
                            let selected = app.shell.selection.contains(primitive);
                            if ui
                                .selectable_label(selected, primitive.label())
                                .clicked()
                            {
                                app.select_primitive(primitive);
                            }
                        }
                    });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Terms: type:node|way|relation, key=value, key~text, key, -key, \
                         id:N, selected, modified, untagged, user:name, uid:N, role:outer. \
                         Combine with spaces (and), or, - and parentheses.",
                    )
                    .weak()
                    .size(11.5),
                );
            });
        if !open {
            app.shell.search_dialog = false;
        }
    }

    if app.shell.history_dialog {
        let mut open = true;
        egui::Window::new("Command history")
            .collapsible(false)
            .resizable(true)
            .default_width(380.0)
            .open(&mut open)
            .show(&ctx, |ui| {
                let history = app.editor.history();
                let position = app.editor.history_position();
                ui.label(
                    RichText::new(format!(
                        "{position} of {} command(s) applied",
                        history.len()
                    ))
                    .weak(),
                );
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (index, entry) in history.iter().enumerate() {
                            let applied = index < position;
                            let label = format!(
                                "{}. {}{}",
                                index + 1,
                                entry.label,
                                if applied { "" } else { "  (undone)" }
                            );
                            if ui.selectable_label(applied, label).clicked() {
                                app.go_to_history(if applied { index } else { index + 1 });
                            }
                        }
                        if history.is_empty() {
                            ui.label(RichText::new("No commands yet").weak());
                        }
                    });
                ui.separator();
                ui.label(
                    RichText::new(
                        "Click a command to undo it and everything after it, or to redo it \
                         and everything before it.",
                    )
                    .weak()
                    .size(11.5),
                );
            });
        if !open {
            app.shell.history_dialog = false;
        }
    }

    if app.shell.confirm_close {
        let mut open = true;
        let mut outcome = None;
        egui::Window::new("Unsaved changes")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(&ctx, |ui| {
                ui.label("The data set has unsaved changes.");
                ui.label("Save them before closing?");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .button("Save")
                        .on_hover_text("Save the OSM file, then close")
                        .clicked()
                    {
                        outcome = Some(app.confirm_quit_save());
                    }
                    if ui
                        .button("Discard")
                        .on_hover_text("Close without saving the edits")
                        .clicked()
                    {
                        outcome = Some(app.confirm_quit_discard());
                    }
                    if ui.button("Cancel").clicked() {
                        app.shell.cancel_close();
                    }
                });
            });
        if !open {
            app.shell.cancel_close();
        }
        if outcome == Some(crate::app::QuitDecision::CloseNow) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    if app.shell.about_dialog {
        let mut open = true;
        egui::Window::new("About ROSM")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(&ctx, |ui| {
                ui.heading("ROSM");
                ui.label("A pure-Rust OpenStreetMap editor and validator.");
                ui.label(format!("rosm-gui {}", env!("CARGO_PKG_VERSION")));
                ui.add_space(6.0);
                ui.label(RichText::new("Built with egui and wgpu.").weak());
            });
        if !open {
            app.shell.about_dialog = false;
        }
    }

    if app.shell.merge_selection_dialog {
        let mut open = true;
        let active = app.data_layers.active;
        let layers: Vec<(usize, String)> = app
            .data_layers
            .items
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != active)
            .map(|(index, layer)| (index, layer.name.clone()))
            .collect();
        let mut chosen = None;
        egui::Window::new("Merge selection")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(&ctx, |ui| {
                ui.label(format!(
                    "Merge {} selected object(s) into:",
                    app.shell.selection.len()
                ));
                for (index, name) in &layers {
                    let selected = app.shell.merge_selection_target == Some(*index);
                    if ui.selectable_label(selected, name).clicked() {
                        app.shell.merge_selection_target = Some(*index);
                    }
                }
                if let Some(error) = &app.shell.merge_selection_error {
                    ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
                }
                ui.separator();
                ui.horizontal(|ui| {
                    let target = app.shell.merge_selection_target;
                    if ui
                        .add_enabled(target.is_some(), Button::new("Merge"))
                        .clicked()
                    {
                        chosen = target;
                    }
                    if ui.button("Cancel").clicked() {
                        app.shell.merge_selection_dialog = false;
                    }
                });
            });
        if !open {
            app.shell.merge_selection_dialog = false;
        }
        if let Some(target) = chosen {
            app.merge_selection_into(target);
        }
    }

    if app.shell.shortcuts_dialog {
        let mut open = true;
        egui::Window::new("Keyboard shortcuts")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(&ctx, |ui| {
                egui::Grid::new("shortcut_grid")
                    .num_columns(2)
                    .spacing([24.0, 6.0])
                    .striped(true)
                    .show(ui, |ui| {
                        for command in Command::ALL {
                            ui.label(command.title());
                            ui.monospace(app.shell.shortcuts.label(command));
                            ui.end_row();
                        }
                    });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Pan: drag · Zoom: mouse wheel · Select: click · \
                         Shift-click adds · Move: drag a selected node",
                    )
                    .weak(),
                );
            });
        if !open {
            app.shell.shortcuts_dialog = false;
        }
    }
}

fn open_path(app: &mut RosmApp) {
    let path = PathBuf::from(app.shell.path_input.trim());
    if path.as_os_str().is_empty() {
        app.shell.set_status("Enter a path to an OSM file");
        return;
    }
    match app.open_data_layer(&path) {
        Ok(_) => app.shell.open_dialog = false,
        Err(err) => app
            .shell
            .set_status(format!("Could not open {}: {err}", path.display())),
    }
}
