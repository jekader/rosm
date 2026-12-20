//! Top menu bar and the small shell dialogs (open file, save file, about, shortcuts).

use egui::{Button, Margin, RichText};

use super::menu_layout::{MenuBar, MenuEntry};
use super::shortcuts::Command;
use super::theme;
use crate::app::RosmApp;
use crate::osm::PrimitiveRef;

/// Draws the configured top menus in their saved order (mirrored in RTL).
pub fn show(app: &mut RosmApp, ui: &mut egui::Ui) {
    egui::Panel::top("menu_bar")
        .frame(
            egui::Frame::new()
                .fill(theme::menu_bg(ui.visuals().dark_mode))
                .inner_margin(theme::scaled_margin(
                    app.shell.font_size,
                    Margin::symmetric(6, 2),
                )),
        )
        .show(ui, |ui| {
            let menus = app.shell.menu.visible_menus();
            if app.shell.is_rtl() {
                // Mirror the bar: the first menu is the rightmost item in RTL.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    for menu in menus.iter().rev() {
                        top_menu(app, ui, *menu);
                    }
                });
            } else {
                egui::MenuBar::new().ui(ui, |ui| {
                    for menu in &menus {
                        top_menu(app, ui, *menu);
                    }
                });
            }
        });
}

/// One top-level menu, by the layout's stable id.
fn top_menu(app: &mut RosmApp, ui: &mut egui::Ui, menu: MenuBar) {
    match menu {
        MenuBar::File => file_menu(app, ui),
        MenuBar::Edit => edit_menu(app, ui),
        MenuBar::View => view_menu(app, ui),
        MenuBar::Presets => presets_menu(app, ui),
        MenuBar::Imagery => super::imagery::menu(app, ui),
        MenuBar::Plugins => plugins_menu(app, ui),
        MenuBar::Help => help_menu(app, ui),
    }
}

/// Draws the visible entries of `menu` in the saved order, with the default
/// group separators only between visible entries.
fn entries(app: &mut RosmApp, ui: &mut egui::Ui, menu: MenuBar, mut draw: impl FnMut(&mut RosmApp, &mut egui::Ui, MenuEntry)) {
    let mut first = true;
    for entry in app.shell.menu.visible_entries(menu) {
        if entry.starts_group() && !first {
            ui.separator();
        }
        first = false;
        draw(app, ui, entry);
    }
}

/// The Plugins menu: commands every running guest exported, plus the log
/// panel and a rescan. Commands only reach the host actions allow-listed by
/// `PluginAction`; a guest has no file or network access.
fn plugins_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    ui.menu_button(tr.t("Plugins"), |ui| {
        let commands = app.plugins.commands();
        if commands.is_empty() {
            ui.add_enabled(false, Button::new(tr.t("No plugin commands")));
        } else {
            for (plugin_id, command) in commands {
                let label = match &command.shortcut {
                    Some(shortcut) => format!("{}  ({shortcut})", command.title),
                    None => command.title.clone(),
                };
                if ui
                    .button(label)
                    .on_hover_text(format!("{plugin_id}: {}", command.id))
                    .clicked()
                {
                    app.run_plugin_command(&plugin_id, &command.id);
                    ui.close();
                }
            }
        }
        ui.separator();
        if ui.button(tr.t("Show log")).clicked() {
            app.shell.plugin_log_open = !app.shell.plugin_log_open;
            ui.close();
        }
        if ui.button(tr.t("Reload plugins")).clicked() {
            app.reload_plugins();
            ui.close();
        }
    });
}

/// One `<group>` of the Presets menu, with its menu entries in document order.
#[derive(Default)]
struct PresetGroupNode {
    /// The group's own name; tests read it, the menu label uses `path`.
    #[cfg(test)]
    name: String,
    /// Full group path, for the localized menu label.
    path: String,
    icon: Option<String>,
    /// Presets, child groups and separators in document order (JOSM's JMenu
    /// children).
    rows: Vec<PresetMenuRow>,
    children: Vec<usize>,
}

/// One row of a group: a preset, a child group or a separator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PresetMenuRow {
    Item(usize),
    Group(usize),
    Separator,
}

/// Scripted submenu hover for the Presets menu screenshot hook. While the next
/// target matches a child group's leaf label, a headless pass puts the pointer
/// on that row so egui opens the submenu exactly like a real hover; an
/// interactive scripted run opens the popup directly instead.
#[derive(Default)]
struct PresetHover {
    /// Child group labels still to open, outermost first.
    targets: Vec<String>,
    pointer: Option<egui::Pos2>,
    headless: bool,
}

/// The group tree of the loaded catalogue: groups keep document order and an
/// item without a known group lands at the root.
fn preset_group_nodes(catalog: &rosm_core::preset::xml::PresetCatalog) -> Vec<PresetGroupNode> {
    let mut nodes = vec![PresetGroupNode::default()];
    let mut by_path: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    by_path.insert(String::new(), 0);
    for group in &catalog.groups {
        let parent = group
            .path
            .rsplit_once(" / ")
            .map(|(parent, _)| parent)
            .unwrap_or("");
        let parent_index = by_path.get(parent).copied().unwrap_or(0);
        let index = nodes.len();
        nodes.push(PresetGroupNode {
            #[cfg(test)]
            name: group.name.clone(),
            path: group.path.clone(),
            icon: group.icon.clone(),
            ..PresetGroupNode::default()
        });
        nodes[parent_index].children.push(index);
        by_path.insert(group.path.clone(), index);
    }
    // The catalogue's menu entries (items, child groups and separators in
    // document order) become rows of their group.
    for entry in &catalog.menu {
        let group = by_path.get(&entry.group).copied().unwrap_or(0);
        let row = match &entry.entry {
            rosm_core::preset::xml::PresetMenuEntryKind::Item(index) => {
                PresetMenuRow::Item(*index)
            }
            rosm_core::preset::xml::PresetMenuEntryKind::Group(path) => {
                let Some(child) = by_path.get(path).copied() else {
                    continue;
                };
                PresetMenuRow::Group(child)
            }
            rosm_core::preset::xml::PresetMenuEntryKind::Separator => PresetMenuRow::Separator,
        };
        nodes[group].rows.push(row);
    }
    nodes
}

/// The text JOSM's `PresetTextComparator` sorts a row by: the translated menu
/// label, which is the preset name or the child group name.
fn preset_row_text(
    row: &PresetMenuRow,
    nodes: &[PresetGroupNode],
    catalog: &rosm_core::preset::xml::PresetCatalog,
    pt: &crate::preset_text::PresetTr,
) -> String {
    match row {
        PresetMenuRow::Item(index) => pt.item_name(&catalog.items[*index]),
        PresetMenuRow::Group(index) => pt.group_leaf_name(catalog, &nodes[*index].path),
        PresetMenuRow::Separator => String::new(),
    }
}

/// The rows of one group sorted per separator-delimited segment (JOSM's
/// `TaggingPresetMenu.sortMenu`): group submenus and preset items share one
/// alphanumeric order, and separators keep their document position.
fn preset_menu_rows(
    node: &PresetGroupNode,
    nodes: &[PresetGroupNode],
    catalog: &rosm_core::preset::xml::PresetCatalog,
    sort: bool,
    pt: &crate::preset_text::PresetTr,
) -> Vec<PresetMenuRow> {
    let mut rows = node.rows.clone();
    if sort {
        let mut start = 0;
        while start < rows.len() {
            let end = rows[start..]
                .iter()
                .position(|row| matches!(row, PresetMenuRow::Separator))
                .map(|offset| start + offset)
                .unwrap_or(rows.len());
            rows[start..end].sort_by(|left, right| {
                rosm_core::preset::xml::alphanum_cmp(
                    &preset_row_text(left, nodes, catalog, pt),
                    &preset_row_text(right, nodes, catalog, pt),
                )
            });
            start = end + 1;
        }
    }
    rows
}

/// One preset submenu row: its icon, then a submenu button that fills the rest
/// of the menu width.
///
/// A plain `ui.menu_button` inside `ui.horizontal` shrinks to its label, so its
/// arrow would sit right after the text instead of on the menu edge. The
/// justified vertical scope makes the button take the remaining width, exactly
/// like a top-level menu entry, and the arrow is put on the reading edge: the
/// right in LTR, the left in RTL (egui's atom layout itself is always LTR).
fn preset_submenu(
    ui: &mut egui::Ui,
    icon: Option<&str>,
    label: String,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    crate::ui::rtl::horizontal(ui, |ui| {
        super::presets::preset_icon(ui, icon, 16);
        let size = ui.available_size();
        ui.allocate_ui_with_layout(
            size,
            egui::Layout::top_down_justified(egui::Align::Min),
            |ui| {
                let arrow = egui::containers::menu::SubMenuButton::arrow_atom(None);
                let button = if crate::ui::rtl::is_rtl() {
                    Button::new(label).left_text(arrow)
                } else {
                    Button::new(label).right_text(arrow)
                };
                egui::containers::menu::SubMenuButton::from_button(button)
                    .ui(ui, add_contents)
                    .0
            },
        )
        .inner
    })
    .inner
}

