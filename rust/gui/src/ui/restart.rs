//! File → Restart's unsaved-changes dialog.
//!
//! The dialog only decides what to do; the actions themselves (save a copy,
//! keep the session and restart, cancel) live on [`RosmApp`](crate::app::RosmApp)
//! so they can be tested without a window.

use crate::app::RosmApp;

/// What the user picked in the restart dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    SaveCopy,
    KeepSession,
    Cancel,
}

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.shell.restart_dialog {
        return;
    }
    let tr = app.shell.language;
    let ctx = ui.ctx().clone();
    let mut open = true;
    let mut choice = None;
    crate::ui::windows::window(
        app,
        &ctx,
        "restart",
        tr.t("Restart ROSM"),
        egui::vec2(480.0, 220.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(&ctx, |ui| {
        ui.label(tr.t("The data set has unsaved changes."));
        ui.label(tr.t("Restart without losing them?"));
        if let Some(error) = &app.shell.restart_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        ui.add_space(6.0);
        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
            if ui
                .button(tr.t("Save a copy…"))
                .on_hover_text(tr.t("Save the edits to a file, then restart"))
                .clicked()
            {
                choice = Some(Choice::SaveCopy);
            }
            if ui
                .button(tr.t("Restart and keep the session"))
                .on_hover_text(tr.t(
                    "Snapshot the edits and reopen the same layers after the restart",
                ))
                .clicked()
            {
                choice = Some(Choice::KeepSession);
            }
            if ui.button(tr.t("Cancel")).clicked() {
                choice = Some(Choice::Cancel);
            }
        });
    });
    if !open {
        choice = Some(Choice::Cancel);
    }
    match choice {
        Some(Choice::SaveCopy) => app.restart_save_copy(),
        Some(Choice::KeepSession) => app.restart_now(&ctx),
        Some(Choice::Cancel) => app.cancel_restart(),
        None => {}
    }
}
