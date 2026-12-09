//! The remote-control settings window.
//!
//! The listener itself lives in `crate::remote_control`; this window turns it
//! on and off and shows the port and the last status.

use egui::RichText;

use crate::app::RosmApp;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.remote_control.dialog {
        return;
    }
    let ctx = ui.ctx().clone();
    let mut open = true;
    egui::Window::new("Remote control")
        .open(&mut open)
        .default_width(380.0)
        .resizable(true)
        .show(&ctx, |ui| remote_body(app, ui));
    if !open {
        app.remote_control.dialog = false;
    }
}

/// The remote-control controls, shared by the standalone window and the
/// Preferences dialog's Remote control tab.
pub(crate) fn remote_body(app: &mut RosmApp, ui: &mut egui::Ui) {
    let mut enabled = app.remote_control.is_running();
    if ui
        .checkbox(&mut enabled, "Enable the remote-control HTTP endpoint")
        .changed()
    {
        app.remote_control.apply_enabled(enabled);
        app.remember_ui_settings();
    }
    let mut auto_start = app.remote_control.auto_start;
    if ui
        .checkbox(&mut auto_start, "Start it when ROSM starts")
        .on_hover_text("The port and this choice are saved in the config file")
        .changed()
    {
        app.remote_control.auto_start = auto_start;
        app.remember_ui_settings();
    }
    let mut restart = false;
    ui.horizontal(|ui| {
        ui.label("Port");
        let response = ui.add(
            egui::TextEdit::singleline(&mut app.remote_control.port_input)
                .desired_width(70.0),
        );
        if response.lost_focus() {
            app.remember_ui_settings();
        }
        if ui
            .button("Restart")
            .on_hover_text("Stop and start on the port above")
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
    ui.label(RichText::new("Commands").strong());
    ui.label(
        RichText::new(
            "/load_and_zoom?left=&right=&top=&bottom=  ·  /zoom?bbox=minlon,minlat,maxlon,maxlat\n\
             /add_node?lat=&lon=  ·  /imagery?url={z}/{x}/{y}.png\n\
             /load_object?objects=node1,way2  ·  /select?objects=node1\n\
             /features  ·  /version",
        )
        .size(11.5),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(
            "The endpoint listens on 127.0.0.1 only and is off by default.",
        )
        .weak()
        .size(11.5),
    );
}