/// Renders one child group as a menu button with its own scroll area.
fn show_preset_child(
    ui: &mut egui::Ui,
    nodes: &[PresetGroupNode],
    child: usize,
    catalog: &rosm_core::preset::xml::PresetCatalog,
    sort: bool,
    pt: &crate::preset_text::PresetTr,
    action: &mut Option<usize>,
    hover: &mut PresetHover,
) {
    let label = pt.group_leaf_name(catalog, &nodes[child].path);
    let response = preset_submenu(ui, nodes[child].icon.as_deref(), label.clone(), |ui| {
        let max_height =
            (ui.ctx().input(|input| input.viewport_rect().height()) * 0.7).max(120.0);
        egui::ScrollArea::vertical()
            .max_height(max_height)
            .show(ui, |ui| {
                show_preset_group(ui, nodes, child, catalog, sort, pt, action, hover);
            });
    });
    if hover.targets.first().is_some_and(|target| *target == label) {
        hover.targets.remove(0);
        if hover.headless {
            hover.pointer = Some(response.rect.center());
        } else {
            let popup = egui::Popup::menu(&response);
            egui::Popup::open_id(ui.ctx(), popup.get_id());
            hover.targets.clear();
        }
    }
}

/// Renders one group's menu rows: presets and child group submenus interleaved
/// in JOSM's separator-delimited sorting, with separators in place.
fn show_preset_group(
    ui: &mut egui::Ui,
    nodes: &[PresetGroupNode],
    node_index: usize,
    catalog: &rosm_core::preset::xml::PresetCatalog,
    sort: bool,
    pt: &crate::preset_text::PresetTr,
    action: &mut Option<usize>,
    hover: &mut PresetHover,
) {
    let node = &nodes[node_index];
    for row in preset_menu_rows(node, nodes, catalog, sort, pt) {
        match row {
            PresetMenuRow::Separator => {
                ui.separator();
            }
            PresetMenuRow::Item(index) => {
                let item = &catalog.items[index];
                ui.horizontal(|ui| {
                    super::presets::preset_icon(ui, item.icon.as_deref(), 16);
                    let response = ui.button(pt.item_name(item));
                    if response.clicked() {
                        *action = Some(index);
                        ui.close();
                    }
                    if !item.group.is_empty() {
                        response.on_hover_text(pt.group_path(catalog, &item.group));
                    }
                });
            }
            PresetMenuRow::Group(child) => {
                show_preset_child(ui, nodes, child, catalog, sort, pt, action, hover);
            }
        }
    }
}

/// The Presets menu: search, preset preferences, then the group tree.
fn presets_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let mut action: Option<usize> = None;
    let response = ui.menu_button(tr.t("Presets"), |ui| {
        if item(app, ui, tr.t("Search preset…"), Command::Presets).clicked() {
            app.run_command(Command::Presets, ui.ctx());
            ui.close();
        }
        if item(
            app,
            ui,
            tr.t("Search for objects by preset…"),
            Command::PresetsSearchObjects,
        )
        .on_hover_text(tr.t("Select all objects matching a preset"))
        .clicked()
        {
            app.run_command(Command::PresetsSearchObjects, ui.ctx());
            ui.close();
        }
        if ui.button(tr.t("Preset preferences…")).clicked() {
            app.shell.preferences.open = true;
            app.shell.preferences.tab = crate::ui::preferences::PreferencesTab::Presets;
            ui.close();
        }
        ui.separator();
        // The full catalogue is parsed on first use, never at startup.
        app.ensure_presets();
        let sort = app.preset_sort_menu;
        let pt = crate::preset_text::PresetTr::new(tr);
        let nodes = preset_group_nodes(&app.presets);
        let max_height = (ui.ctx().input(|input| input.viewport_rect().height()) * 0.7).max(120.0);
        let mut hover = PresetHover {
            targets: app
                .shell
                .open_presets_submenu
                .take()
                .map(|path| path.split('>').map(|part| part.trim().to_owned()).collect())
                .unwrap_or_default(),
            pointer: None,
            headless: app.headless,
        };
        egui::ScrollArea::vertical()
            .max_height(max_height)
            .show(ui, |ui| {
                show_preset_group(
                    ui,
                    &nodes,
                    0,
                    &app.presets,
                    sort,
                    &pt,
                    &mut action,
                    &mut hover,
                );
            });
        if let Some(pointer) = hover.pointer {
            app.shell.menu_pointer = Some(pointer);
        }
        // Keep the rest of a nested scripted path for the next pass: only the
        // pointer input carries over between passes.
        if !hover.targets.is_empty() {
            app.shell.open_presets_submenu = Some(hover.targets.join(">"));
        }
    });
    // Screenshot hook: the first pass opens the menu, the next ones paint it.
    if std::mem::take(&mut app.shell.open_presets_menu) {
        let popup = egui::Popup::menu(&response.response);
        egui::Popup::open_id(ui.ctx(), popup.get_id());
    }
    if let Some(index) = action {
        let item = app.presets.items[index].clone();
        if item.fields.is_empty() {
            app.apply_preset_item(&item, &std::collections::HashMap::new());
        } else {
            app.preset_form = Some(super::presets::PresetForm::new(app, item));
        }
    }
}

fn file_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let response = ui.menu_button(tr.t("File"), |ui| {
        // A long File menu must never extend past the window: cap the popup
        // and scroll instead, so every entry stays reachable on a small
        // screen while the menu bar itself stays one compact row.
        let max_height =
            (ui.ctx().input(|input| input.viewport_rect().height()) * 0.8).max(120.0);
        egui::ScrollArea::vertical()
            .max_height(max_height)
            .show(ui, |ui| {
                entries(app, ui, MenuBar::File, |app, ui, entry| match entry {
                    MenuEntry::FileOpen => file_open_entry(app, ui),
                    MenuEntry::FileSave => file_save_entry(app, ui),
                    MenuEntry::FileDownload => file_download_entry(app, ui),
                    MenuEntry::FileUpdate => file_update_entry(app, ui),
                    MenuEntry::FileUpload => file_upload_entry(app, ui),
                    MenuEntry::FileChangesets => file_changesets_entry(app, ui),
                    MenuEntry::FileNotes => file_notes_entry(app, ui),
                    MenuEntry::FileMedia => file_media_entry(app, ui),
                    MenuEntry::FileSession => file_session_entry(app, ui),
                    MenuEntry::FileExportGpx => file_export_gpx_entry(app, ui),
                    MenuEntry::FileRestart => file_restart_entry(app, ui),
                    MenuEntry::FileQuit => file_quit_entry(app, ui),
                    _ => {}
                });
            });
    });
    // Screenshot hook: keep the menu open across the scripted passes. A popup
    // needs an opening, a sizing and a painting pass, and egui may close it
    // between passes in a headless frame with no pointer.
    if app.shell.open_file_menu {
        let popup = egui::Popup::menu(&response.response);
        if !popup.is_open() {
            egui::Popup::open_id(ui.ctx(), popup.get_id());
        }
        if !app.headless {
            app.shell.open_file_menu = false;
        }
    }
}

/// A scripted submenu is opened the way a pointer would open it: the forced
/// pointer moves onto the submenu button, so the next headless pass hovers it
/// and egui runs the submenu's own sizing and painting passes. An interactive
/// scripted run opens it directly instead.
fn remember_file_submenu(
    app: &mut RosmApp,
    ui: &egui::Ui,
    title: &str,
    response: &egui::Response,
) {
    if app.shell.open_file_submenu.as_deref() != Some(title) {
        return;
    }
    if app.headless {
        app.shell.menu_pointer = Some(response.rect.center());
    } else {
        let popup = egui::Popup::menu(response);
        egui::Popup::open_id(ui.ctx(), popup.get_id());
        app.shell.open_file_submenu = None;
    }
}

// File entries, one function each so the Preferences menu editor can show,
// hide and reorder them. They keep the order and code of the old flat menu.

fn file_open_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if item(app, ui, tr.t("Open…"), Command::Open).clicked() {
        app.run_command(Command::Open, ui.ctx());
        ui.close();
    }
    let recent = app.shell.recent_files.clone();
    ui.add_enabled_ui(!recent.is_empty(), |ui| {
        ui.menu_button(tr.t("Open recent"), |ui| {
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
            if ui.button(tr.t("Clear recent")).clicked() {
                app.shell.clear_recent_files();
                app.remember_ui_settings();
                ui.close();
            }
            if let Some(path) = chosen {
                match app.open_any_file(&path) {
                    Ok(_) => {}
                    Err(error) => app.shell.set_status(app.shell.tf("Could not open {0}: {1}", &[&path.display(), &error])),
                }
                ui.close();
            }
        });
    });
}

