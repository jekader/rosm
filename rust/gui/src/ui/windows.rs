//! Shared placement, clamping and remembering for the floating windows.
//!
//! Every window is anchored inside the map area (below the menu bar and
//! toolbar, beside the docks), keeps itself inside that area when the user
//! drags or resizes it, scrolls vertically instead of growing past the screen,
//! and remembers its last position and size per window kind in the config.
//!
//! The zoom/F controls and the scale ruler are drawn in [`egui::Order::Foreground`]
//! while windows stay in the default [`egui::Order::Middle`], so the map
//! controls always paint above a window that happens to sit under them.

use std::collections::{BTreeMap, BTreeSet};

use egui::{Id, Pos2, Rect, Vec2};

use crate::app::RosmApp;

/// The remembered outer rectangle of one window kind.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowGeometry {
    pub pos: Pos2,
    pub size: Vec2,
}

impl WindowGeometry {
    /// `kind=x,y,w,h`, the config form.
    pub fn encode(self, kind: &str) -> String {
        format!(
            "{kind}={:.1},{:.1},{:.1},{:.1}",
            self.pos.x, self.pos.y, self.size.x, self.size.y
        )
    }

    /// Parses `kind=x,y,w,h`, rejecting torn or non-finite values.
    pub fn parse(text: &str) -> Option<(String, Self)> {
        let (kind, rest) = text.split_once('=')?;
        let kind = kind.trim();
        if kind.is_empty() {
            return None;
        }
        let mut parts = rest.split(',').map(|part| part.trim().parse::<f32>());
        let x = parts.next()?.ok()?;
        let y = parts.next()?.ok()?;
        let width = parts.next()?.ok()?;
        let height = parts.next()?.ok()?;
        if parts.next().is_some() {
            return None;
        }
        if ![x, y, width, height].iter().all(|value| value.is_finite())
            || width < 80.0
            || height < 40.0
        {
            return None;
        }
        Some((
            kind.to_owned(),
            Self {
                pos: Pos2::new(x, y),
                size: Vec2::new(width, height),
            },
        ))
    }
}

/// Per-window-kind geometry kept across openings and written to the config.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowMemory {
    geometry: BTreeMap<String, WindowGeometry>,
    /// Every kind shown this run, so [`collect`] knows which areas to read.
    shown: BTreeSet<String>,
}

impl WindowMemory {
    pub fn geometry(&self, kind: &str) -> Option<WindowGeometry> {
        self.geometry.get(kind).copied()
    }

    pub fn remember(&mut self, kind: &str, rect: Rect) {
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return;
        }
        self.geometry.insert(
            kind.to_owned(),
            WindowGeometry {
                pos: rect.left_top(),
                size: rect.size(),
            },
        );
    }

    /// Registers a kind shown this frame; [`collect`] then reads its area.
    pub fn register(&mut self, kind: &str) {
        self.shown.insert(kind.to_owned());
    }

    /// The config lines, sorted by kind so the file is stable.
    pub fn encode(&self) -> Vec<String> {
        self.geometry
            .iter()
            .map(|(kind, geometry)| geometry.encode(kind))
            .collect()
    }

    /// Restores config lines, keeping the last value for a repeated kind.
    pub fn restore(&mut self, entries: &[String]) {
        for entry in entries {
            if let Some((kind, geometry)) = WindowGeometry::parse(entry) {
                self.geometry.insert(kind, geometry);
            }
        }
    }
}

/// The id of a window kind, shared by the window itself and [`collect`].
fn window_id(kind: &str) -> Id {
    Id::unique(("floating-window", kind))
}

/// The rectangle windows may use: the map area of the last frame, shrunk a
/// little, or the whole content rectangle in a context with no map canvas.
pub fn window_area(app: &RosmApp, ctx: &egui::Context) -> Rect {
    let rect = app.last_map_rect.unwrap_or_else(|| ctx.content_rect());
    let area = rect.shrink(8.0);
    if area.width().max(area.height()) < 80.0 {
        rect
    } else {
        area
    }
}

