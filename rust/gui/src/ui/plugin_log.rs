//! The plugin log panel and the message a plugin command can show.
//!
//! `env.log` lines are collected from each guest's bounded ring buffer into
//! [`crate::app::RosmApp::plugin_log`]; this window only renders them, newest
//! last, with the plugin id and a timestamp.

use egui::RichText;

use crate::app::RosmApp;

/// `HH:MM:SS` (UTC) for milliseconds since the Unix epoch.
pub fn format_timestamp(millis: u64) -> String {
    let seconds = millis / 1000;
    let of_day = seconds % 86_400;
    format!(
        "{:02}:{:02}:{:02}",
        of_day / 3600,
        (of_day % 3600) / 60,
        of_day % 60
    )
}

/// Draws the log panel and the plugin message dialog, when open.
pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let mut open = app.shell.plugin_log_open;
    let lines = app.plugin_log.borrow().clone();
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "plugin_log",
        "Plugin log",
        egui::vec2(560.0, 240.0),
    )
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            if lines.is_empty() {
                ui.label(RichText::new("No plugin log lines yet.").weak());
            } else {
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in &lines {
                            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                                ui.monospace(format_timestamp(line.timestamp_millis));
                                ui.label(RichText::new(&line.plugin_id).strong());
                                ui.weak(&line.level);
                                ui.label(&line.message);
                            });
                        }
                    });
            }
        });
    app.shell.plugin_log_open = open;

    if let Some(message) = app.shell.plugin_message.clone() {
        let mut close = false;
        crate::ui::windows::window(
            app,
            ui.ctx(),
            "plugin_message",
            "Plugin message",
            egui::vec2(360.0, 140.0),
        )
        .resizable(false)
        .show(ui.ctx(), |ui| {
            ui.label(message);
            if ui.button("OK").clicked() {
                close = true;
            }
        });
        if close {
            app.shell.plugin_message = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_are_utc_seconds_of_the_day() {
        assert_eq!(format_timestamp(0), "00:00:00");
        assert_eq!(format_timestamp(3_661_000), "01:01:01");
        assert_eq!(format_timestamp(86_400_000), "00:00:00");
        assert_eq!(format_timestamp(12_345_678), "03:25:45");
    }
}