fn file_save_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if item(app, ui, tr.t("Save"), Command::Save).clicked() {
        app.run_command(Command::Save, ui.ctx());
        ui.close();
    }
    if ui.button(tr.t("Save layers…")).clicked() {
        app.open_save_layers_dialog();
        ui.close();
    }
}

fn file_download_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let saved_selection = app
        .shell
        .selection
        .items()
        .iter()
        .any(|primitive| primitive.id() > 0);
    let download = ui.menu_button(tr.t("Download"), |ui| {
        if ui.button(tr.t("Download from OSM…")).clicked() {
            app.open_download_dialog();
            ui.close();
        }
        if ui.button(tr.t("Download primitive…")).clicked() {
            app.open_download_primitive_dialog();
            ui.close();
        }
        if ui
            .add_enabled(
                !app.shell.selection.is_empty(),
                Button::new(tr.t("Download along way…")),
            )
            .on_hover_text(tr.t("Download the area around the selected ways"))
            .clicked()
        {
            app.open_download_along_dialog();
            ui.close();
        }
        if ui
            .add_enabled(
                saved_selection,
                Button::new(tr.t("Download parent ways/relations…")).shortcut_text(
                    app.shell.shortcuts.label(Command::DownloadReferrers),
                ),
            )
            .on_hover_text(tr.t("Download the ways and relations that refer to the selection"))
            .clicked()
        {
            app.run_command(Command::DownloadReferrers, ui.ctx());
            ui.close();
        }
    });
    remember_file_submenu(app, ui, "Download", &download.response);
}

fn file_update_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let saved_selection = app
        .shell
        .selection
        .items()
        .iter()
        .any(|primitive| primitive.id() > 0);
    let update = ui.menu_button(tr.t("Update"), |ui| {
        if ui
            .add_enabled(app.data_bounds().is_some(), Button::new(tr.t("Update data")))
            .on_hover_text(tr.t(
                "Re-download the active layer's area and merge the result, keeping local edits",
            ))
            .clicked()
        {
            app.update_data();
            ui.close();
        }
        if ui
            .add_enabled(
                saved_selection,
                Button::new(tr.t("Update selection")).shortcut_text(
                    app.shell.shortcuts.label(Command::UpdateSelection),
                ),
            )
            .on_hover_text(tr.t("Re-download the selected objects from the server"))
            .clicked()
        {
            app.run_command(Command::UpdateSelection, ui.ctx());
            ui.close();
        }
        if ui
            .add_enabled(
                app.can_update_modified(),
                Button::new(tr.t("Update modified")).shortcut_text(
                    app.shell.shortcuts.label(Command::UpdateModified),
                ),
            )
            .on_hover_text(tr.t("Re-download the locally modified saved objects"))
            .clicked()
        {
            app.run_command(Command::UpdateModified, ui.ctx());
            ui.close();
        }
    });
    remember_file_submenu(app, ui, "Update", &update.response);
}

fn file_upload_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let upload = ui.menu_button(tr.t("Upload"), |ui| {
        if ui.button(tr.t("Upload changes…")).clicked() {
            app.open_upload_dialog();
            ui.close();
        }
        if ui
            .add_enabled(
                !app.shell.selection.is_empty(),
                Button::new(tr.t("Upload selection…")),
            )
            .on_hover_text(tr.t("Upload only the selected primitives and their members"))
            .clicked()
        {
            app.open_upload_selection_dialog();
            ui.close();
        }
    });
    remember_file_submenu(app, ui, "Upload", &upload.response);
}

fn file_changesets_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let changesets = ui.menu_button(tr.t("Changesets"), |ui| {
        if ui.button(tr.t("Changeset manager…")).clicked() {
            app.open_changeset_manager();
            ui.close();
        }
        if ui.button(tr.t("Close changeset…")).clicked() {
            app.open_close_changeset_dialog();
            ui.close();
        }
    });
    remember_file_submenu(app, ui, "Changesets", &changesets.response);
}

fn file_notes_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if ui.button(tr.t("Notes…")).clicked() {
        app.open_notes_dialog();
        ui.close();
    }
}

fn file_media_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if ui.button(tr.t("Photos/audio…")).clicked() {
        app.open_media_dialog();
        ui.close();
    }
}

fn file_session_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if ui.button(tr.t("Session…")).clicked() {
        app.session.dialog = true;
        app.session.error = None;
        ui.close();
    }
}

fn file_export_gpx_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if ui
        .button(tr.t("Export GPX…"))
        .on_hover_text(tr.t("Write the active data layer or a GPX layer as GPX"))
        .clicked()
    {
        app.open_gpx_export();
        ui.close();
    }
}

fn file_restart_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if ui
        .button(tr.t("Restart"))
        .on_hover_text(tr.t("Restart ROSM with the same arguments"))
        .clicked()
    {
        if app.request_restart() {
            app.restart_now(ui.ctx());
        }
        ui.close();
    }
}

fn file_quit_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if item(app, ui, tr.t("Quit"), Command::Quit).clicked() {
        app.run_command(Command::Quit, ui.ctx());
        ui.close();
    }
}

fn edit_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    ui.menu_button(tr.t("Edit"), |ui| {
        entries(app, ui, MenuBar::Edit, |app, ui, entry| match entry {
            MenuEntry::EditUndoRedo => edit_undo_redo_entry(app, ui),
            MenuEntry::EditHistory => edit_history_entry(app, ui),
            MenuEntry::EditObjectHistory => edit_object_history_entry(app, ui),
            MenuEntry::EditSelection => {
                ui.menu_button(tr.t("Selection"), |ui| edit_selection_menu(app, ui));
            }
            MenuEntry::EditClipboard => {
                ui.menu_button(tr.t("Clipboard"), |ui| edit_clipboard_menu(app, ui));
            }
            MenuEntry::EditGeometry => {
                ui.menu_button(tr.t("Geometry"), |ui| edit_geometry_menu(app, ui));
            }
            MenuEntry::EditDelete => {
                ui.menu_button(tr.t("Delete"), |ui| edit_delete_menu(app, ui));
            }
            MenuEntry::EditTools => {
                ui.menu_button(tr.t("Tools"), |ui| edit_tools_menu(app, ui));
            }
            _ => {}
        });
    });
}

fn edit_undo_redo_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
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
}

fn edit_history_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if item(app, ui, tr.t("History…"), Command::History).clicked() {
        app.run_command(Command::History, ui.ctx());
        ui.close();
    }
}

fn edit_object_history_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if item(app, ui, tr.t("Object history…"), Command::ObjectHistory).clicked() {
        app.run_command(Command::ObjectHistory, ui.ctx());
        ui.close();
    }
}

/// Edit → Selection.
fn edit_selection_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if item(app, ui, tr.t("Select all"), Command::SelectAll).clicked() {
        app.run_command(Command::SelectAll, ui.ctx());
        ui.close();
    }
    if item(app, ui, tr.t("Invert selection"), Command::InvertSelection).clicked() {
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
            Button::new(tr.t("Non-branching way sequences")).shortcut_text(
                app.shell
                    .shortcuts
                    .label(Command::SelectNonBranchingWaySequences),
            ),
        )
        .on_hover_text(tr.t("Extend the selected ways along their unambiguous continuations"))
        .clicked()
    {
        app.run_command(Command::SelectNonBranchingWaySequences, ui.ctx());
        ui.close();
    }
    if ui
        .add_enabled(
            !app.shell.selection.is_empty(),
            Button::new(tr.t("Select shared child objects")),
        )
        .on_hover_text(tr.t("Select the nodes and members shared by the whole selection"))
        .clicked()
    {
        app.select_shared_child_objects();
        ui.close();
    }
    if ui.button(tr.t("Unselect all")).clicked() {
        app.clear_selection();
        ui.close();
    }
    ui.separator();
    if item(app, ui, tr.t("Search…"), Command::Search).clicked() {
        app.run_command(Command::Search, ui.ctx());
        ui.close();
    }
    if item(app, ui, tr.t("Selection list…"), Command::SelectionList).clicked() {
        app.run_command(Command::SelectionList, ui.ctx());
        ui.close();
    }
    if ui.button(tr.t("Relations…")).clicked() {
        app.open_relation_list();
        ui.close();
    }
    if ui
        .button(tr.t("New relation from selection"))
        .on_hover_text(tr.t("Put the selected primitives in a new relation"))
        .clicked()
    {
        app.create_relation_from_selection();
        ui.close();
    }
    if ui.button(tr.t("Users…")).clicked() {
        app.open_user_list();
        ui.close();
    }
}

