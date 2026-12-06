//! Bottom status bar: primitive counts, cursor, zoom, tool and the latest message.

use egui::{Margin, RichText};

use super::theme;
use crate::app::RosmApp;
use crate::osm;

pub fn show(app: &mut RosmApp, ui: &mut egui::Ui) {
    egui::Panel::bottom("status_bar")
        .frame(
            egui::Frame::new()
                .fill(theme::status_bg(ui.visuals().dark_mode))
                .inner_margin(Margin::symmetric(8, 3)),
        )
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (nodes, ways, relations) = osm::live_counts(app.data());
                ui.label(format!(
                    "{nodes} nodes · {ways} ways · {relations} relations"
                ));
                ui.separator();
                match app.cursor {
                    Some((lat, lon)) => {
                        ui.monospace(format!("{lat:+.6}, {lon:+.6}"));
                    }
                    None => {
                        ui.label(RichText::new("cursor –").weak());
                    }
                }
                ui.separator();
                ui.label(format!("zoom {:.1}", app.map.zoom_level()));
                ui.separator();
                ui.label(RichText::new(app.shell.tool.label()).weak());
                ui.separator();
                if app.dirty {
                    ui.label(RichText::new("● unsaved changes").strong());
                    ui.separator();
                }
                ui.add(
                    egui::Label::new(
                        RichText::new(&app.shell.status).color(ui.visuals().weak_text_color()),
                    )
                    .truncate(),
                );
            });
        });
}
