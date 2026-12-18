//! The selection list, JOSM's `SelectionListDialog`.
//!
//! A small window over the current selection with per-primitive zoom and
//! remove buttons, plus zoom to the whole selection. The rows and the bounds
//! are computed from the data set, so both are unit-tested elsewhere.

use egui::RichText;

use crate::app::RosmApp;
use crate::osm::{self, PrimitiveRef};

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.shell.selection_list {
        return;
    }
    let items = app.shell.selection.items().to_vec();
    let mut zoom: Option<Vec<PrimitiveRef>> = None;
    let mut remove: Option<PrimitiveRef> = None;
    let mut clear = false;
    let mut close = false;
    let rows: Vec<(PrimitiveRef, String)> = items
        .iter()
        .map(|primitive| (*primitive, osm::row_label(app.data(), *primitive)))
        .collect();

    let id = egui::Id::unique("selection_list");
    let area = egui::Modal::default_area(id).fade_in(false);
    egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
        ui.set_min_width(460.0);
        ui.heading(tr.t("Selection"));
        if rows.is_empty() {
            ui.label(RichText::new(tr.t("Nothing is selected.")).weak());
        } else {
            ui.label(
                RichText::new(format!(
                    "{} {}",
                    rows.len(),
                    tr.t("selected object(s); filtered objects are not listed.")
                ))
                .weak()
                .size(11.5),
            );
            egui::ScrollArea::vertical()
                .id_salt("selection_rows")
                .max_height(280.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (primitive, label) in &rows {
                        crate::ui::rtl::horizontal(ui, |ui| {
                            ui.monospace(label);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .button(tr.t("×"))
                                    .on_hover_text(tr.t("Remove from the selection"))
                                    .clicked()
                                {
                                    remove = Some(*primitive);
                                }
                                if ui
                                    .button(tr.t("Zoom"))
                                    .on_hover_text(tr.t("Frame this object"))
                                    .clicked()
                                {
                                    zoom = Some(vec![*primitive]);
                                }
                            });
                        });
                        ui.separator();
                    }
                });
        }
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui
                .add_enabled(!rows.is_empty(), egui::Button::new(tr.t("Zoom to selection")))
                .clicked()
            {
                zoom = Some(items.clone());
            }
            if ui
                .add_enabled(!rows.is_empty(), egui::Button::new(tr.t("Clear")))
                .clicked()
            {
                clear = true;
            }
            if ui.button(tr.t("Close")).clicked() {
                close = true;
            }
        });
        ui.label(
            RichText::new(tr.t("Alt+Shift+T reopens this list; 3 also zooms to the selection."))
                .weak()
                .size(11.0),
        );
    });

    if let Some(primitives) = zoom {
        app.fit_primitives(&primitives);
    }
    if let Some(primitive) = remove {
        app.shell.selection.remove(primitive);
        app.ensure_tags();
        app.shell
            .set_status(format!("{} {} {}", tr.t("Removed"), primitive.label(), tr.t("from the selection")));
    }
    if clear {
        app.clear_selection();
    }
    if close {
        app.shell.selection_list = false;
    }
}
