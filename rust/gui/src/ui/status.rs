//! Bottom status bar: active layer, cursor, zoom, selection and mode hint.

use egui::{Margin, RichText};

use super::theme;
use crate::app::RosmApp;
use crate::osm::PrimitiveRef;
use crate::tools::Selection;

/// Node, way and relation counts of a selection.
pub fn selection_counts(selection: &Selection) -> (usize, usize, usize) {
    let mut nodes = 0;
    let mut ways = 0;
    let mut relations = 0;
    for primitive in selection.items() {
        match primitive {
            PrimitiveRef::Node(_) => nodes += 1,
            PrimitiveRef::Way(_) => ways += 1,
            PrimitiveRef::Relation(_) => relations += 1,
        }
    }
    (nodes, ways, relations)
}

pub fn show(app: &mut RosmApp, ui: &mut egui::Ui) {
    egui::Panel::bottom("status_bar")
        .frame(
            egui::Frame::new()
                .fill(theme::status_bg(ui.visuals().dark_mode))
                .inner_margin(Margin::symmetric(8, 3)),
        )
        .show(ui, |ui| {
            let tr = app.shell.language;
            ui.horizontal(|ui| {
                let layer = app.active_layer_name();
                ui.label(RichText::new(layer).strong())
                    .on_hover_text(tr.t("Active data layer"));
                ui.separator();
                let (nodes, ways, relations) = app.live_counts();
                ui.label(format!("{nodes}n · {ways}w · {relations}r"))
                    .on_hover_text(tr.t("Nodes · ways · relations in the active layer"));
                let (snodes, sways, srelations) =
                    selection_counts(&app.shell.selection);
                if snodes + sways + srelations > 0 {
                    ui.separator();
                    ui.label(format!(
                        "sel {snodes}n · {sways}w · {srelations}r"
                    ))
                    .on_hover_text(tr.t("Selected nodes · ways · relations"));
                }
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
                ui.monospace(format!("z{:.1}", app.map.zoom_level()));
                ui.separator();
                ui.label(RichText::new(format!(
                    "{} · {}",
                    app.shell.tool.label(),
                    tr.t(app.shell.tool.short_hint())
                )));
                ui.separator();
                if app.dirty {
                    ui.label(RichText::new("●").strong())
                        .on_hover_text(tr.t("Unsaved changes"));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_counts_split_by_primitive_kind() {
        let mut selection = Selection::default();
        selection.set_many([
            PrimitiveRef::Node(1),
            PrimitiveRef::Node(2),
            PrimitiveRef::Way(10),
            PrimitiveRef::Relation(20),
        ]);
        assert_eq!(selection_counts(&selection), (2, 1, 1));
        assert_eq!(selection_counts(&Selection::default()), (0, 0, 0));
    }
}