/// Edit → Clipboard.
fn edit_clipboard_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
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
            Button::new(tr.t("Copy coordinates"))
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
            Button::new(tr.t("Copy server URLs"))
                .shortcut_text(app.shell.shortcuts.label(Command::CopyUrl)),
        )
        .clicked()
    {
        app.run_command(Command::CopyUrl, ui.ctx());
        ui.close();
    }
    if ui.button(tr.t("Move selection to coordinates…")).clicked() {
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
        let enabled = command != Command::UpdateMultipolygon || app.can_update_multipolygon();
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
    let tr = app.shell.language;
    if item(app, ui, tr.t("Delete selection"), Command::Delete).clicked() {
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
    if item(app, ui, tr.t("Purge"), Command::Purge).clicked() {
        app.run_command(Command::Purge, ui.ctx());
        ui.close();
    }
}

/// Edit → Tools: the configuration and data list windows.
fn edit_tools_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if item(app, ui, tr.t("Presets…"), Command::Presets).clicked() {
        app.run_command(Command::Presets, ui.ctx());
        ui.close();
    }
    if ui.button(tr.t("Validator…")).clicked() {
        app.open_validator();
        ui.close();
    }
    if ui.button(tr.t("Validator list management…")).clicked() {
        app.open_validator_management();
        ui.close();
    }
    ui.separator();
    if item(app, ui, tr.t("Preferences…"), Command::Preferences).clicked() {
        app.run_command(Command::Preferences, ui.ctx());
        ui.close();
    }
}

fn view_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let response = ui.menu_button(tr.t("View"), |ui| {
        entries(app, ui, MenuBar::View, |app, ui, entry| match entry {
            MenuEntry::ViewZoom => {
                ui.menu_button(tr.t("Zoom"), |ui| view_zoom_menu(app, ui));
            }
            MenuEntry::ViewMode => {
                ui.menu_button(tr.t("Mode"), |ui| view_mode_menu(app, ui));
            }
            MenuEntry::ViewPanels => {
                ui.menu_button(tr.t("Panels"), |ui| view_panels_menu(app, ui));
            }
            MenuEntry::ViewData => {
                ui.menu_button(tr.t("Data"), |ui| view_data_menu(app, ui));
            }
            MenuEntry::ViewGrid => {
                ui.menu_button(tr.t("Grid"), |ui| view_grid_menu(app, ui));
            }
            MenuEntry::ViewStyle => {
                ui.menu_button(tr.t("Style"), |ui| view_style_menu(app, ui));
            }
            MenuEntry::ViewNavigate => {
                ui.menu_button(tr.t("Navigate"), |ui| view_navigate_menu(app, ui));
            }
            MenuEntry::ViewFollowPointer => view_follow_entry(app, ui),
            MenuEntry::ViewBoundaries => view_boundaries_entry(app, ui),
            MenuEntry::ViewHud => view_hud_entry(app, ui),
            MenuEntry::ViewRemoteControl => view_remote_control_entry(app, ui),
            _ => {}
        });
    });
    // Screenshot hook: the first pass opens the menu, the second paints it.
    if std::mem::take(&mut app.shell.open_view_menu) {
        let popup = egui::Popup::menu(&response.response);
        egui::Popup::open_id(ui.ctx(), popup.get_id());
    }
}

fn view_follow_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let mut follow = app.shell.viewport_follow;
    if ui
        .checkbox(&mut follow, tr.t("Follow the pointer"))
        .on_hover_text(tr.t("Pan toward the pointer while it stays in the edge margin of the map"))
        .changed()
    {
        app.shell.viewport_follow = follow;
        app.remember_ui_settings();
    }
}

fn view_boundaries_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let mut boundaries = app.map.show_downloaded_boundaries;
    if ui
        .checkbox(&mut boundaries, tr.t("Downloaded data boundaries"))
        .on_hover_text(tr.t("Hatch the area outside the downloaded extent of each visible layer"))
        .changed()
    {
        app.map.show_downloaded_boundaries = boundaries;
        app.remember_ui_settings();
    }
}

fn view_hud_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let mut hud = app.shell.performance.hud;
    if ui
        .checkbox(&mut hud, tr.t("Frame HUD"))
        .on_hover_text(tr.t("Frame time, fps, UI build time, drawn vertices and the adaptive level"))
        .changed()
    {
        app.shell.performance.hud = hud;
        app.remember_ui_settings();
    }
}

fn view_remote_control_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if ui.button(tr.t("Remote control…")).clicked() {
        app.remote_control.dialog = true;
        ui.close();
    }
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

/// View → Mode: the map tools and their live keys.
fn view_mode_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    for (label, command) in [
        ("Select/move", Command::ToolSelect),
        ("Add", Command::ToolAdd),
        ("Improve geometry", Command::ToolImprove),
        ("Split", Command::ToolSplit),
        ("Extrude", Command::ToolExtrude),
    ] {
        if item(app, ui, tr.t(label), command).clicked() {
            app.run_command(command, ui.ctx());
            ui.close();
        }
    }
}

/// View → Panels: the right dock and its sections.
fn view_panels_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let mut hidden = app.shell.dialogs_hidden;
    if ui
        .checkbox(&mut hidden, tr.t("Dialogs panel (Tab)"))
        .on_hover_text(tr.t("Hide the dock and the tool strip so the map fills the window"))
        .changed()
    {
        app.shell.dialogs_hidden = hidden;
        app.remember_ui_settings();
    }
    let mut right_open = app.shell.right_dock_open;
    if ui
        .checkbox(&mut right_open, tr.t("Right dock"))
        .on_hover_text(tr.t("Show or hide the whole right dock"))
        .changed()
    {
        app.shell.right_dock_open = right_open;
        app.remember_ui_settings();
    }
    ui.separator();
    ui.label(RichText::new(tr.t("Dock sections")).weak().size(11.5));
    for section in crate::ui::DockSection::ALL {
        let mut open = section.is_open(&app.shell);
        if ui
            .checkbox(&mut open, tr.t(section.label()))
            .on_hover_text(tr.t(match section {
                crate::ui::DockSection::DataBrowser => {
                    "List every primitive; hidden by default for large data sets"
                }
                _ => "Show or hide this dock section",
            }))
            .changed()
        {
            section.set_open(&mut app.shell, open);
            app.remember_ui_settings();
        }
    }
    ui.separator();
    let mut minimap = app.shell.minimap_open;
    if ui
        .checkbox(&mut minimap, tr.t("Minimap"))
        .on_hover_text(tr.t("Overview map of the data and the current view"))
        .changed()
    {
        app.shell.minimap_open = minimap;
        ui.close();
    }
    if item(app, ui, tr.t("Fullscreen"), Command::Fullscreen).clicked() {
        app.run_command(Command::Fullscreen, ui.ctx());
        ui.close();
    }
    if item(app, ui, tr.t("Toolbar…"), Command::ToolbarPreferences).clicked() {
        app.run_command(Command::ToolbarPreferences, ui.ctx());
        ui.close();
    }
}

/// View → Data: the information windows and overlays.
fn view_data_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if item(app, ui, tr.t("Advanced info…"), Command::Inspect).clicked() {
        app.run_command(Command::Inspect, ui.ctx());
        ui.close();
    }
    if item(app, ui, tr.t("Advanced info (web)"), Command::InfoWeb).clicked() {
        app.run_command(Command::InfoWeb, ui.ctx());
        ui.close();
    }
    if item(app, ui, tr.t("History (web)"), Command::HistoryWeb).clicked() {
        app.run_command(Command::HistoryWeb, ui.ctx());
        ui.close();
    }
    if item(app, ui, tr.t("Filter…"), Command::Filter).clicked() {
        app.run_command(Command::Filter, ui.ctx());
        ui.close();
    }
}

/// View → Grid: the overlay and the engineering-grid rotation.
fn view_grid_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let mut grid = app.shell.grid.visible;
    if ui
        .checkbox(&mut grid, tr.t("Grid"))
        .on_hover_text(tr.t("Latitude/longitude grid overlay"))
        .changed()
    {
        app.set_grid_visible(grid);
        ui.close();
    }
    let mut engineering = app.shell.grid.engineering;
    if ui
        .checkbox(&mut engineering, tr.t("Engineering grid"))
        .on_hover_text(tr.t("Constant east/north lines at a spacing in metres, optionally rotated"))
        .changed()
    {
        app.set_grid_engineering(engineering);
        ui.close();
    }
    if ui
        .button(tr.t("Align grid rotation to selection"))
        .on_hover_text(
            tr.t("Rotate the grid so its lines are parallel to a selected way or two nodes"),
        )
        .clicked()
    {
        app.align_grid_rotation();
        ui.close();
    }
}

