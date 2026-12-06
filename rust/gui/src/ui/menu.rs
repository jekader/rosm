//! Top menu bar and the small shell dialogs (open file, about, shortcuts).

use egui::{Button, Margin, RichText};

use super::ThemeMode;
use super::shortcuts::Command;
use super::theme;
use crate::app::RosmApp;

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
        if item(ui, "Open…", Command::Open).clicked() {
            app.run_command(Command::Open, ui.ctx());
            ui.close();
        }
        if item(ui, "Save", Command::Save).clicked() {
            app.run_command(Command::Save, ui.ctx());
            ui.close();
        }
        ui.separator();
        if item(ui, "Quit", Command::Quit).clicked() {
            app.run_command(Command::Quit, ui.ctx());
            ui.close();
        }
    });
}

fn edit_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    ui.menu_button("Edit", |ui| {
        if item(ui, "Undo", Command::Undo).clicked() {
            app.run_command(Command::Undo, ui.ctx());
            ui.close();
        }
        if item(ui, "Redo", Command::Redo).clicked() {
            app.run_command(Command::Redo, ui.ctx());
            ui.close();
        }
        ui.separator();
        if item(ui, "Delete selection", Command::Delete).clicked() {
            app.run_command(Command::Delete, ui.ctx());
            ui.close();
        }
    });
}

fn view_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    ui.menu_button("View", |ui| {
        ui.checkbox(&mut app.shell.left_dock_open, "Layers dock");
        ui.checkbox(&mut app.shell.right_dock_open, "Inspector dock");
        ui.separator();
        if item(ui, "Fit map to data", Command::Fit).clicked() {
            app.run_command(Command::Fit, ui.ctx());
            ui.close();
        }
        ui.separator();
        let mut dark = app.shell.theme == ThemeMode::Dark;
        if ui.checkbox(&mut dark, "Dark theme").changed() {
            app.shell.theme = if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
        }
    });
}

fn help_menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    ui.menu_button("Help", |ui| {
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

fn item(ui: &mut egui::Ui, text: &str, command: Command) -> egui::Response {
    ui.add(Button::new(text).shortcut_text(command.shortcut_label()))
}

/// The open-file, about and shortcut windows, drawn after the panels.
pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();

    if app.shell.open_dialog {
        let mut open = true;
        egui::Window::new("Open OSM file")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(&ctx, |ui| {
                ui.label("Path to an OSM XML file:");
                let response = ui.add(
                    egui::TextEdit::singleline(&mut app.shell.path_input)
                        .desired_width(380.0)
                        .hint_text("/path/to/file.osm"),
                );
                let submitted =
                    response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.horizontal(|ui| {
                    if ui.button("Open").clicked() || submitted {
                        open_path(app);
                    }
                    if ui.button("Cancel").clicked() {
                        app.shell.open_dialog = false;
                    }
                });
                if let Some(source) = &app.source {
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("Currently open: {source}")).weak());
                }
            });
        if !open {
            app.shell.open_dialog = false;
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
                            ui.monospace(command.shortcut_label());
                            ui.end_row();
                        }
                    });
                ui.add_space(4.0);
                ui.label(RichText::new("Pan: drag · Zoom: mouse wheel · Select: click").weak());
            });
        if !open {
            app.shell.shortcuts_dialog = false;
        }
    }
}

fn open_path(app: &mut RosmApp) {
    let path = std::path::PathBuf::from(app.shell.path_input.trim());
    if path.as_os_str().is_empty() {
        app.shell.set_status("Enter a path to an OSM file");
        return;
    }
    match app.open_path(&path) {
        Ok(()) => app.shell.open_dialog = false,
        Err(err) => app
            .shell
            .set_status(format!("Could not open {}: {err}", path.display())),
    }
}
