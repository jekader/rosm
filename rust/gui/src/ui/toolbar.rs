//! The toolbar row: file actions, map tools and dock/theme toggles.

use egui::{Button, Margin, RichText};

use super::Tool;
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
                if action(ui, "Save", "Save is coming in M1 (Ctrl+S)") {
                    app.run_command(Command::Save, ui.ctx());
                }
                ui.separator();
                if action(ui, "Undo", "Undo is coming in M1 (Ctrl+Z)") {
                    app.run_command(Command::Undo, ui.ctx());
                }
                if action(ui, "Redo", "Redo is coming in M1 (Ctrl+Y)") {
                    app.run_command(Command::Redo, ui.ctx());
                }
                ui.separator();

                for tool in [Tool::Select, Tool::DrawNode, Tool::DrawWay, Tool::Delete] {
                    tool_button(app, ui, tool);
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let theme_label = app.shell.theme.label();
                    if ui
                        .selectable_label(false, theme_label)
                        .on_hover_text("Switch between the dark and light theme")
                        .clicked()
                    {
                        app.shell.theme = app.shell.theme.toggled();
                    }
                    ui.separator();
                    if ui
                        .selectable_label(app.shell.right_dock_open, "Inspector")
                        .on_hover_text("Show or hide the properties dock")
                        .clicked()
                    {
                        app.shell.toggle_right_dock();
                    }
                    if ui
                        .selectable_label(app.shell.left_dock_open, "Layers")
                        .on_hover_text("Show or hide the layers dock")
                        .clicked()
                    {
                        app.shell.toggle_left_dock();
                    }
                });
            });
        });
}

fn action(ui: &mut egui::Ui, label: &str, tooltip: &str) -> bool {
    ui.add(
        Button::new(RichText::new(label).size(13.0))
            .min_size(egui::vec2(0.0, 22.0))
            .frame(false),
    )
    .on_hover_text(tooltip)
    .clicked()
}

fn tool_button(app: &mut RosmApp, ui: &mut egui::Ui, tool: Tool) {
    if tool.is_available() {
        if ui
            .selectable_label(app.shell.tool == tool, tool.label())
            .on_hover_text(tool.hint())
            .clicked()
        {
            app.shell.tool = tool;
            app.shell
                .set_status(format!("{} tool active", tool.label()));
        }
    } else {
        ui.add_enabled(false, Button::new(tool.label()))
            .on_disabled_hover_text(format!("{} - coming in M1", tool.hint()));
    }
}