/// View → Style: the map paint styles and the toolbar editor.
fn view_style_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if ui.button(tr.t("Map style…")).clicked() {
        app.shell.style_dialog = true;
        app.shell.style_error = None;
        ui.close();
    }
    if ui.button(tr.t("Map style settings…")).clicked() {
        app.shell.style_settings_dialog = true;
        app.shell.style_settings_error = None;
        ui.close();
    }
    ui.separator();
    let mut area_fill_percent = app.map.area_fill_opacity * 100.0;
    let response = ui.add(
        egui::Slider::new(&mut area_fill_percent, 0.0..=100.0)
            .suffix("%")
            .text(tr.t("Area fill opacity")),
    );
    if response.changed() {
        app.map.area_fill_opacity = (area_fill_percent / 100.0).clamp(0.0, 1.0);
        app.remember_ui_settings();
    }
    response.on_hover_text(tr.t(
        "Alpha of polygon fills only; casings, outlines, labels and selections keep full strength",
    ));
}

/// View → Navigate.
fn view_navigate_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if item(app, ui, tr.t("Jump to position…"), Command::JumpToPosition).clicked() {
        app.run_command(Command::JumpToPosition, ui.ctx());
        ui.close();
    }
    if ui.button(tr.t("Go to place…")).clicked() {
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
    } else if matches!(
        command,
        Command::Inspect | Command::InfoWeb | Command::HistoryWeb | Command::Filter
    ) {
        "view data"
    } else if matches!(
        command,
        Command::Fullscreen | Command::ToolbarPreferences | Command::ToggleDialogs
    ) {
        "view panels"
    } else if matches!(command, Command::JumpToPosition) {
        "view navigate"
    } else if matches!(
        command,
        Command::ToolSelect
            | Command::ToolAdd
            | Command::ToolImprove
            | Command::ToolSplit
            | Command::ToolExtrude
    ) {
        "view mode"
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// English preset text, the identity translator.
    fn english_pt() -> crate::preset_text::PresetTr {
        crate::preset_text::PresetTr::new(crate::i18n::Language::english())
    }

    fn menu_app() -> crate::app::RosmApp {
        crate::app::RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='52.90' lon='8.40'/>\
               <node id='2' lat='52.91' lon='8.41'/>\
               <way id='10'><nd ref='1'/><nd ref='2'/></way>\
             </osm>",
        ))
    }

    /// The texts painted by one `app.show` pass, with their screen positions.
    fn painted_texts(
        ctx: &egui::Context,
        app: &mut crate::app::RosmApp,
        screen: egui::Rect,
    ) -> Vec<(String, egui::Pos2)> {
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(screen);
        if let Some(pos) = app.shell.menu_pointer {
            input.events.push(egui::Event::PointerMoved(pos));
        }
        let output = ctx.run_ui(input, |ui| app.show(ui));
        let mut textures = output.textures_delta;
        textures.clear();
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Text(text) => {
                    out.push((text.galley.text().to_owned(), text.pos));
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        walk(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn the_scripted_file_menu_really_opens_and_paints_its_entries() {
        for size in [egui::vec2(1280.0, 800.0), egui::vec2(1024.0, 700.0)] {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let ctx = egui::Context::default();
            let mut app = menu_app();
            app.headless = true;
            app.shell.open_file_menu = true;
            app.shell.menu_screenshot = true;
            // The hook opens the popup in the first pass, the second sizes it
            // invisibly and the third paints it.
            let _first = painted_texts(&ctx, &mut app, screen);
            let _sizing = painted_texts(&ctx, &mut app, screen);
            let texts = painted_texts(&ctx, &mut app, screen);
            let find = |label: &str| {
                texts
                    .iter()
                    .find(|(text, _)| text == label)
                    .map(|(_, pos)| *pos)
                    .unwrap_or_else(|| panic!("{label:?} is painted at {size:?}: {texts:?}"))
            };
            let file = find("File");
            for label in [
                "Open recent",
                "Save layers…",
                "Download",
                "Update",
                "Upload",
                "Changesets",
                "Photos/audio…",
                "Quit",
            ] {
                let pos = find(label);
                assert!(pos.y > file.y, "{label:?} is below the menu bar at {size:?}");
                assert!(screen.contains(pos), "{label:?} at {pos:?} is inside {screen:?}");
            }

            // Then open File -> Download: one pass opens it, one sizes it and
            // one paints it, on top of the File menu's own passes.
            app.shell.open_file_submenu = Some("Download".to_owned());
            let mut texts = Vec::new();
            for _ in 0..6 {
                texts = painted_texts(&ctx, &mut app, screen);
                if texts.iter().any(|(text, _)| text == "Download from OSM…") {
                    break;
                }
            }
            let pos = texts
                .iter()
                .find(|(text, _)| text == "Download from OSM…")
                .map(|(_, pos)| *pos)
                .unwrap_or_else(|| panic!("the Download submenu paints at {size:?}: {texts:?}"));
            assert!(pos.y > file.y, "the submenu is below the menu bar at {size:?}");
            assert!(screen.contains(pos), "the submenu at {pos:?} is inside {screen:?}");
        }
    }

    #[test]
    fn the_menu_bar_follows_the_edited_layout() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let ctx = egui::Context::default();
        let mut app = menu_app();
        app.headless = true;
        // Only the menu bar's own row: the map and the docks paint other text.
        let bar = |texts: &[(String, egui::Pos2)]| -> Vec<(String, egui::Pos2)> {
            texts
                .iter()
                .filter(|(_, pos)| pos.y < 24.0)
                .cloned()
                .collect()
        };
        let labels = |texts: &[(String, egui::Pos2)]| -> Vec<String> {
            bar(texts).into_iter().map(|(text, _)| text).collect()
        };
        let defaults = labels(&painted_texts(&ctx, &mut app, screen));
        for label in ["File", "Edit", "View", "Presets", "Imagery", "Plugins", "Help"] {
            assert!(defaults.iter().any(|text| text == label), "{defaults:?}");
        }

        // Hiding a menu removes its title, the rest stay.
        app.shell.menu.set_menu_visible(MenuBar::Edit, false);
        let hidden = labels(&painted_texts(&ctx, &mut app, screen));
        assert!(!hidden.iter().any(|text| text == "Edit"), "{hidden:?}");
        assert!(hidden.iter().any(|text| text == "File"), "{hidden:?}");

        // Moving Help to the front really changes the painted order.
        app.shell.menu.set_menu_visible(MenuBar::Edit, true);
        app.shell.menu.move_menu(6, -6);
        let moved = bar(&painted_texts(&ctx, &mut app, screen));
        let x = |label: &str| {
            moved
                .iter()
                .find(|(text, _)| text == label)
                .map(|(_, pos)| pos.x)
                .unwrap_or_else(|| panic!("{label:?} is painted: {moved:?}"))
        };
        assert!(x("Help") < x("File"), "{moved:?}");
    }

    #[test]
    fn a_hidden_menu_entry_stops_painting_in_its_menu() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let ctx = egui::Context::default();
        let mut app = menu_app();
        app.headless = true;
        app.shell.open_file_menu = true;
        app.shell.menu_screenshot = true;
        app.shell.menu.set_entry_visible(MenuEntry::FileSave, false);
        let mut texts = Vec::new();
        for _ in 0..3 {
            texts = painted_texts(&ctx, &mut app, screen);
        }
        let all: Vec<&str> = texts.iter().map(|(text, _)| text.as_str()).collect();
        assert!(!all.contains(&"Save layers…"), "{all:?}");
        assert!(all.contains(&"Open…"), "{all:?}");
        assert!(all.contains(&"Quit"), "{all:?}");
    }

    #[test]
    fn opening_and_closing_a_menu_keeps_map_labels_and_footways() {
        // Reproducer: the map loaded with labels and footway/service ways,
        // then a menu opened (and closed) while slow frames had pushed the
        // adaptive controller to its bottom level. The menu must never drop
        // map labels or ways.
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures/footway-middle.osm");
        let mut app = crate::app::RosmApp::open(&fixture).expect("footway fixture opens");
        app.headless = true;
        crate::script::run_script(&mut app, "view 47.01830775 28.8393785 18\n")
            .expect("view script runs");
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let ctx = egui::Context::default();
        // Two warm-up passes lay out the shell and fit the canvas.
        for _ in 0..2 {
            let _ = painted_texts(&ctx, &mut app, screen);
        }
        let baseline = painted_texts(&ctx, &mut app, screen);
        assert!(
            baseline.iter().any(|(text, _)| text == "Business Lunch"),
            "the POI label paints before the menu opens: {baseline:?}"
        );
        assert_eq!(app.map.last_stats().ways_drawn, 6);

        // Slow frames reach the bottom adaptive level; the menu then opens.
        let policy = app.shell.performance.policy();
        for _ in 0..120 {
            app.perf.sample(40.0, &policy);
        }
        assert_eq!(app.perf.level(), crate::adaptive::Level::Coarse);
        app.map.set_adaptive_level(app.perf.level());
        app.shell.open_file_menu = true;
        app.shell.menu_screenshot = true;
        let mut open_texts = Vec::new();
        for _ in 0..3 {
            open_texts = painted_texts(&ctx, &mut app, screen);
        }
        assert!(
            open_texts.iter().any(|(text, _)| text == "Save layers…"),
            "the File menu is open: {open_texts:?}"
        );
        assert!(
            open_texts.iter().any(|(text, _)| text == "Business Lunch"),
            "the POI label stays painted under an open menu: {open_texts:?}"
        );
        assert_eq!(
            app.map.last_stats().ways_drawn,
            6,
            "opening the menu must not drop footway/service ways"
        );
        let open_nodes = app.map.last_stats().vertices.get(crate::budget::Layer::NodeLabel);
        assert!(open_nodes.shapes > 0, "node labels are charged while the menu is open");

        // Close the menu: the map label and ways must still be painted.
        app.shell.open_file_menu = false;
        app.shell.menu_screenshot = false;
        let mut closed = Vec::new();
        for _ in 0..2 {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(screen);
            input.events.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            let output = ctx.run_ui(input, |ui| app.show(ui));
            let mut textures = output.textures_delta;
            textures.clear();
            fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
                match shape {
                    egui::Shape::Text(text) => {
                        out.push((text.galley.text().to_owned(), text.pos));
                    }
                    egui::Shape::Vec(shapes) => {
                        for shape in shapes {
                            walk(shape, out);
                        }
                    }
                    _ => {}
                }
            }
            closed.clear();
            for clipped in &output.shapes {
                walk(&clipped.shape, &mut closed);
            }
        }
        assert!(
            closed.iter().any(|(text, _)| text == "Business Lunch"),
            "the POI label stays after closing the menu: {closed:?}"
        );
        assert_eq!(
            app.map.last_stats().ways_drawn,
            6,
            "closing the menu must not restore a degraded way list"
        );
    }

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
    fn the_menu_follows_the_language_catalog() {
        let de = crate::i18n::Language::from_code("de").unwrap();
        assert_eq!(de.t("Edit"), "Bearbeiten");
        assert_eq!(de.t("View"), "Ansicht");
        assert_eq!(de.t("Open"), "Öffnen");
        assert_eq!(de.t("No such menu string"), "No such menu string");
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
            assert!(
                command_menu_path(command).starts_with("view"),
                "{command:?}"
            );
        }
    }

    #[test]
    fn file_and_help_actions_stay_top_level() {
        for command in [Command::Open, Command::Save, Command::Quit, Command::Help] {
            assert_eq!(command_menu_path(command), "");
        }
    }

    #[test]
    fn the_scripted_presets_menu_really_opens_and_paints_its_groups() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let ctx = egui::Context::default();
        let mut app = menu_app();
        app.headless = true;
        app.presets = rosm_core::preset::PresetCatalog::parse(
            r#"<presets><group name="G"><item name="Cafe" type="node" /></group></presets>"#,
        );
        app.presets_full = true;
        app.shell.open_presets_menu = true;
        app.shell.menu_screenshot = true;
        let _first = painted_texts(&ctx, &mut app, screen);
        let _sizing = painted_texts(&ctx, &mut app, screen);
        let texts = painted_texts(&ctx, &mut app, screen);
        for label in ["Presets", "Search preset…", "Preset preferences…", "G"] {
            assert!(
                texts.iter().any(|(text, _)| text == label),
                "{label:?} is painted: {texts:?}"
            );
        }
    }

    /// The centers of the three-point path shapes (the submenu arrows) in one
    /// frame's output, in paint order.
    fn triangle_centers(output: &egui::FullOutput) -> Vec<egui::Pos2> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Pos2>) {
            match shape {
                egui::Shape::Path(path) if path.points.len() == 3 => {
                    let sum = path
                        .points
                        .iter()
                        .fold(egui::Vec2::ZERO, |sum, point| sum + point.to_vec2());
                    out.push(egui::pos2(sum.x / 3.0, sum.y / 3.0));
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        walk(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn preset_submenu_arrows_sit_on_the_menu_edge_in_both_directions() {
        use crate::i18n::Direction;
        for direction in [Direction::Ltr, Direction::Rtl] {
            crate::bidi::set_current_direction(direction);
            for pixels_per_point in [1.0, 1.5] {
                for enabled in [true, false] {
                    let ctx = egui::Context::default();
                    ctx.set_pixels_per_point(pixels_per_point);
                    let mut input = egui::RawInput::default();
                    input.screen_rect = Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640.0, 480.0),
                    ));
                    let mut column = egui::Rect::NOTHING;
                    let mut row = egui::Rect::NOTHING;
                    let mut interact = 0.0;
                    let mut output = ctx.run_ui(input, |ui| {
                        ui.set_width(360.0);
                        column = ui.available_rect_before_wrap();
                        interact = ui.spacing().interact_size.y;
                        ui.add_enabled_ui(enabled, |ui| {
                            row = preset_submenu(
                                ui,
                                None,
                                "Child group".to_owned(),
                                |ui| {
                                    ui.label("entry");
                                },
                            )
                            .rect;
                        });
                    });
                    output.textures_delta.clear();
                    let arrows = triangle_centers(&output);
                    let arrow = arrows.first().copied().unwrap_or_else(|| {
                        panic!("the submenu arrow is painted ({direction:?}, {pixels_per_point}, {enabled})")
                    });
                    assert_eq!(arrows.len(), 1, "{direction:?} {pixels_per_point} {enabled}");
                    assert!(
                        (row.height() - interact).abs() < 0.5,
                        "the row keeps one interact row: {} vs {interact} ({direction:?} {enabled})",
                        row.height()
                    );
                    match direction {
                        Direction::Ltr => {
                            assert!(
                                (row.right() - column.right()).abs() < 1.0,
                                "the row fills the menu width: {} vs {} ({pixels_per_point}, {enabled})",
                                row.right(),
                                column.right()
                            );
                            assert!(
                                (arrow.x - column.right()).abs() < 20.0,
                                "the arrow is on the right edge: {} vs {} ({pixels_per_point}, {enabled})",
                                arrow.x,
                                column.right()
                            );
                        }
                        Direction::Rtl => {
                            assert!(
                                (row.left() - column.left()).abs() < 1.0,
                                "the row fills the menu width: {} vs {} ({pixels_per_point}, {enabled})",
                                row.left(),
                                column.left()
                            );
                            assert!(
                                (arrow.x - column.left()).abs() < 20.0,
                                "the arrow is on the left edge: {} vs {} ({pixels_per_point}, {enabled})",
                                arrow.x,
                                column.left()
                            );
                        }
                    }
                }
            }
        }
        crate::bidi::set_current_direction(Direction::Ltr);
    }

    #[test]
    fn the_preset_menu_keeps_separator_segments_when_sorting() {
        let catalog = rosm_core::preset::xml::PresetCatalog::parse(
            r#"<presets>
                 <group name="G" icon="presets/way.svg">
                   <item name="C" />
                   <separator />
                   <item name="B" />
                   <item name="A" />
                 </group>
                 <group name="Child of G" />
               </presets>"#,
        );
        let nodes = preset_group_nodes(&catalog);
        assert_eq!(nodes[0].children, vec![1, 2]);
        assert_eq!(nodes[1].name, "G");
        assert!(nodes[1].children.is_empty());
        let rows = preset_menu_rows(&nodes[1], &nodes, &catalog, true, &english_pt());
        assert_eq!(
            rows,
            vec![
                PresetMenuRow::Item(0),
                PresetMenuRow::Separator,
                PresetMenuRow::Item(2),
                PresetMenuRow::Item(1),
            ],
            "the segment before the separator is C, the one after is A/B sorted"
        );
        let unsorted = preset_menu_rows(&nodes[1], &nodes, &catalog, false, &english_pt());
        assert_eq!(
            unsorted,
            vec![
                PresetMenuRow::Item(0),
                PresetMenuRow::Separator,
                PresetMenuRow::Item(1),
                PresetMenuRow::Item(2),
            ]
        );
        assert_eq!(nodes[1].icon.as_deref(), Some("presets/way.svg"));
    }

    #[test]
    fn the_preset_menu_interleaves_groups_and_items_per_segment() {
        let catalog = rosm_core::preset::xml::PresetCatalog::parse(
            r#"<presets>
                 <group name="G">
                   <item name="Zebra" />
                   <group name="Apple" />
                   <item name="Beta" />
                   <separator />
                   <group name="Cherry" />
                 </group>
               </presets>"#,
        );
        let nodes = preset_group_nodes(&catalog);
        // Groups keep document order: G, Apple, Cherry.
        assert_eq!(nodes[1].name, "G");
        assert_eq!(nodes[2].name, "Apple");
        assert_eq!(nodes[3].name, "Cherry");
        assert_eq!(
            preset_menu_rows(&nodes[1], &nodes, &catalog, true, &english_pt()),
            vec![
                PresetMenuRow::Group(2),
                PresetMenuRow::Item(1),
                PresetMenuRow::Item(0),
                PresetMenuRow::Separator,
                PresetMenuRow::Group(3),
            ],
            "Apple, Beta and Zebra share one sorted segment; Cherry stays after the separator"
        );
        assert_eq!(
            preset_menu_rows(&nodes[1], &nodes, &catalog, false, &english_pt()),
            vec![
                PresetMenuRow::Item(0),
                PresetMenuRow::Group(2),
                PresetMenuRow::Item(1),
                PresetMenuRow::Separator,
                PresetMenuRow::Group(3),
            ]
        );
    }

    #[test]
    fn the_scripted_presets_menu_opens_nested_group_submenus() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let ctx = egui::Context::default();
        let mut app = menu_app();
        app.headless = true;
        app.ensure_presets();
        app.shell.open_presets_menu = true;
        app.shell.open_presets_submenu = Some("Geography>Land use".to_owned());
        app.shell.menu_screenshot = true;
        app.shell.menu_pointer = Some(screen.center());
        // Every submenu level needs a hover, a sizing and a painting pass.
        let mut texts = Vec::new();
        for _ in 0..12 {
            texts = painted_texts(&ctx, &mut app, screen);
        }
        for label in ["Boundaries", "Land use", "Nature", "Places", "Farmland"] {
            assert!(
                texts.iter().any(|(text, _)| text == label),
                "{label:?} is painted after opening Geography > Land use: {texts:?}"
            );
        }
    }

    #[test]
    fn the_about_window_names_the_build_versions_and_josm() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let ctx = egui::Context::default();
        let mut app = menu_app();
        app.shell.about_dialog = true;
        // The window is laid out on the first pass and painted on the next.
        let mut texts = Vec::new();
        for _ in 0..2 {
            texts = painted_texts(&ctx, &mut app, screen);
        }
        let texts: Vec<&str> = texts.iter().map(|(text, _)| text.as_str()).collect();
        assert!(
            texts.contains(&&*format!("ROSM {}", crate::build_info::VERSION)),
            "{texts:?}"
        );
        assert!(
            texts.contains(&&*format!(
                "egui {} · wgpu {}",
                crate::build_info::EGUI_VERSION,
                crate::build_info::WGPU_VERSION
            )),
            "{texts:?}"
        );
        assert!(texts.contains(&"ROSM is based on JOSM."), "{texts:?}");
        // The version lines already say which egui/wgpu this build uses.
        assert!(
            !texts.iter().any(|text| text.contains("Built with egui and wgpu")),
            "the redundant egui/wgpu sentence is gone: {texts:?}"
        );
    }
}