/// A stable small offset per kind, so unrelated windows do not open exactly on
/// top of each other.
fn cascade(kind: &str) -> Vec2 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in kind.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let slot = (hash % 6) as f32;
    Vec2::new((slot % 3.0) * 18.0, (slot / 3.0).floor() * 16.0)
}

/// Where a kind of window prefers to open the first time.
/// Fits a preferred window size into the available area.
///
/// The minimum is lowered when the area itself is smaller than a window's
/// minimum (a tiny window with a wrapped status bar): a plain
/// `clamp(60.0, area.height())` would panic on an inverted range.
fn fit_window_size(size: Vec2, area: Rect) -> Vec2 {
    let width = area.width().max(1.0);
    let height = area.height().max(1.0);
    Vec2::new(
        size.x.clamp(160.0_f32.min(width), width),
        size.y.clamp(60.0_f32.min(height), height),
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Placement {
    /// Below the toolbar, cascaded per kind.
    #[default]
    Cascade,
    /// The bottom-left corner of the map area, clear of the zoom controls and
    /// the scale ruler in the bottom-right.
    BottomLeft,
}

/// The top-left corner a new window gets: just below the toolbar inside the map
/// area, cascaded per kind and kept fully inside `area`.
#[cfg(test)]
fn default_pos(kind: &str, area: Rect, size: Vec2, placement: Placement) -> Pos2 {
    default_geometry(kind, area, size, placement).0
}

/// [`default_pos`] plus the size after avoiding the map controls: a window too
/// large to move above or left of them is shortened instead, so the zoom/F
/// buttons never cover it on a small screen.
#[cfg(test)]
fn default_geometry(kind: &str, area: Rect, size: Vec2, placement: Placement) -> (Pos2, Vec2) {
    default_geometry_scaled(kind, area, size, placement, 1.0)
}

/// [`default_geometry`] at a UI scale: the toolbar offset, the cascade and the
/// reserved map-control corner all follow the same factor.
fn default_geometry_scaled(
    kind: &str,
    area: Rect,
    size: Vec2,
    placement: Placement,
    scale: f32,
) -> (Pos2, Vec2) {
    let size = Vec2::new(size.x.min(area.width()), size.y.min(area.height()));
    let desired = match placement {
        Placement::Cascade => {
            area.left_top() + Vec2::new(12.0, 10.0) * scale + cascade(kind) * scale
        }
        Placement::BottomLeft => {
            area.left_bottom() + Vec2::new(12.0 * scale, -12.0 * scale - size.y)
        }
    };
    let pos = Pos2::new(
        desired.x.min(area.right() - size.x).max(area.left()),
        desired.y.min(area.bottom() - size.y).max(area.top()),
    );
    avoid_map_controls(area, size, pos, scale)
}

/// Moves a window that would open under the zoom controls or the scale ruler:
/// above them first, then left of them, and finally shortens it when it is too
/// large for either (a window covering the whole map area).
fn avoid_map_controls(area: Rect, mut size: Vec2, mut pos: Pos2, scale: f32) -> (Pos2, Vec2) {
    let reserved = crate::ui::canvas::overlay_reserved_rect_scaled(area, scale);
    let gap = 8.0 * scale;
    if !Rect::from_min_size(pos, size).intersects(reserved) {
        return (pos, size);
    }
    let above = reserved.top() - gap - size.y;
    if above >= area.top() {
        pos.y = above;
    } else if reserved.left() - gap - size.x >= area.left() {
        pos.x = reserved.left() - gap - size.x;
    } else {
        let height = reserved.top() - gap - pos.y;
        if height >= 120.0 * scale {
            size.y = height;
        }
    }
    (pos, size)
}

/// One floating window with the shared chrome: anchored in the map area,
/// clamped to it, vertically scrollable and remembered per kind.
pub fn window<'a>(
    app: &mut RosmApp,
    ctx: &egui::Context,
    kind: &str,
    title: impl egui::IntoAtoms<'a>,
    preferred_size: Vec2,
) -> egui::Window<'a> {
    window_with_placement(app, ctx, kind, title, preferred_size, Placement::Cascade)
}

