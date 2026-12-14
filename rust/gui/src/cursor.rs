//! JOSM's map cursors, composed from the bundled SVG artwork.
//!
//! egui cannot install a bitmap cursor through its icon API, so the composed
//! JOSM cursor is painted inside the map canvas at the pointer position and
//! the system cursor is hidden while it is shown (see
//! [`crate::ui::canvas`]). The base cursor is JOSM's `cursor/normal.svg` (a
//! 32 px arrow) or `cursor/crosshair.svg`, and the state overlay is one of the
//! `cursor/modifier/*.svg` icons composited into the southeast corner exactly
//! like JOSM's `ImageProvider.getCursor`.
//!
//! The artwork is JOSM's GPL content, taken from `resources/images/cursor`
//! like the toolbar icons take theirs.

use egui::{Painter, Pos2, Rect, Vec2};

use crate::svg;
use crate::tools::SelectCandidate;

/// JOSM's `ImageSizes.CURSOR` default: the base cursor is 32 logical points.
pub const CURSOR_SIZE: f32 = 32.0;
/// JOSM's modifier SVGs are 16 px icons drawn into the southeast corner of
/// the 32 px base cursor (`ImageOverlay` with its default offsets).
pub const CURSOR_OVERLAY: f32 = 16.0;
/// JOSM's `DEFAULT_HOTSPOT`, relative to the 32 px cursor.
pub const DEFAULT_HOTSPOT: Vec2 = Vec2::new(3.0, 2.0);
/// JOSM's `CROSSHAIR_HOTSPOT`, relative to the 32 px cursor.
pub const CROSSHAIR_HOTSPOT: Vec2 = Vec2::new(10.0, 10.0);

/// The base cursor image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Normal,
    Crosshair,
    Rotate,
    Scale,
}

impl Base {
    /// The bundled asset name, resolved by [`crate::svg::icon_path`].
    pub fn asset(self) -> &'static str {
        match self {
            Self::Normal => "cursor/normal.svg",
            Self::Crosshair => "cursor/crosshair.svg",
            Self::Rotate => "cursor/rotate.svg",
            Self::Scale => "cursor/scale.svg",
        }
    }

    /// Where the hot spot sits inside the 32 px image.
    pub fn hotspot(self) -> Vec2 {
        match self {
            Self::Crosshair => CROSSHAIR_HOTSPOT,
            Self::Normal | Self::Rotate | Self::Scale => DEFAULT_HOTSPOT,
        }
    }
}

/// The state overlay composited into the southeast corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overlay {
    Selection,
    SelectNode,
    SelectWay,
    SelectAdd,
    SelectRemove,
    SelectNodeAdd,
    SelectNodeRemove,
    SelectWayAdd,
    SelectWayRemove,
    JoinNode,
    JoinWay,
    Move,
    Rope,
}

impl Overlay {
    pub fn asset(self) -> &'static str {
        match self {
            Self::Selection => "cursor/modifier/selection.svg",
            Self::SelectNode => "cursor/modifier/select_node.svg",
            Self::SelectWay => "cursor/modifier/select_way.svg",
            Self::SelectAdd => "cursor/modifier/select_add.svg",
            Self::SelectRemove => "cursor/modifier/select_remove.svg",
            Self::SelectNodeAdd => "cursor/modifier/select_node_add.svg",
            Self::SelectNodeRemove => "cursor/modifier/select_node_remove.svg",
            Self::SelectWayAdd => "cursor/modifier/select_way_add.svg",
            Self::SelectWayRemove => "cursor/modifier/select_way_remove.svg",
            Self::JoinNode => "cursor/modifier/joinnode.svg",
            Self::JoinWay => "cursor/modifier/joinway.svg",
            Self::Move => "cursor/modifier/move.svg",
            Self::Rope => "cursor/modifier/rope.svg",
        }
    }

    /// JOSM's `+ "_add"` suffix.
    fn add(self) -> Self {
        match self {
            Self::Selection => Self::SelectAdd,
            Self::SelectNode => Self::SelectNodeAdd,
            Self::SelectWay => Self::SelectWayAdd,
            other => other,
        }
    }

    /// JOSM's `+ "_rm"` suffix.
    fn remove(self) -> Self {
        match self {
            Self::Selection => Self::SelectRemove,
            Self::SelectNode => Self::SelectNodeRemove,
            Self::SelectWay => Self::SelectWayRemove,
            other => other,
        }
    }
}