fn help_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    ui.menu_button(tr.t("Help"), |ui| {
        entries(app, ui, MenuBar::Help, |app, ui, entry| match entry {
            MenuEntry::HelpHelp => help_help_entry(app, ui),
            MenuEntry::HelpMenuSearch => help_menu_search_entry(app, ui),
            MenuEntry::HelpShortcuts => help_shortcuts_entry(app, ui),
            MenuEntry::HelpAbout => help_about_entry(app, ui),
            _ => {}
        });
    });
}

fn help_help_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if item(app, ui, tr.t("Help"), Command::Help).clicked() {
        app.run_command(Command::Help, ui.ctx());
        ui.close();
    }
}

fn help_menu_search_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if item(app, ui, tr.t("Search menu items…"), Command::MenuSearch).clicked() {
        app.run_command(Command::MenuSearch, ui.ctx());
        ui.close();
    }
}

fn help_shortcuts_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if ui.button(tr.t("Keyboard shortcuts")).clicked() {
        app.shell.shortcuts_dialog = true;
        ui.close();
    }
}

fn help_about_entry(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if ui.button(tr.t("About ROSM")).clicked() {
        app.shell.about_dialog = true;
        ui.close();
    }
}

fn item(app: &RosmApp, ui: &mut egui::Ui, text: &str, command: Command) -> egui::Response {
    ui.add(Button::new(text).shortcut_text(app.shell.shortcuts.label(command)))
}