/// [`window`] with an explicit first-open placement.
pub fn window_with_placement<'a>(
    app: &mut RosmApp,
    ctx: &egui::Context,
    kind: &str,
    title: impl egui::IntoAtoms<'a>,
    preferred_size: Vec2,
    placement: Placement,
) -> egui::Window<'a> {
    app.windows.register(kind);
    let area = window_area(app, ctx);
    let remembered = app.windows.geometry(kind);
    let scale = app.shell.chrome_scale();
    let (pos, size) = match remembered {
        Some(geometry) => (geometry.pos, fit_window_size(geometry.size, area)),
        None => default_geometry_scaled(
            kind,
            area,
            fit_window_size(preferred_size, area),
            placement,
            scale,
        ),
    };
    egui::Window::new(title)
        .id(window_id(kind))
        .collapsible(false)
        .fade_in(false)
        .resizable(true)
        .default_pos(pos)
        .default_size(size)
        .max_width(area.width())
        .max_height(area.height())
        .constrain_to(area)
        .scroll([true, false])
}

/// Stores the final rectangle of every window shown this run. Call it after all
/// windows have been drawn (at the end of the frame).
pub fn collect(app: &mut RosmApp, ctx: &egui::Context) {
    let mut memory = std::mem::take(&mut app.windows);
    let kinds: Vec<String> = memory.shown.iter().cloned().collect();
    for kind in kinds {
        if let Some(rect) = ctx.memory(|store| store.area_rect(window_id(&kind))) {
            memory.remember(&kind, rect);
        }
    }
    app.windows = memory;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Rect {
        Rect::from_min_size(Pos2::new(40.0, 60.0), Vec2::new(600.0, 400.0))
    }

    #[test]
    fn geometry_round_trips_through_its_config_line() {
        let geometry = WindowGeometry {
            pos: Pos2::new(12.0, 34.0),
            size: Vec2::new(420.0, 320.0),
        };
        let line = geometry.encode("layer_info");
        assert_eq!(line, "layer_info=12.0,34.0,420.0,320.0");
        let (kind, parsed) = WindowGeometry::parse(&line).unwrap();
        assert_eq!(kind, "layer_info");
        assert_eq!(parsed, geometry);
        assert!(WindowGeometry::parse("broken").is_none());
        assert!(WindowGeometry::parse("kind=1,2").is_none());
        assert!(WindowGeometry::parse("kind=1,2,3,4,5").is_none());
        assert!(WindowGeometry::parse("kind=NaN,2,300,200").is_none());
        assert!(WindowGeometry::parse("kind=1,2,1,1").is_none());
        assert!(WindowGeometry::parse("=1,2,300,200").is_none());
    }

    #[test]
    fn memory_keeps_the_last_geometry_per_kind() {
        let mut memory = WindowMemory::default();
        memory.remember(
            "a",
            Rect::from_min_size(Pos2::new(1.0, 2.0), Vec2::new(300.0, 200.0)),
        );
        memory.remember(
            "b",
            Rect::from_min_size(Pos2::new(5.0, 6.0), Vec2::new(320.0, 210.0)),
        );
        memory.remember(
            "a",
            Rect::from_min_size(Pos2::new(3.0, 4.0), Vec2::new(340.0, 220.0)),
        );
        assert_eq!(memory.geometry("a").unwrap().pos, Pos2::new(3.0, 4.0));
        let lines = memory.encode();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("a="), "{lines:?}");
        let mut restored = WindowMemory::default();
        restored.restore(&lines);
        assert_eq!(
            restored,
            WindowMemory {
                shown: BTreeSet::new(),
                ..memory
            }
        );
    }

    #[test]
    fn new_windows_open_inside_the_map_area_below_its_top() {
        let area = area();
        let size = Vec2::new(420.0, 320.0);
        for kind in ["layer_info", "gpx_profile_0", "note_detail", "merge_gpx"] {
            let pos = default_pos(kind, area, size, Placement::Cascade);
            assert!(pos.x >= area.left(), "{kind}: {pos:?}");
            assert!(pos.y >= area.top() + 10.0, "{kind}: {pos:?}");
            assert!(pos.x + size.x <= area.right(), "{kind}: {pos:?}");
            assert!(pos.y + size.y <= area.bottom(), "{kind}: {pos:?}");
        }
        // The cascade separates kinds rather than stacking them exactly.
        assert_ne!(
            default_pos("a", area, size, Placement::Cascade),
            default_pos("b", area, size, Placement::Cascade)
        );
        // A tiny area still keeps the window's top-left inside.
        let tiny = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(200.0, 100.0));
        let pos = default_pos("layer_info", tiny, size, Placement::Cascade);
        assert!(tiny.contains(pos), "{pos:?}");
        // A window fits an area even when it is smaller than the minimum
        // size, instead of panicking on an inverted clamp range.
        let too_small = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(120.0, 50.0));
        assert_eq!(
            fit_window_size(Vec2::new(420.0, 320.0), too_small),
            Vec2::new(120.0, 50.0)
        );
        let roomy = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0));
        assert_eq!(
            fit_window_size(Vec2::new(420.0, 320.0), roomy),
            Vec2::new(420.0, 320.0)
        );
        assert_eq!(
            fit_window_size(Vec2::new(100.0, 20.0), roomy),
            Vec2::new(160.0, 60.0)
        );
    }

    #[test]
    fn bottom_left_windows_stay_clear_of_the_controls_corner() {
        let area = area();
        let size = Vec2::new(560.0, 230.0);
        let pos = default_pos("gpx_profile_0", area, size, Placement::BottomLeft);
        assert_eq!(pos.x, area.left() + 12.0);
        // A profile wide enough to reach the controls moves up above them.
        assert!(pos.y + size.y <= area.bottom() - 12.0);
        // The zoom controls and scale ruler live in the bottom-right corner.
        let controls = crate::ui::canvas::overlay_reserved_rect(area);
        let profile = Rect::from_min_size(pos, size);
        assert!(!profile.intersects(controls), "{profile:?} vs {controls:?}");
        assert!(area.contains_rect(profile), "{profile:?} not in {area:?}");
    }

    #[test]
    fn a_window_too_large_to_move_is_shortened_above_the_controls() {
        // The map area of a 1024x700 window: the help window wants to be big.
        let area = Rect::from_min_size(Pos2::new(40.0, 145.0), Vec2::new(684.0, 515.0));
        let size = fit_window_size(Vec2::new(900.0, 640.0), area);
        let (pos, size) = default_geometry("help", area, size, Placement::Cascade);
        let window = Rect::from_min_size(pos, size);
        let controls = crate::ui::canvas::overlay_reserved_rect(area);
        assert!(!window.intersects(controls), "{window:?} vs {controls:?}");
        assert!(area.contains_rect(window), "{window:?} not in {area:?}");
        // A roomy area keeps the preferred size.
        let roomy = Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 900.0));
        let (_, size) =
            default_geometry("help", roomy, Vec2::new(900.0, 640.0), Placement::Cascade);
        assert_eq!(size, Vec2::new(900.0, 640.0));
    }

    #[test]
    fn the_window_area_falls_back_to_the_content_rect() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        let ctx = egui::Context::default();
        app.last_map_rect = Some(Rect::from_min_size(
            Pos2::new(40.0, 60.0),
            Vec2::new(600.0, 400.0),
        ));
        assert_eq!(window_area(&app, &ctx), area().shrink(8.0));
        app.last_map_rect = None;
        let rect = window_area(&app, &ctx);
        assert!(rect.width() > 0.0 && rect.height() > 0.0);
    }
}