/// One composed cursor: a base image plus an optional southeast overlay.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapCursor {
    pub base: Base,
    pub overlay: Option<Overlay>,
    /// Rotation of the base sprite in degrees clockwise from screen up
    /// (ABI v2.3). The system pointer never rotates; only this painted sprite.
    pub rotation: f32,
}

impl MapCursor {
    pub fn new(base: Base, overlay: Option<Overlay>) -> Self {
        Self {
            base,
            overlay,
            rotation: 0.0,
        }
    }

    /// The same cursor rotated `degrees` clockwise.
    pub fn rotated(mut self, degrees: f32) -> Self {
        self.rotation = degrees;
        self
    }

    /// Where the 32 px base image is centred for a pointer at `pointer`.
    ///
    /// Without rotation the hot spot offset is the plain layout offset. With
    /// rotation the image centre moves around the pointer so the hot spot
    /// stays exactly under it after the sprite is turned.
    pub fn sprite_center(self, pointer: Pos2) -> Pos2 {
        let offset = Vec2::splat(CURSOR_SIZE * 0.5) - self.base.hotspot();
        if self.rotation == 0.0 {
            return pointer + offset;
        }
        let radians = self.rotation.to_radians();
        let (sin, cos) = radians.sin_cos();
        pointer
            + Vec2::new(
                offset.x * cos - offset.y * sin,
                offset.x * sin + offset.y * cos,
            )
    }

    /// Where the base image and the overlay are painted for a pointer at
    /// `pointer`. The hot spot of the base lands exactly on the pointer.
    pub fn layout(self, pointer: Pos2) -> CursorLayout {
        let origin = pointer - self.base.hotspot();
        let base = Rect::from_min_size(origin, Vec2::splat(CURSOR_SIZE));
        let overlay = self.overlay.map(|_| {
            Rect::from_min_size(
                origin + Vec2::splat(CURSOR_SIZE - CURSOR_OVERLAY),
                Vec2::splat(CURSOR_OVERLAY),
            )
        });
        CursorLayout {
            base,
            overlay,
            hotspot: self.base.hotspot(),
        }
    }
}

/// The painted rectangles of one composed cursor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CursorLayout {
    /// The 32 px base image.
    pub base: Rect,
    /// The 16 px southeast overlay, when the state has one.
    pub overlay: Option<Rect>,
    /// The hot spot inside [`Self::base`]; `base.min + hotspot` is the pointer.
    pub hotspot: Vec2,
}

impl CursorLayout {
    pub fn hotspot_pos(&self) -> Pos2 {
        self.base.min + self.hotspot
    }
}

/// A pointer position placed by a script instead of the real pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ForcedPointer {
    /// Screen points.
    Screen(Pos2),
    /// A primitive; resolved to its screen position once the map is laid out.
    Primitive(crate::osm::PrimitiveRef),
}

impl ForcedPointer {
    /// The screen position on `rect`, or `None` when the primitive is gone.
    /// A way resolves to the midpoint of its first segment, so the pointer
    /// lands on the way rather than on one of its end nodes.
    pub fn resolve(
        self,
        map: &crate::map::MapView,
        rect: Rect,
        data: &crate::osm::DataSet,
    ) -> Option<Pos2> {
        match self {
            Self::Screen(pos) => Some(pos),
            Self::Primitive(primitive) => match primitive {
                crate::osm::PrimitiveRef::Node(id) => {
                    let node = data.node(id)?;
                    Some(map.screen_pos(rect, node.lat, node.lon))
                }
                crate::osm::PrimitiveRef::Way(id) => {
                    let way = data.way(id)?;
                    let mut nodes = way.nodes.iter().filter_map(|id| data.node(*id));
                    let first = nodes.next()?;
                    let (lat, lon) = match nodes.next() {
                        Some(second) => (
                            (first.lat + second.lat) / 2.0,
                            (first.lon + second.lon) / 2.0,
                        ),
                        None => (first.lat, first.lon),
                    };
                    Some(map.screen_pos(rect, lat, lon))
                }
                crate::osm::PrimitiveRef::Relation(_) => None,
            },
        }
    }
}