/// Whether a command can run with the current selection and document. The
/// menus and the map context menu share this so an action is greyed out in
/// both places for the same reason.
pub fn command_enabled(app: &RosmApp, command: Command) -> bool {
    let items = app.shell.selection.items();
    let nodes = items
        .iter()
        .filter(|primitive| matches!(primitive, PrimitiveRef::Node(_)))
        .count();
    let ways = items
        .iter()
        .filter(|primitive| matches!(primitive, PrimitiveRef::Way(_)))
        .count();
    let has_selection = !items.is_empty();
    let has_saved = items.iter().any(|primitive| primitive.id() > 0);
    match command {
        Command::Undo => app.editor.can_undo(),
        Command::Redo => app.editor.can_redo(),
        Command::Copy
        | Command::CopyUrl
        | Command::CopyCoordinates
        | Command::Duplicate
        | Command::Delete
        | Command::DeleteWithReferences
        | Command::Inspect
        | Command::InfoWeb
        | Command::HistoryWeb
        | Command::ObjectHistory => match command {
            Command::CopyCoordinates => nodes > 0,
            Command::CopyUrl | Command::InfoWeb | Command::HistoryWeb | Command::ObjectHistory => {
                has_saved
            }
            _ => has_selection,
        },
        Command::Paste | Command::PasteAtSource => !app.clipboard.is_empty(),
        Command::PasteTags => has_selection && !app.clipboard.common_tags().is_empty(),
        Command::ZoomToSelection => has_selection,
        Command::ZoomToLayer | Command::Fit => app.data_bounds().is_some(),
        Command::SplitWay
        | Command::ReverseWay
        | Command::CloseWay
        | Command::SimplifyWay
        | Command::CreateMultipolygon => ways > 0,
        Command::CombineWays | Command::JoinAreas => ways >= 2,
        Command::MergeNodes => nodes >= 2,
        Command::MergeSelection => has_selection && app.data_layers.len() > 1,
        Command::JoinNodeToWay | Command::MoveNodeOntoWay => nodes > 0 && ways > 0,
        Command::UnglueNode | Command::UnjoinNodeFromWay => nodes > 0,
        Command::FollowLine | Command::Orthogonalize | Command::DistributeNodes => has_selection,
        Command::AlignInLine | Command::AlignInCircle | Command::CreateCircle | Command::Mirror => {
            has_selection
        }
        Command::UpdateMultipolygon => app.can_update_multipolygon(),
        _ => true,
    }
}

/// One command row in the same style as the menus: label, shortcut text and
/// the shared enabled state. Returns whether the command ran.
pub fn command_button(app: &mut RosmApp, ui: &mut egui::Ui, label: &str, command: Command) -> bool {
    let enabled = command_enabled(app, command);
    let response = ui.add_enabled(
        enabled,
        Button::new(label).shortcut_text(app.shell.shortcuts.label(command)),
    );
    if response.clicked() {
        app.run_command(command, ui.ctx());
        true
    } else {
        false
    }
}

