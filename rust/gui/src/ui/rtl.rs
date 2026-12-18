//! Direction-aware layout helpers.
//!
//! egui's `Ui::horizontal` always builds a left-to-right layout, so every row
//! that should mirror in an RTL interface goes through [`horizontal`] or
//! [`horizontal_wrapped`] instead. In LTR mode they are exactly egui's own
//! functions, which keeps the English goldens byte-identical; in RTL mode they
//! use the matching right-to-left layout, and because the callers keep their
//! logical order (label first, field second) the row mirrors as a whole.
//!
//! [`top_down`] right-aligns the children of a vertical container, which is
//! how labels and headings line up with the right edge in RTL.

use egui::{Align, InnerResponse, Layout, Ui};

use crate::bidi;

/// The direction the current frame lays out in.
pub fn direction() -> crate::i18n::Direction {
    bidi::current_direction()
}

/// Whether the current frame mirrors right to left.
pub fn is_rtl() -> bool {
    direction().is_rtl()
}

/// The layout a horizontal row uses in `direction`.
pub fn row_layout(direction: crate::i18n::Direction) -> Layout {
    if direction.is_rtl() {
        Layout::right_to_left(Align::Center)
    } else {
        Layout::left_to_right(Align::Center)
    }
}

/// The layout a wrapping horizontal row uses in `direction`.
#[cfg(test)]
pub fn wrapped_row_layout(direction: crate::i18n::Direction) -> Layout {
    row_layout(direction).with_main_wrap(true)
}

/// The layout a vertical container uses in `direction`: right-aligned children
/// for RTL, the usual left alignment otherwise.
#[cfg(test)]
pub fn column_layout(direction: crate::i18n::Direction) -> Layout {
    if direction.is_rtl() {
        Layout::top_down(Align::Max)
    } else {
        Layout::top_down(Align::Min)
    }
}

/// Runs `add` in `layout` on the right-to-left path.
///
/// Inside a ScrollArea the available rect can be unbounded; a right-to-left
/// layout over an infinite width produces NaN positions (egui's Grid then
/// panics). When that happens the child is clamped to the finite clip rect.
fn rtl_scope<R>(ui: &mut Ui, layout: Layout, add: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
    let available = ui.available_size();
    let rect = ui.clip_rect();
    if (!available.x.is_finite() || !available.y.is_finite())
        && rect.width().is_finite()
        && rect.height().is_finite()
    {
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(rect).layout(layout),
            add,
        )
    } else {
        ui.with_layout(layout, add)
    }
}

/// The size egui's own `horizontal` reserves: full available width, one
/// interact-size row tall. A right-to-left row must reserve the same, or the
/// next widget starts below the whole remaining panel and disappears.
fn horizontal_size(ui: &Ui) -> egui::Vec2 {
    let mut width = ui.available_width();
    if !width.is_finite() {
        width = ui.clip_rect().width();
    }
    if !width.is_finite() {
        width = ui.ctx().content_rect().width();
    }
    egui::vec2(width.max(0.0), ui.spacing().interact_size.y)
}

/// [`Ui::horizontal`] that mirrors in RTL.
pub fn horizontal<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
    if is_rtl() {
        ui.allocate_ui_with_layout(
            horizontal_size(ui),
            Layout::right_to_left(Align::Center),
            add,
        )
    } else {
        ui.horizontal(add)
    }
}

/// [`Ui::horizontal_wrapped`] that mirrors in RTL.
pub fn horizontal_wrapped<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
    if is_rtl() {
        ui.allocate_ui_with_layout(
            horizontal_size(ui),
            Layout::right_to_left(Align::Center).with_main_wrap(true),
            add,
        )
    } else {
        ui.horizontal_wrapped(add)
    }
}

/// [`Ui::horizontal_top`] that mirrors in RTL.
pub fn horizontal_top<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
    if is_rtl() {
        rtl_scope(ui, Layout::right_to_left(Align::Min), add)
    } else {
        ui.horizontal_top(add)
    }
}

/// A vertical scope whose children align to the reading edge.
pub fn top_down<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
    if is_rtl() {
        rtl_scope(ui, Layout::top_down(Align::Max), add)
    } else {
        ui.vertical(add)
    }
}

/// A label and its widget in reading order: label first in LTR, field first
/// in RTL. Inside an `egui::Grid` this mirrors the two cells while the grid
/// itself keeps its LTR row mechanics.
pub fn field(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    if is_rtl() {
        add(ui);
        ui.label(label);
    } else {
        ui.label(label);
        add(ui);
    }
}

/// Mirrors purely layout columns (headers, not numeric data columns) in RTL.
#[cfg(test)]
pub fn mirror_columns<T>(columns: &mut [T]) {
    if is_rtl() {
        columns.reverse();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Direction;

    #[test]
    fn row_layout_follows_the_direction() {
        assert_eq!(
            row_layout(Direction::Ltr).main_dir(),
            egui::Direction::LeftToRight
        );
        assert_eq!(
            row_layout(Direction::Rtl).main_dir(),
            egui::Direction::RightToLeft
        );
        assert!(wrapped_row_layout(Direction::Ltr).main_wrap());
        assert!(wrapped_row_layout(Direction::Rtl).main_wrap());
        assert_eq!(
            wrapped_row_layout(Direction::Rtl).main_dir(),
            egui::Direction::RightToLeft
        );
        assert_eq!(column_layout(Direction::Ltr).cross_align(), Align::Min);
        assert_eq!(column_layout(Direction::Rtl).cross_align(), Align::Max);
    }

    #[test]
    fn mirroring_columns_is_a_no_op_in_ltr_and_reverses_in_rtl() {
        bidi::set_current_direction(Direction::Ltr);
        let mut columns = ["name", "value", "count"];
        mirror_columns(&mut columns);
        assert_eq!(columns, ["name", "value", "count"]);
        bidi::set_current_direction(Direction::Rtl);
        mirror_columns(&mut columns);
        assert_eq!(columns, ["count", "value", "name"]);
        bidi::set_current_direction(Direction::Ltr);
    }

    #[test]
    fn a_row_mirrors_its_segments_in_rtl() {
        bidi::set_current_direction(Direction::Rtl);
        let ctx = egui::Context::default();
        let mut rects = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                horizontal_wrapped(ui, |ui| {
                    for label in ["first", "second", "third"] {
                        rects.push(ui.label(label).rect);
                    }
                });
            },
        );
        output.textures_delta.clear();
        assert_eq!(rects.len(), 3);
        // First logical segment is rightmost; the order mirrors left to
        // right, which is how the status-bar segments are laid out.
        assert!(rects[0].left() > rects[1].left());
        assert!(rects[1].left() > rects[2].left());
        bidi::set_current_direction(Direction::Ltr);
    }

    #[test]
    fn a_hebrew_label_sits_on_the_right_edge() {
        bidi::set_current_direction(Direction::Rtl);
        let ctx = egui::Context::default();
        let mut measured = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 200.0),
                )),
                ..Default::default()
            },
            |ui| {
                ui.with_layout(column_layout(Direction::Rtl), |ui| {
                    let right = ui.available_rect_before_wrap().right();
                    let response = ui.label("שלום עולם");
                    measured = Some((response.rect.right(), right));
                });
            },
        );
        output.textures_delta.clear();
        let (actual, expected) = measured.expect("a frame ran");
        assert!((actual - expected).abs() < 1.0, "{actual} vs {expected}");
        bidi::set_current_direction(Direction::Ltr);
    }
}
