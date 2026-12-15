//! The startup crash-recovery and session-restore windows.
//!
//! Both are driven by pure data in [`crate::autosave`]: the recovery window
//! lists the autosave entries and the session window lists the layers stored
//! on the last exit. The buttons call the decision methods on `RosmApp`.

use egui::RichText;

use crate::app::RosmApp;
use crate::autosave::unix_now;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecoveryAction {
    Recover,
    Discard,
    Later,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionAction {
    Restore,
    NotNow,
}

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    session_window(app, ui);
    recovery_window(app, ui);
}

fn session_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.recovery.session_prompt {
        return;
    }
    let Some(session) = app.recovery.session.as_ref() else {
        app.recovery.session_prompt = false;
        return;
    };
    let layers: Vec<String> = session.layers_for_display();
    let mut action = None;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "restore_session",
        tr.t("Restore previous session"),
        egui::vec2(440.0, 300.0),
    )
    .resizable(false)
    .show(ui.ctx(), |ui| {
            ui.label(tr.t(
                "ROSM remembered these data layers and their viewport from the last \
                 session. Reopen them?",
            ));
            ui.add_space(4.0);
            if layers.is_empty() {
                ui.label(RichText::new(tr.t("(no data layers)")).weak());
            } else {
                for layer in &layers {
                    ui.label(format!("• {layer}"));
                }
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(tr.t(
                    "Preferences -> Backup controls whether this is asked, \
                     always restored or never restored.",
                ))
                .weak()
                .size(11.5),
            );
            ui.add_space(4.0);
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui.button(tr.t("Restore")).clicked() {
                    action = Some(SessionAction::Restore);
                }
                if ui.button(tr.t("Not now")).clicked() {
                    action = Some(SessionAction::NotNow);
                }
            });
        });
    match action {
        Some(SessionAction::Restore) => app.restore_session(),
        Some(SessionAction::NotNow) => app.skip_session_restore(),
        None => {}
    }
}

fn recovery_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.recovery.dialog {
        return;
    }
    let now = unix_now();
    let mut action = None;
    if app.recovery.checked.len() < app.recovery.entries.len() {
        app.recovery
            .checked
            .resize(app.recovery.entries.len(), true);
    }
    let directory = app
        .recovery
        .dir
        .clone()
        .or_else(|| app.autosave_dir())
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "recover_unsaved",
        tr.t("Recover unsaved work"),
        egui::vec2(560.0, 420.0),
    )
    .show(ui.ctx(), |ui| {
            ui.label(tr.t(
                "ROSM did not close normally. These modified layers were snapshotted \
                 automatically; recovering them loads them as normal data layers.",
            ));
            ui.add_space(4.0);
            for index in 0..app.recovery.entries.len() {
                let entry = &app.recovery.entries[index];
                crate::ui::rtl::horizontal(ui, |ui| {
                    ui.checkbox(&mut app.recovery.checked[index], "");
                    ui.vertical(|ui| {
                        let name = if entry.layer_name.is_empty() {
                            entry.file.clone()
                        } else {
                            entry.layer_name.clone()
                        };
                        ui.label(RichText::new(name).strong());
                        let source = entry
                            .source
                            .clone()
                            .unwrap_or_else(|| "(never saved)".to_owned());
                        ui.label(
                            RichText::new(format!(
                                "{} • {}",
                                entry.age_label(now),
                                source
                            ))
                            .weak()
                            .size(11.5),
                        );
                    });
                });
            }
            if !directory.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("{}: {directory}", tr.t("Autosave directory")))
                        .weak()
                        .size(11.0),
                );
            }
            if let Some(message) = &app.recovery.message {
                ui.add_space(4.0);
                ui.label(RichText::new(message).weak());
            }
            if let Some(error) = &app.recovery.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.add_space(6.0);
            crate::ui::rtl::horizontal(ui, |ui| {
                let selected = app
                    .recovery
                    .checked
                    .iter()
                    .filter(|checked| **checked)
                    .count();
                if ui
                    .button(format!("{} ({selected})", tr.t("Recover selected")))
                    .clicked()
                {
                    action = Some(RecoveryAction::Recover);
                }
                if ui.button(tr.t("Discard all")).clicked() {
                    action = Some(RecoveryAction::Discard);
                }
                if ui.button(tr.t("Later")).clicked() {
                    action = Some(RecoveryAction::Later);
                }
            });
        });
    match action {
        Some(RecoveryAction::Recover) => app.recover_selected(),
        Some(RecoveryAction::Discard) => app.discard_recovery(),
        Some(RecoveryAction::Later) => app.later_recovery(),
        None => {}
    }
}