/// The open/save/about/shortcut windows, drawn after the panels.
pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let ctx = ui.ctx().clone();
    super::styles::windows(app, ui);

    if app.shell.move_dialog {
        let mut open = true;
        crate::ui::windows::window(
            app,
            &ctx,
            "move_selection",
            tr.t("Move selection"),
            egui::vec2(340.0, 190.0),
        )
        .resizable(false)
        .open(&mut open)
        .show(&ctx, |ui| {
            ui.label(tr.t("Latitude and longitude of the first selected node:"));
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.label(tr.t("Lat"));
                ui.add(
                    egui::TextEdit::singleline(&mut app.shell.move_lat)
                        .desired_width(110.0)
                        .hint_text(tr.t("52.9003523")),
                );
                ui.label(tr.t("Lon"));
                ui.add(
                    egui::TextEdit::singleline(&mut app.shell.move_lon)
                        .desired_width(110.0)
                        .hint_text(tr.t("8.4055171")),
                );
            });
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui.button(tr.t("Move")).clicked() {
                    app.apply_move_dialog();
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    app.shell.move_dialog = false;
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new("Every other selected node keeps its offset to the first one.")
                    .weak(),
            );
        });
        if !open {
            app.shell.move_dialog = false;
        }
    }

    if app.shell.simplify_dialog {
        let mut open = true;
        crate::ui::windows::window(
            app,
            &ctx,
            "simplify_way",
            tr.t("Simplify way"),
            egui::vec2(400.0, 190.0),
        )
        .resizable(false)
        .open(&mut open)
        .show(&ctx, |ui| {
            ui.label(tr.t("Maximum error in meters (larger removes more nodes):"));
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut app.shell.simplify_error)
                        .desired_width(90.0)
                        .hint_text(tr.t("3.0")),
                );
                ui.label(tr.t("m"));
            });
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui.button(tr.t("Simplify")).clicked() {
                    app.apply_simplify_dialog();
                }
                if ui.button(tr.t("Cancel")).clicked() {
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
        crate::ui::windows::window(
            app,
            &ctx,
            "search",
            tr.t("Search"),
            egui::vec2(460.0, 420.0),
        )
        .open(&mut open)
        .show(&ctx, |ui| {
            let error_position = app.shell.search_error_position;
            let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
                search_input_layout(ui, text.as_str(), wrap_width, error_position)
            };
            let response = ui.add(
                egui::TextEdit::singleline(&mut app.shell.search_query)
                    .desired_width(f32::INFINITY)
                    .hint_text(tr.t("highway=residential type:way"))
                    .font(egui::TextStyle::Monospace)
                    .layouter(&mut layouter),
            );
            if response.changed() {
                app.refresh_search();
            }
            if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                app.remember_search();
            }
            if let Some(error) = &app.shell.search_error {
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            } else if !app.shell.search_query.trim().is_empty() {
                let (nodes, ways, relations) =
                    crate::search::result_counts(&app.shell.search_results);
                let total = app.shell.search_results.len();
                ui.label(
                    RichText::new(tr.tf(
                        "{0} result(s): {1} node(s), {2} way(s), {3} relation(s)",
                        &[&total, &nodes, &ways, &relations],
                    ))
                    .weak(),
                );
            }
            if !app.shell.search_history.is_empty() {
                crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                    ui.label(RichText::new(tr.t("Recent:")).weak().size(11.5));
                    for (index, entry) in app.shell.search_history.clone().into_iter().enumerate() {
                        if ui
                            .small_button(short_search(&entry))
                            .on_hover_text(&entry)
                            .clicked()
                        {
                            app.apply_search_history(index);
                        }
                    }
                    if ui.small_button(tr.t("Clear recent")).clicked() {
                        app.clear_search_history();
                    }
                });
            }
            let found = !app.shell.search_results.is_empty();
            let mut ran_action = false;
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                if ui
                    .add_enabled(found, Button::new(tr.t("Select")))
                    .on_hover_text(tr.t("Replace the selection with the results"))
                    .clicked()
                {
                    app.select_search_results(false);
                    ran_action = true;
                }
                if ui
                    .add_enabled(found, Button::new(tr.t("Add to selection")))
                    .clicked()
                {
                    app.select_search_results(true);
                    ran_action = true;
                }
                if ui
                    .add_enabled(found, Button::new(tr.t("Remove from the selection")))
                    .clicked()
                {
                    app.remove_search_results();
                }
                if ui
                    .add_enabled(found, Button::new(tr.t("Zoom to matches")))
                    .on_hover_text(tr.t("Zoom the map to the search results"))
                    .clicked()
                {
                    app.zoom_to_search_results();
                }
                if ui
                    .add_enabled(found, Button::new(tr.t("Copy ids")))
                    .on_hover_text(tr.t("Copy the result ids to the clipboard"))
                    .clicked()
                {
                    app.copy_search_ids(ui.ctx());
                }
                if ui
                    .add_enabled(found, Button::new(tr.t("Export…")))
                    .on_hover_text(tr.t("Export the result list to a file"))
                    .clicked()
                {
                    app.pick_search_export_file();
                }
                if ui.button(tr.t("Close")).clicked() {
                    app.shell.search_dialog = false;
                }
            });
            if ran_action {
                app.remember_search();
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(220.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for primitive in app.shell.search_results.clone() {
                        let selected = app.shell.selection.contains(primitive);
                        let label = crate::search::result_row(&app.editor.data, primitive);
                        if ui.selectable_label(selected, label).clicked() {
                            app.select_primitive(primitive);
                        }
                    }
                });
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "Terms: type:node,way,relation, type:closed, key=value, key!=value, \
                         key~regex, key!~regex, key, key=*, key=, key:contains, id:N, nodes:N, \
                         ways:N, members:N, tags:N, selected, modified, untagged, user:name, \
                         uid:N, role:outer, inview, preset:Name, mapcss:selector, [selector]. \
                         Combine with spaces (and), and, or, xor, - / ! / not and parentheses.",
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
        crate::ui::windows::window(
            app,
            &ctx,
            "command_history",
            tr.t("Command history"),
            egui::vec2(380.0, 420.0),
        )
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
                        ui.label(RichText::new(tr.t("No commands yet")).weak());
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
        crate::ui::windows::window(
            app,
            &ctx,
            "unsaved_changes",
            tr.t("Unsaved changes"),
            egui::vec2(420.0, 190.0),
        )
        .resizable(false)
        .open(&mut open)
        .show(&ctx, |ui| {
            ui.label(tr.t("The data set has unsaved changes."));
            ui.label(tr.t("Save them before closing?"));
            ui.add_space(6.0);
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui
                    .button(tr.t("Save"))
                    .on_hover_text(tr.t("Save the OSM file, then close"))
                    .clicked()
                {
                    outcome = Some(app.confirm_quit_save());
                }
                if ui
                    .button(tr.t("Discard"))
                    .on_hover_text(tr.t("Close without saving the edits"))
                    .clicked()
                {
                    outcome = Some(app.confirm_quit_discard());
                }
                if ui.button(tr.t("Cancel")).clicked() {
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
        crate::ui::windows::window(
            app,
            &ctx,
            "about",
            tr.t("About ROSM"),
            egui::vec2(380.0, 220.0),
        )
        .resizable(false)
        .open(&mut open)
        .show(&ctx, |ui| {
            ui.label(tr.t("A pure-Rust OpenStreetMap editor and validator."));
            ui.label(
                RichText::new(format!("ROSM {}", crate::build_info::VERSION)).strong(),
            );
            ui.label(format!(
                "egui {} · wgpu {}",
                crate::build_info::EGUI_VERSION,
                crate::build_info::WGPU_VERSION
            ));
            ui.add_space(6.0);
            ui.label(tr.t("ROSM is based on JOSM."));
            if ui.link("josm.openstreetmap.de").clicked() {
                app.open_external_url(crate::build_info::JOSM_URL);
            }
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
        crate::ui::windows::window(
            app,
            &ctx,
            "merge_selection",
            tr.t("Merge selection"),
            egui::vec2(420.0, 260.0),
        )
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
            crate::ui::rtl::horizontal(ui, |ui| {
                let target = app.shell.merge_selection_target;
                if ui
                    .add_enabled(target.is_some(), Button::new(tr.t("Merge")))
                    .clicked()
                {
                    chosen = target;
                }
                if ui.button(tr.t("Cancel")).clicked() {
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
}

/// A short label for a history chip; the full expression is the tooltip.
fn short_search(entry: &str) -> String {
    const MAX: usize = 28;
    let mut text: String = entry.chars().take(MAX).collect();
    if entry.chars().count() > MAX {
        text.push('…');
    }
    text
}

/// Lays out the search input, painting the character at the parse error in
/// the error colour so the position is visible inside the field.
fn search_input_layout(
    ui: &egui::Ui,
    text: &str,
    wrap_width: f32,
    error_position: Option<usize>,
) -> std::sync::Arc<egui::Galley> {
    use egui::text::{LayoutJob, TextFormat};
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let color = ui.visuals().text_color();
    let error_color = ui.visuals().error_fg_color;
    let normal = || TextFormat {
        font_id: font.clone(),
        color,
        ..Default::default()
    };
    let mut job = LayoutJob::default();
    let byte = error_position
        .and_then(|position| text.char_indices().nth(position).map(|(index, _)| index))
        .unwrap_or(text.len());
    if byte > 0 {
        job.append(&text[..byte], 0.0, normal());
    }
    if byte < text.len() {
        let length = text[byte..].chars().next().map_or(0, char::len_utf8);
        let end = byte + length;
        job.append(
            &text[byte..end],
            0.0,
            TextFormat {
                font_id: font.clone(),
                color: error_color,
                background: error_color.gamma_multiply(0.25),
                ..Default::default()
            },
        );
        if end < text.len() {
            job.append(&text[end..], 0.0, normal());
        }
    }
    job.wrap.max_width = wrap_width;
    ui.ctx().fonts_mut(|fonts| fonts.layout_job(job))
}