/// The Select/move cursor, following JOSM's `SelectAction.getCursor` truth
/// table for its MOVE mode: the empty-space default is the dashed selection
/// rectangle, a node or way gets its own marker, Shift adds, and Ctrl adds an
/// unselected target but removes a selected one.
pub fn select_cursor(
    target: Option<SelectCandidate>,
    selected: bool,
    shift: bool,
    ctrl: bool,
) -> MapCursor {
    let overlay = match target {
        Some(SelectCandidate::Node(_)) => Overlay::SelectNode,
        Some(SelectCandidate::Way(_, _)) => Overlay::SelectWay,
        None => Overlay::Selection,
    };
    let overlay = if shift {
        overlay.add()
    } else if ctrl {
        if target.is_none() || selected {
            overlay.remove()
        } else {
            overlay.add()
        }
    } else {
        overlay
    };
    MapCursor::new(Base::Normal, Some(overlay))
}

/// The Draw cursor: a crosshair, plus JOSM's join glyph over a node or way
/// the next click would connect to.
pub fn draw_cursor(target: Option<SelectCandidate>) -> MapCursor {
    let overlay = match target {
        Some(SelectCandidate::Node(_)) => Some(Overlay::JoinNode),
        Some(SelectCandidate::Way(_, _)) => Some(Overlay::JoinWay),
        None => None,
    };
    MapCursor::new(Base::Crosshair, overlay)
}

/// Paints `cursor` with its hot spot at `pointer`. Sizes are in egui points,
/// so the cursor stays 32 logical pixels at any `pixels_per_point`.
///
/// Returns whether the base sprite was actually painted. The canvas hides the
/// system cursor only on `true`: when the artwork cannot be loaded the ordinary
/// tool cursor stays visible instead of leaving no cursor at all.
pub fn paint(painter: &Painter, cursor: MapCursor, pointer: Pos2) -> bool {
    paint_with_loader(painter, cursor, pointer, svg::load)
}

