//! The vertical tool strip on the left edge of the map.
//!
//! It replaces the wide layers dock with icon-only buttons, so the map keeps
//! the horizontal space. Icons come from the bundled JOSM artwork in
//! `rust/gui/resources/images` (GPL-2.0-or-later); [`super::icons`] inlines
//! and caches the SVGs.

use egui::{Margin, RichText};

use super::Tool;
use super::icons;
use super::shortcuts::Command;
use super::theme;
use crate::app::RosmApp;

pub fn show(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let scale = app.shell.chrome_scale();
    // The tool strip hugs the reading edge: left in LTR, right in RTL.
    let panel = if app.shell.is_rtl() {
        egui::Panel::right("tool_strip")
    } else {
        egui::Panel::left("tool_strip")
    };
    panel
        .frame(
            egui::Frame::new()
                .fill(theme::toolbar_bg(ui.visuals().dark_mode))
                .inner_margin(theme::scaled_margin(
                    app.shell.font_size,
                    Margin::symmetric(3, 6),
                )),
        )
        .resizable(false)
        .default_size(40.0 * scale)
        .min_size(40.0 * scale)
        .max_size(40.0 * scale)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0 * scale;
            for tool in Tool::ALL {
                let selected = app.shell.tool == tool;
                // The tooltip carries the live key binding, so a rebound key
                // shows here without a second list to maintain.
                let shortcut = Command::ALL
                    .iter()
                    .find(|command| command.tool() == Some(tool))
                    .map(|command| app.shell.shortcuts.label(*command));
                let hint = match shortcut {
                    Some(key) if !key.is_empty() => {
                        format!("{} ({key}) — {}", tool.label(tr), tool.hint(tr))
                    }
                    _ => format!("{} — {}", tool.label(tr), tool.hint(tr)),
                };
                if icons::icon_button(
                    ui,
                    tool.icon(),
                    selected,
                    true,
                    egui::vec2(34.0, 30.0) * scale,
                    &hint,
                ) {
                    app.activate_tool(tool);
                }
            }
            ui.add_space(6.0 * scale);
            ui.separator();
            ui.add_space(4.0 * scale);
            if ui
                .add(egui::Button::new(RichText::new("F").size(12.0 * scale)).frame(false))
                .on_hover_text(tr.t("Fit map to data (F)"))
                .clicked()
            {
                app.request_fit();
            }
        });
}
