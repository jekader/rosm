//! The remote-control settings window and permission dialog.
//!
//! The listener itself lives in `crate::remote_control`; this window turns it
//! on and off, shows the port and the last status, lists the features that are
//! allowed permanently and draws the per-request permission question.

use egui::RichText;

use crate::app::RosmApp;
use crate::remote_control::{PermissionChoice, PermissionSetting};

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    permission_window(app, ui);
    if !app.remote_control.dialog {
        return;
    }
    let ctx = ui.ctx().clone();
    let mut open = true;
    crate::ui::windows::window(
        app,
        &ctx,
        "remote_control",
        tr.t("Remote control"),
        egui::vec2(380.0, 360.0),
    )
    .open(&mut open)
    .show(&ctx, |ui| remote_body(app, ui));
    if !open {
        app.remote_control.dialog = false;
    }
}

/// The permission question for one pending request. It is a modal so a
/// website cannot drive the editor while the user is deciding.
fn permission_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let Some(pending) = app.remote_control.pending_permission.as_ref() else {
        return;
    };
    let feature = pending.feature;
    let description = pending.description.clone();
    let sender = pending.sender.clone();
    let mut choice = None;
    let id = egui::Id::unique("remote_control_permission");
    let area = egui::Modal::default_area(id).fade_in(false);
    egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
        ui.set_min_width(420.0);
        ui.heading(tr.t("Remote control permission"));
        ui.add_space(4.0);
        ui.label(description);
        ui.add_space(2.0);
        ui.label(
            RichText::new(format!(
                "{}: {} · {} {sender}",
                tr.t("Feature"),
                tr.t(feature.label()),
                tr.t("requested by")
            ))
            .weak(),
        );
        ui.add_space(8.0);
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui
                .button(tr.t("Allow once"))
                .on_hover_text(tr.t("Run this request only"))
                .clicked()
            {
                choice = Some(PermissionChoice::AllowOnce);
            }
            if ui
                .button(tr.t("Always for this feature"))
                .on_hover_text(tr.t("Remember this feature in the config file"))
                .clicked()
            {
                choice = Some(PermissionChoice::Always);
            }
            if ui
                .button(tr.t("Deny"))
                .on_hover_text(tr.t("Refuse this request"))
                .clicked()
            {
                choice = Some(PermissionChoice::Deny);
            }
        });
        ui.add_space(2.0);
        ui.label(RichText::new(tr.t("Press Escape to deny.")).weak().size(11.0));
    });
    if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        choice = Some(PermissionChoice::Deny);
    }
    if let Some(choice) = choice {
        let remember = app.remote_control.answer_permission(choice);
        if remember {
            app.remember_ui_settings();
        }
    }
}

/// The remote-control controls, shared by the standalone window and the
/// Preferences dialog's Remote control tab.
pub(crate) fn remote_body(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let mut enabled = app.remote_control.is_running();
    if ui
        .checkbox(&mut enabled, tr.t("Enable the remote-control HTTP endpoint"))
        .changed()
    {
        app.remote_control.apply_enabled(enabled);
        app.remember_ui_settings();
    }
    let mut auto_start = app.remote_control.auto_start;
    if ui
        .checkbox(&mut auto_start, tr.t("Start it when ROSM starts"))
        .on_hover_text(tr.t("The port and this choice are saved in the config file"))
        .changed()
    {
        app.remote_control.auto_start = auto_start;
        app.remember_ui_settings();
    }
    let mut restart = false;
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(tr.t("Port"));
        let response = ui.add(
            egui::TextEdit::singleline(&mut app.remote_control.port_input).desired_width(70.0),
        );
        if response.lost_focus() {
            app.remember_ui_settings();
        }
        if ui
            .button(tr.t("Restart"))
            .on_hover_text(tr.t("Stop and start on the port above"))
            .clicked()
        {
            restart = true;
        }
    });
    if restart {
        app.remote_control.stop();
        app.remote_control.apply_enabled(true);
        app.remember_ui_settings();
    }
    ui.label(RichText::new(&app.remote_control.status).weak());
    ui.separator();
    ui.label(RichText::new(tr.t("Commands")).strong());
    ui.label(
        RichText::new(
            "/load_and_zoom?left=&right=&top=&bottom=[&select=]  ·  /zoom?bbox=minlon,minlat,maxlon,maxlat\n\
             /import?url=https://…/map.osm  ·  /load_object?objects=n1,w2&relation_members=true\n\
             /add_node?lat=&lon=  ·  /imagery?url={z}/{x}/{y}.png\n\
             /select?objects=node1,way2  ·  /features  ·  /version",
        )
        .size(11.5),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(tr.t("The endpoint listens on 127.0.0.1 only and asks before every request."))
            .weak()
            .size(11.5),
    );
    ui.separator();
    ui.label(RichText::new(tr.t("Always allowed features")).strong());
    let allowed = app.remote_control.allowed_permission_keys();
    use crate::remote_control::Feature;
    for feature in Feature::ALL {
        let mut is_allowed = allowed
            .iter()
            .any(|key| Feature::from_key(key) == Some(feature));
        if ui.checkbox(&mut is_allowed, feature.label()).changed() {
            app.remote_control.set_permission(
                feature,
                if is_allowed {
                    PermissionSetting::Allow
                } else {
                    PermissionSetting::Ask
                },
            );
            app.remember_ui_settings();
        }
    }
}
