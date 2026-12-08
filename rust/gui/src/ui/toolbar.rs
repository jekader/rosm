//! The toolbar row: file actions, editing history, map tools and dock/theme toggles.

use egui::{Button, Margin, RichText};

use super::Tool;
use super::icons;
use super::shortcuts::Command;
use super::theme;
use crate::app::RosmApp;

pub fn show(app: &mut RosmApp, ui: &mut egui::Ui) {
    egui::Panel::top("toolbar")
        .frame(
            egui::Frame::new()
                .fill(theme::toolbar_bg(ui.visuals().dark_mode))
                .inner_margin(Margin::symmetric(8, 4)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if action(ui, "Open", "Open an OSM file (Ctrl+O)") {
                    app.run_command(Command::Open, ui.ctx());
                }
                let save_label = if app.dirty { "Save •" } else { "Save" };
                if action(ui, save_label, "Save the OSM file (Ctrl+S)") {
                    app.run_command(Command::Save, ui.ctx());
                }
                ui.separator();

                // JOSM's download/upload pair: down-arrow fetches the current
                // view at once, up-arrow opens the changeset window and is
                // enabled only while there are changes to send.
                let icon_size = egui::vec2(26.0, 22.0);
                if icons::icon_button(
                    ui,
                    "download_in_view",
                    false,
                    true,
                    icon_size,
                    "Download the current view from OSM",
                ) {
                    app.download_in_view();
                }
                let upload_enabled = app.can_upload();
                if icons::icon_button(
                    ui,
                    "upload",
                    false,
                    upload_enabled,
                    icon_size,
                    if upload_enabled {
                        "Upload the pending changes to OSM"
                    } else {
                        "Upload changes (no changes yet)"
                    },
                ) {
                    app.open_upload_dialog();
                }
                ui.separator();

                let undo_label = match app.editor.undo_label() {
                    Some(label) => format!("Undo {label}"),
                    None => "Undo".to_owned(),
                };
                if action_enabled(
                    ui,
                    "Undo",
                    &undo_label,
                    app.editor.can_undo(),
                    "Undo the last edit (Ctrl+Z)",
                ) {
                    app.run_command(Command::Undo, ui.ctx());
                }
                let redo_label = match app.editor.redo_label() {
                    Some(label) => format!("Redo {label}"),
                    None => "Redo".to_owned(),
                };
                if action_enabled(
                    ui,
                    "Redo",
                    &redo_label,
                    app.editor.can_redo(),
                    "Redo the last undone edit (Ctrl+Y)",
                ) {
                    app.run_command(Command::Redo, ui.ctx());
                }
                ui.separator();

                for tool in [
                    Tool::Select,
                    Tool::DrawNode,
                    Tool::DrawWay,
                    Tool::Insert,
                    Tool::Split,
                    Tool::Lasso,
                    Tool::Extrude,
                    Tool::Accuracy,
                    Tool::Parallel,
                    Tool::Delete,
                ] {
                    tool_button(app, ui, tool);
                }
                ui.separator();

                // Edit actions whose enabled state follows the selection.
                let actions = [
                    (
                        "Split",
                        Command::SplitWay,
                        app.can_split_way(),
                        "Split the selected way at the selected nodes (P)",
                    ),
                    (
                        "Combine",
                        Command::CombineWays,
                        app.can_combine_ways(),
                        "Combine the selected ways (C)",
                    ),
                    (
                        "Close",
                        Command::CloseWay,
                        app.can_close_way(),
                        "Close the selected open way (Shift+C)",
                    ),
                    (
                        "Reverse",
                        Command::ReverseWay,
                        app.can_reverse_ways(),
                        "Reverse the selected ways (R)",
                    ),
                    (
                        "Mirror",
                        Command::Mirror,
                        app.can_mirror_selection(),
                        "Mirror the selection east-west (Shift+M)",
                    ),
                ];
                for (label, command, enabled, tooltip) in actions {
                    if action_enabled(ui, label, label, enabled, tooltip) {
                        app.run_command(command, ui.ctx());
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let theme_label = app.shell.theme.label();
                    if ui
                        .selectable_label(false, theme_label)
                        .on_hover_text("Switch between the dark and light theme")
                        .clicked()
                    {
                        app.shell.theme = app.shell.theme.toggled();
                        app.remember_ui_settings();
                    }
                    ui.separator();
                    if ui
                        .selectable_label(app.shell.right_dock_open, "Inspector")
                        .on_hover_text("Show or hide the properties dock")
                        .clicked()
                    {
                        app.shell.toggle_right_dock();
                        app.remember_ui_settings();
                    }
                    if ui
                        .selectable_label(app.shell.layers_section_open, "Layers")
                        .on_hover_text("Show or hide the layers dock")
                        .clicked()
                    {
                        app.shell.layers_section_open = !app.shell.layers_section_open;
                        app.remember_ui_settings();
                    }
                });
            });
        });
}

fn action(ui: &mut egui::Ui, label: &str, tooltip: &str) -> bool {
    action_enabled(ui, label, label, true, tooltip)
}

fn action_enabled(
    ui: &mut egui::Ui,
    label: &str,
    _tooltip_title: &str,
    enabled: bool,
    tooltip: &str,
) -> bool {
    ui.add_enabled(
        enabled,
        Button::new(RichText::new(label).size(13.0))
            .min_size(egui::vec2(0.0, 22.0))
            .frame(false),
    )
    .on_hover_text(tooltip)
    .clicked()
}

fn tool_button(app: &mut RosmApp, ui: &mut egui::Ui, tool: Tool) {
    if ui
        .selectable_label(app.shell.tool == tool, tool.label())
        .on_hover_text(tool.hint())
        .clicked()
    {
        app.shell.tool = tool;
        app.shell
            .set_status(format!("{} tool active", tool.label()));
    }
}