/// [`paint`] with the sprite lookup injectable, so a test can force a failed
/// paint. The overlay is best effort: the base sprite decides the result.
pub(crate) fn paint_with_loader(
    painter: &Painter,
    cursor: MapCursor,
    pointer: Pos2,
    load: impl Fn(&str) -> Option<std::rc::Rc<svg::IconShape>>,
) -> bool {
    let layout = cursor.layout(pointer);
    let Some(shape) = load(cursor.base.asset()) else {
        return false;
    };
    if cursor.rotation == 0.0 {
        svg::paint(painter, &shape, layout.base.center(), CURSOR_SIZE, 1.0);
    } else {
        svg::paint_rotated(
            painter,
            &shape,
            cursor.sprite_center(pointer),
            CURSOR_SIZE,
            1.0,
            cursor.rotation,
        );
    }
    if let (Some(overlay), Some(rect)) = (cursor.overlay, layout.overlay)
        && let Some(shape) = load(overlay.asset())
    {
        svg::paint(painter, &shape, rect.center(), CURSOR_OVERLAY, 1.0);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::PrimitiveRef;

    fn node() -> Option<SelectCandidate> {
        Some(SelectCandidate::Node(1))
    }

    fn way() -> Option<SelectCandidate> {
        Some(SelectCandidate::Way(10, 0))
    }

    #[test]
    fn select_cursor_defaults_to_the_selection_rectangle() {
        assert_eq!(
            select_cursor(None, false, false, false),
            MapCursor::new(Base::Normal, Some(Overlay::Selection))
        );
        assert_eq!(
            select_cursor(node(), false, false, false),
            MapCursor::new(Base::Normal, Some(Overlay::SelectNode))
        );
        assert_eq!(
            select_cursor(way(), false, false, false),
            MapCursor::new(Base::Normal, Some(Overlay::SelectWay))
        );
    }

    #[test]
    fn shift_always_requests_the_add_variant() {
        assert_eq!(
            select_cursor(None, false, true, false).overlay,
            Some(Overlay::SelectAdd)
        );
        assert_eq!(
            select_cursor(node(), true, true, false).overlay,
            Some(Overlay::SelectNodeAdd)
        );
        assert_eq!(
            select_cursor(way(), true, true, false).overlay,
            Some(Overlay::SelectWayAdd)
        );
        // Shift wins over Ctrl, like JOSM's if/else chain.
        assert_eq!(
            select_cursor(node(), true, true, true).overlay,
            Some(Overlay::SelectNodeAdd)
        );
    }

    #[test]
    fn ctrl_adds_unselected_targets_and_removes_selected_ones() {
        assert_eq!(
            select_cursor(None, false, false, true).overlay,
            Some(Overlay::SelectRemove)
        );
        assert_eq!(
            select_cursor(node(), false, false, true).overlay,
            Some(Overlay::SelectNodeAdd)
        );
        assert_eq!(
            select_cursor(node(), true, false, true).overlay,
            Some(Overlay::SelectNodeRemove)
        );
        assert_eq!(
            select_cursor(way(), false, false, true).overlay,
            Some(Overlay::SelectWayAdd)
        );
        assert_eq!(
            select_cursor(way(), true, false, true).overlay,
            Some(Overlay::SelectWayRemove)
        );
    }

    #[test]
    fn draw_cursor_joins_nodes_and_ways() {
        assert_eq!(
            draw_cursor(None),
            MapCursor::new(Base::Crosshair, None)
        );
        assert_eq!(
            draw_cursor(node()).overlay,
            Some(Overlay::JoinNode)
        );
        assert_eq!(
            draw_cursor(way()).overlay,
            Some(Overlay::JoinWay)
        );
    }

    #[test]
    fn a_rotated_cursor_keeps_its_hotspot_on_the_pointer() {
        let pointer = Pos2::new(100.0, 50.0);
        let plain = MapCursor::new(Base::Crosshair, None);
        assert_eq!(plain.rotation, 0.0);
        assert_eq!(plain.sprite_center(pointer), Pos2::new(106.0, 56.0));
        let turned = plain.rotated(90.0);
        assert_eq!(turned.rotation, 90.0);
        // The hot spot (10,10 in the 32 px image) is 6,6 from the centre; a
        // quarter turn clockwise moves the centre so the hot spot stays put.
        let center = turned.sprite_center(pointer);
        assert!((center.x - 94.0).abs() < 1e-4 && (center.y - 56.0).abs() < 1e-4, "{center:?}");
        let offset = turned.base.hotspot() - Vec2::splat(CURSOR_SIZE * 0.5);
        // A quarter turn clockwise: (x, y) -> (-y, x).
        let hot_spot = center + Vec2::new(-offset.y, offset.x);
        assert!((hot_spot.distance(pointer)) < 1e-4, "{hot_spot:?}");
    }

    #[test]
    fn the_hotspot_lands_on_the_pointer() {
        let pointer = Pos2::new(100.0, 50.0);
        let normal = MapCursor::new(Base::Normal, Some(Overlay::Selection)).layout(pointer);
        assert_eq!(normal.hotspot_pos(), pointer);
        assert_eq!(normal.base.min, Pos2::new(97.0, 48.0));
        assert_eq!(
            normal.overlay.unwrap(),
            Rect::from_min_size(Pos2::new(113.0, 64.0), Vec2::splat(16.0))
        );

        let crosshair = MapCursor::new(Base::Crosshair, None).layout(pointer);
        assert_eq!(crosshair.hotspot_pos(), pointer);
        assert_eq!(crosshair.base.min, Pos2::new(90.0, 40.0));
        assert!(crosshair.overlay.is_none());
    }

    #[test]
    fn a_failed_sprite_lookup_reports_no_paint() {
        let ctx = egui::Context::default();
        let painter = ctx.layer_painter(egui::LayerId::background());
        let cursor = MapCursor::new(Base::Normal, Some(Overlay::Selection));
        let pointer = Pos2::new(100.0, 50.0);
        // Forced failure: no base artwork, so nothing was painted.
        assert!(!paint_with_loader(&painter, cursor, pointer, |_| None));
        // The bundled artwork loads in the test tree, so the real path paints.
        assert!(paint(&painter, cursor, pointer));
    }

    #[test]
    fn every_overlay_has_an_asset() {
        for overlay in [
            Overlay::Selection,
            Overlay::SelectNode,
            Overlay::SelectWay,
            Overlay::SelectAdd,
            Overlay::SelectRemove,
            Overlay::SelectNodeAdd,
            Overlay::SelectNodeRemove,
            Overlay::SelectWayAdd,
            Overlay::SelectWayRemove,
            Overlay::JoinNode,
            Overlay::JoinWay,
            Overlay::Move,
            Overlay::Rope,
        ] {
            let shape = crate::svg::load(overlay.asset())
                .unwrap_or_else(|| panic!("missing asset for {overlay:?}"));
            assert!(!shape.is_empty(), "{overlay:?} renders nothing");
        }
        for base in [Base::Normal, Base::Crosshair, Base::Rotate, Base::Scale] {
            let shape = crate::svg::load(base.asset())
                .unwrap_or_else(|| panic!("missing asset for {base:?}"));
            assert!(!shape.is_empty(), "{base:?} renders nothing");
        }
        // The candidate helper is only used to keep the imports honest.
        assert_eq!(SelectCandidate::Node(1).primitive(), PrimitiveRef::Node(1));
    }
}
