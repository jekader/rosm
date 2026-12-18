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
//! The artwork is JOSM's GPL content, bundled at
//! `rust/gui/resources/images/cursor` like the toolbar icons' artwork.

use std::time::{Duration, Instant};

use egui::{Painter, Pos2, Rect, Vec2};

use crate::svg;
use crate::tools::SelectCandidate;

/// JOSM's `ImageSizes.CURSOR` default: the base cursor is 32 logical points at
/// the design baseline. Multiply every metric here by [`ui_scale`] (passed in
/// as `scale`) so the cursor follows the rest of the UI.
///
/// [`ui_scale`]: crate::ui::theme::ui_scale
pub const CURSOR_SIZE: f32 = 32.0;
/// JOSM's modifier SVGs are 16 px icons drawn into the southeast corner of
/// the 32 px base cursor (`ImageOverlay` with its default offsets).
pub const CURSOR_OVERLAY: f32 = 16.0;
/// JOSM's `DEFAULT_HOTSPOT`, relative to the 32 px cursor.
pub const DEFAULT_HOTSPOT: Vec2 = Vec2::new(3.0, 2.0);
/// JOSM's `CROSSHAIR_HOTSPOT`, relative to the 32 px cursor.
pub const CROSSHAIR_HOTSPOT: Vec2 = Vec2::new(10.0, 10.0);

/// The base cursor size at a UI scale.
pub fn cursor_size(scale: f32) -> f32 {
    CURSOR_SIZE * scale
}

/// The modifier overlay size at a UI scale.
pub fn overlay_size(scale: f32) -> f32 {
    CURSOR_OVERLAY * scale
}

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

    /// Where the hot spot sits inside the 32 px image at the design baseline.
    pub fn hotspot(self) -> Vec2 {
        self.hotspot_scaled(1.0)
    }

    /// Where the hot spot sits at a UI scale: the offset scales with the
    /// sprite so the pointer stays on the same feature of the artwork.
    pub fn hotspot_scaled(self, scale: f32) -> Vec2 {
        let hotspot = match self {
            Self::Crosshair => CROSSHAIR_HOTSPOT,
            Self::Normal | Self::Rotate | Self::Scale => DEFAULT_HOTSPOT,
        };
        hotspot * scale
    }

    /// The name used by the cursor debug line.
    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Crosshair => "crosshair",
            Self::Rotate => "rotate",
            Self::Scale => "scale",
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

    /// The name used by the cursor debug line.
    pub fn name(self) -> &'static str {
        match self {
            Self::Selection => "selection",
            Self::SelectNode => "select_node",
            Self::SelectWay => "select_way",
            Self::SelectAdd => "select_add",
            Self::SelectRemove => "select_remove",
            Self::SelectNodeAdd => "select_node_add",
            Self::SelectNodeRemove => "select_node_remove",
            Self::SelectWayAdd => "select_way_add",
            Self::SelectWayRemove => "select_way_remove",
            Self::JoinNode => "joinnode",
            Self::JoinWay => "joinway",
            Self::Move => "move",
            Self::Rope => "rope",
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

    /// The composed sprite name used by the cursor debug line, e.g.
    /// `normal+selection`.
    pub fn label(self) -> String {
        match self.overlay {
            Some(overlay) => format!("{}+{}", self.base.name(), overlay.name()),
            None => self.base.name().to_owned(),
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
    #[cfg(test)]
    pub fn sprite_center(self, pointer: Pos2) -> Pos2 {
        self.sprite_center_scaled(pointer, 1.0)
    }

    /// [`Self::sprite_center`] at a UI scale.
    pub fn sprite_center_scaled(self, pointer: Pos2, scale: f32) -> Pos2 {
        let offset = Vec2::splat(cursor_size(scale) * 0.5) - self.base.hotspot_scaled(scale);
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
    #[cfg(test)]
    pub fn layout(self, pointer: Pos2) -> CursorLayout {
        self.layout_scaled(pointer, 1.0)
    }

    /// [`Self::layout`] at a UI scale: the sprite, the overlay corner and the
    /// hot spot all scale together.
    pub fn layout_scaled(self, pointer: Pos2, scale: f32) -> CursorLayout {
        let hotspot = self.base.hotspot_scaled(scale);
        let origin = pointer - hotspot;
        let base = Rect::from_min_size(origin, Vec2::splat(cursor_size(scale)));
        let overlay = self.overlay.map(|_| {
            Rect::from_min_size(
                origin + Vec2::splat(cursor_size(scale) - overlay_size(scale)),
                Vec2::splat(overlay_size(scale)),
            )
        });
        CursorLayout {
            base,
            overlay,
            hotspot,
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
    #[cfg(test)]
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

/// How the map pointer is drawn: JOSM's painted sprite or the platform icon.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MapCursorMode {
    /// The composed JOSM sprite, with the system pointer hidden while it paints.
    #[default]
    Custom,
    /// The ordinary tool cursor; no sprite is painted and nothing is hidden.
    System,
}

impl MapCursorMode {
    /// The persisted/CLI spelling.
    pub fn key(self) -> &'static str {
        match self {
            Self::Custom => "custom",
            Self::System => "system",
        }
    }

    /// The Preferences label (a translation message id).
    pub fn label(self) -> &'static str {
        match self {
            Self::Custom => "Custom",
            Self::System => "System",
        }
    }

    /// Parses `custom`/`system`, ignoring case and surrounding space.
    pub fn from_key(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "custom" => Some(Self::Custom),
            "system" => Some(Self::System),
            _ => None,
        }
    }

    /// `ROSM_MAP_CURSOR`, when it names a mode; invalid values are ignored so
    /// a typo never changes the cursor by accident.
    pub fn from_env() -> Option<Self> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Option<Self> {
        lookup("ROSM_MAP_CURSOR").and_then(|value| Self::from_key(&value))
    }
}

/// Where the effective map-cursor choice comes from, highest priority first:
/// `--map-cursor`, `ROSM_MAP_CURSOR`, the saved preference, then the default.
///
/// The default is Custom on every platform, XWayland included: the painted
/// sprite is verified there (item 117) and the paint gating is what keeps the
/// pointer visible when an artwork lookup fails.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapCursorSettings {
    /// The persisted Preferences choice; `None` means "use the default".
    pub preference: Option<MapCursorMode>,
    /// `ROSM_MAP_CURSOR` for this run.
    pub env_override: Option<MapCursorMode>,
    /// `--map-cursor` for this run.
    pub cli_override: Option<MapCursorMode>,
    /// Whether the X11 connection is XWayland.
    pub xwayland: bool,
    /// The winit backend this run will use on Unix, for the banner.
    pub backend: UnixBackend,
}

/// Where the effective map-cursor choice came from, highest priority first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapCursorSource {
    /// `--map-cursor`.
    Cli,
    /// `ROSM_MAP_CURSOR`.
    Env,
    /// The saved Preferences choice.
    Preference,
    /// No choice anywhere: the built-in default (Custom).
    Default,
}

impl MapCursorSource {
    /// The spelling used by the startup banner.
    pub fn label(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Env => "env:ROSM_MAP_CURSOR",
            Self::Preference => "preference",
            Self::Default => "default",
        }
    }
}

impl MapCursorSettings {
    /// The mode this run uses.
    pub fn mode(self) -> MapCursorMode {
        self.cli_override
            .or(self.env_override)
            .or(self.preference)
            .unwrap_or(MapCursorMode::Custom)
    }

    /// Which of the four choices decided [`Self::mode`].
    pub fn source(self) -> MapCursorSource {
        if self.cli_override.is_some() {
            MapCursorSource::Cli
        } else if self.env_override.is_some() {
            MapCursorSource::Env
        } else if self.preference.is_some() {
            MapCursorSource::Preference
        } else {
            MapCursorSource::Default
        }
    }

    /// Whether a command-line or environment choice overrides the preference.
    pub fn overridden(self) -> bool {
        self.cli_override.is_some() || self.env_override.is_some()
    }
}

/// `XDG_SESSION_TYPE` for the startup banner, `-` when the session does not
/// name one.
pub fn session_type() -> String {
    std::env::var("XDG_SESSION_TYPE")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "-".to_owned())
}

/// The Unix windowing backend winit picks, reported by the banner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnixBackend {
    Wayland,
    X11,
    /// Neither display variable is set, or this is not a Unix session.
    #[default]
    Unknown,
}

impl UnixBackend {
    /// The banner spelling: `wayland`, `x11` or `-`.
    pub fn key(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
            Self::Unknown => "-",
        }
    }
}

/// The backend winit will use for this process.
///
/// Since eframe is built with both the `wayland` and `x11` features, winit
/// picks Wayland when `WAYLAND_DISPLAY` is set and X11 when only `DISPLAY` is.
/// `WINIT_UNIX_BACKEND=x11|wayland` forces one for a manual comparison.
pub fn unix_backend() -> UnixBackend {
    let wayland = wayland_display();
    unix_backend_from(
        std::env::var("WINIT_UNIX_BACKEND").ok().as_deref(),
        wayland.as_deref(),
        std::env::var("DISPLAY").ok().as_deref(),
    )
}

/// The Wayland display this process can reach: `WAYLAND_DISPLAY`, or the
/// already-open `WAYLAND_SOCKET` descriptor winit also accepts.
fn wayland_display() -> Option<String> {
    for name in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"] {
        if let Ok(value) = std::env::var(name)
            && !value.trim().is_empty()
        {
            return Some(value);
        }
    }
    None
}

/// The pure part of [`unix_backend`], for tests.
pub fn unix_backend_from(
    winit_backend: Option<&str>,
    wayland_display: Option<&str>,
    display: Option<&str>,
) -> UnixBackend {
    let non_empty = |value: Option<&str>| value.is_some_and(|value| !value.trim().is_empty());
    match winit_backend
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) if value.eq_ignore_ascii_case("wayland") => return UnixBackend::Wayland,
        Some(value) if value.eq_ignore_ascii_case("x11") => return UnixBackend::X11,
        _ => {}
    }
    if non_empty(wayland_display) {
        UnixBackend::Wayland
    } else if non_empty(display) {
        UnixBackend::X11
    } else {
        UnixBackend::Unknown
    }
}

/// Whether this process reaches X11 through XWayland: a Wayland session that
/// winit serves through the X11 backend (no `WAYLAND_DISPLAY`, or
/// `WINIT_UNIX_BACKEND=x11`).
pub fn runs_under_xwayland() -> bool {
    let session = std::env::var("XDG_SESSION_TYPE").ok();
    let winit = std::env::var("WINIT_UNIX_BACKEND").ok();
    let wayland = wayland_display();
    let display = std::env::var("DISPLAY").ok();
    is_xwayland(
        session.as_deref(),
        winit.as_deref(),
        wayland.as_deref(),
        display.as_deref(),
    )
}

/// The pure part of [`runs_under_xwayland`], for tests.
pub fn is_xwayland(
    session_type: Option<&str>,
    winit_backend: Option<&str>,
    wayland_display: Option<&str>,
    display: Option<&str>,
) -> bool {
    // The backend is what decides whether XWayland is actually in the path;
    // the session type (or WAYLAND_DISPLAY when it is stripped) says whether
    // the desktop around it is Wayland. There must be an X display to reach.
    let wayland_session = match session_type
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => value.eq_ignore_ascii_case("wayland"),
        None => wayland_display.is_some_and(|value| !value.trim().is_empty()),
    };
    let x11_display = display.is_some_and(|value| !value.trim().is_empty());
    wayland_session
        && x11_display
        && unix_backend_from(winit_backend, wayland_display, display) == UnixBackend::X11
}

/// One frame's map-cursor facts, formatted into the `ROSM_CURSOR_DEBUG` line.
///
/// The line is key=value in a fixed order so two machines can be diffed and
/// the owner's output pasted into a report as-is.
#[derive(Clone, Debug, PartialEq)]
pub struct CursorDebugSnapshot {
    pub session_type: String,
    pub wayland_display: String,
    pub display: String,
    /// The window's inner size in points.
    pub window_size: Vec2,
    /// The platform scale factor, when the backend reports one.
    pub native_scale: Option<f32>,
    pub pixels_per_point: f32,
    /// The real pointer position.
    pub pointer: Option<Pos2>,
    /// The canvas hover position (the forced pointer in a scripted frame).
    pub hover: Option<Pos2>,
    pub map_rect: Rect,
    pub hovered: bool,
    /// The sprite the tool chose, before painting.
    pub sprite: Option<MapCursor>,
    /// Whether the sprite's artwork really reached the painter.
    pub painted: bool,
    /// The icon requested from the platform, `None` when nothing was asked.
    pub icon: Option<egui::CursorIcon>,
    /// Whether the pointer is inside the map rectangle.
    pub over_map: bool,
}

impl CursorDebugSnapshot {
    /// Fills the session fields from the environment, for a live frame.
    pub fn with_session_environment(mut self) -> Self {
        self.session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
        self.wayland_display = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
        self.display = std::env::var("DISPLAY").unwrap_or_default();
        self
    }

    /// The part that decides whether this is a state change. Pointer motion
    /// changes the logged coordinates every frame but is not a state change,
    /// so the two positions contribute only whether they exist.
    fn state_key(&self) -> String {
        let sprite = self
            .sprite
            .map(|sprite| {
                format!(
                    "{:?}+{:?}+{}",
                    sprite.base,
                    sprite.overlay,
                    sprite.rotation.to_bits()
                )
            })
            .unwrap_or_default();
        format!(
            "{}|{}|{}x{}|{:?}|{}|{}|{}|{:?}|{:?}|{}|{}|{}|{:?}|{}",
            self.session_type,
            self.wayland_display,
            self.window_size.x,
            self.window_size.y,
            self.native_scale,
            self.pixels_per_point,
            self.pointer.is_some(),
            self.hover.is_some(),
            self.map_rect.min,
            self.map_rect.max,
            self.hovered,
            sprite,
            self.painted,
            self.icon,
            self.over_map,
        )
    }

    /// The complete line, timestamped at `elapsed` since the debug run began.
    pub fn format(&self, elapsed: Duration) -> String {
        let (sprite, hotspot) = match self.sprite {
            Some(cursor) => (cursor.label(), format_vec(cursor.base.hotspot())),
            None => ("-".to_owned(), "-".to_owned()),
        };
        format!(
            "cursor-debug t={:.3}s session={} wl={} display={} window={:.1}x{:.1} scale={} ppp={:.2} pointer={} hover={} map={} hovered={} over_map={} sprite={} hotspot={} painted={} icon={}",
            elapsed.as_secs_f64(),
            field(&self.session_type),
            field(&self.wayland_display),
            field(&self.display),
            self.window_size.x,
            self.window_size.y,
            self.native_scale
                .map(|scale| format!("{scale:.2}"))
                .unwrap_or_else(|| "-".to_owned()),
            self.pixels_per_point,
            format_pos(self.pointer),
            format_pos(self.hover),
            format_rect(self.map_rect),
            self.hovered,
            self.over_map,
            sprite,
            hotspot,
            self.painted,
            self.icon
                .map(|icon| format!("{icon:?}"))
                .unwrap_or_else(|| "-".to_owned()),
        )
    }
}

/// A value for the debug line, or `-` when the environment has none.
fn field(value: &str) -> &str {
    if value.trim().is_empty() { "-" } else { value }
}

fn format_pos(pos: Option<Pos2>) -> String {
    match pos {
        Some(pos) => format!("({:.1},{:.1})", pos.x, pos.y),
        None => "-".to_owned(),
    }
}

fn format_vec(vec: Vec2) -> String {
    format!("({:.1},{:.1})", vec.x, vec.y)
}

fn format_rect(rect: Rect) -> String {
    format!(
        "({:.1},{:.1})-({:.1},{:.1})",
        rect.min.x, rect.min.y, rect.max.x, rect.max.y
    )
}

/// The throttled `ROSM_CURSOR_DEBUG` writer: one line per second, plus one
/// immediately when the meaningful state changes.
#[derive(Debug, Default)]
pub struct CursorDebug {
    /// `ROSM_CURSOR_DEBUG=1` or `--cursor-debug`.
    pub enabled: bool,
    started: Option<Instant>,
    last: Option<(Instant, String)>,
}

impl CursorDebug {
    /// The line to print for this frame, or `None` when it is throttled.
    pub fn line(&mut self, snapshot: &CursorDebugSnapshot) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let now = Instant::now();
        let started = *self.started.get_or_insert(now);
        let key = snapshot.state_key();
        let last = self.last.as_ref().map(|(at, key)| (*at, key.as_str()));
        if !debug_line_due(last, now, &key) {
            return None;
        }
        self.last = Some((now, key));
        Some(snapshot.format(now.duration_since(started)))
    }
}

/// Whether a line is due: the first one, a changed state, or one second
/// after the previous line.
fn debug_line_due(last: Option<(Instant, &str)>, now: Instant, key: &str) -> bool {
    match last {
        None => true,
        Some((at, previous)) => previous != key || now.duration_since(at) >= Duration::from_secs(1),
    }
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
#[cfg(test)]
pub fn paint(painter: &Painter, cursor: MapCursor, pointer: Pos2) -> bool {
    paint_scaled(painter, cursor, pointer, 1.0)
}

/// [`paint`] at a UI scale, so the sprite, its overlay and its hot spot follow
/// the same factor as the fonts and the rest of the chrome.
pub fn paint_scaled(painter: &Painter, cursor: MapCursor, pointer: Pos2, scale: f32) -> bool {
    paint_with_loader_scaled(painter, cursor, pointer, scale, svg::load)
}

/// [`paint`] with the sprite lookup injectable, so a test can force a failed
/// paint. The overlay is best effort: the base sprite decides the result.
#[cfg(test)]
pub(crate) fn paint_with_loader(
    painter: &Painter,
    cursor: MapCursor,
    pointer: Pos2,
    load: impl Fn(&str) -> Option<std::rc::Rc<svg::IconShape>>,
) -> bool {
    paint_with_loader_scaled(painter, cursor, pointer, 1.0, load)
}

/// [`paint_with_loader`] at a UI scale.
pub(crate) fn paint_with_loader_scaled(
    painter: &Painter,
    cursor: MapCursor,
    pointer: Pos2,
    scale: f32,
    load: impl Fn(&str) -> Option<std::rc::Rc<svg::IconShape>>,
) -> bool {
    let layout = cursor.layout_scaled(pointer, scale);
    let Some(shape) = load(cursor.base.asset()) else {
        return false;
    };
    if cursor.rotation == 0.0 {
        svg::paint(
            painter,
            &shape,
            layout.base.center(),
            cursor_size(scale),
            1.0,
        );
    } else {
        svg::paint_rotated(
            painter,
            &shape,
            cursor.sprite_center_scaled(pointer, scale),
            cursor_size(scale),
            1.0,
            cursor.rotation,
        );
    }
    if let (Some(overlay), Some(rect)) = (cursor.overlay, layout.overlay)
        && let Some(shape) = load(overlay.asset())
    {
        svg::paint(painter, &shape, rect.center(), overlay_size(scale), 1.0);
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
        assert_eq!(draw_cursor(None), MapCursor::new(Base::Crosshair, None));
        assert_eq!(draw_cursor(node()).overlay, Some(Overlay::JoinNode));
        assert_eq!(draw_cursor(way()).overlay, Some(Overlay::JoinWay));
    }

    #[test]
    fn the_cursor_sprite_overlay_and_hotspot_follow_the_ui_scale() {
        let pointer = Pos2::new(100.0, 50.0);
        let cursor = MapCursor::new(Base::Normal, Some(Overlay::Selection));
        let baseline = cursor.layout(pointer);
        let factor = crate::ui::theme::ui_scale(9.0);
        let small = cursor.layout_scaled(pointer, factor);
        assert_eq!(small.hotspot_pos(), pointer);
        assert!((small.base.width() - baseline.base.width() * factor).abs() < 1e-4);
        assert!((small.base.height() - baseline.base.height() * factor).abs() < 1e-4);
        assert!(
            (small.overlay.unwrap().width() - baseline.overlay.unwrap().width() * factor).abs()
                < 1e-4
        );
        assert!((small.hotspot - baseline.hotspot * factor).length() < 1e-4);
        // The rotated centre offset scales too, keeping the hot spot on the
        // pointer.
        let turned = cursor.rotated(90.0);
        let center = turned.sprite_center_scaled(pointer, factor);
        let offset = turned.base.hotspot_scaled(factor) - Vec2::splat(cursor_size(factor) * 0.5);
        let hot_spot = center + Vec2::new(-offset.y, offset.x);
        assert!(hot_spot.distance(pointer) < 1e-4, "{hot_spot:?}");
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
        assert!(
            (center.x - 94.0).abs() < 1e-4 && (center.y - 56.0).abs() < 1e-4,
            "{center:?}"
        );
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
    fn map_cursor_mode_parses_keys_and_env_spelling() {
        assert_eq!(MapCursorMode::default(), MapCursorMode::Custom);
        assert_eq!(
            MapCursorMode::from_key("system"),
            Some(MapCursorMode::System)
        );
        assert_eq!(
            MapCursorMode::from_key(" Custom "),
            Some(MapCursorMode::Custom)
        );
        assert_eq!(MapCursorMode::from_key("bogus"), None);
        assert_eq!(MapCursorMode::System.key(), "system");
        assert_eq!(MapCursorMode::Custom.key(), "custom");
        // The environment lookup reads ROSM_MAP_CURSOR and drops a bad value.
        assert_eq!(
            MapCursorMode::from_lookup(|name| {
                assert_eq!(name, "ROSM_MAP_CURSOR");
                Some("system".to_owned())
            }),
            Some(MapCursorMode::System)
        );
        assert_eq!(
            MapCursorMode::from_lookup(|_| Some("bogus".to_owned())),
            None
        );
        assert_eq!(MapCursorMode::from_lookup(|_| None), None);
    }

    #[test]
    fn env_and_cli_overrides_win_over_the_preference() {
        let mut settings = MapCursorSettings {
            preference: Some(MapCursorMode::Custom),
            ..MapCursorSettings::default()
        };
        assert_eq!(settings.mode(), MapCursorMode::Custom);
        settings.env_override = Some(MapCursorMode::System);
        assert_eq!(settings.mode(), MapCursorMode::System);
        assert!(settings.overridden());
        settings.cli_override = Some(MapCursorMode::Custom);
        assert_eq!(settings.mode(), MapCursorMode::Custom);
        // The preference alone is not an override.
        let preference_only = MapCursorSettings {
            preference: Some(MapCursorMode::System),
            ..MapCursorSettings::default()
        };
        assert!(!preference_only.overridden());
    }

    #[test]
    fn xwayland_uses_the_custom_cursor_like_every_other_session() {
        let xwayland = MapCursorSettings {
            xwayland: true,
            ..MapCursorSettings::default()
        };
        assert_eq!(xwayland.mode(), MapCursorMode::Custom);
        assert_eq!(xwayland.source(), MapCursorSource::Default);
        let x11 = MapCursorSettings::default();
        assert_eq!(x11.mode(), MapCursorMode::Custom);
        // An explicit preference is honored under XWayland too.
        let chosen = MapCursorSettings {
            preference: Some(MapCursorMode::System),
            xwayland: true,
            ..MapCursorSettings::default()
        };
        assert_eq!(chosen.mode(), MapCursorMode::System);
        // And the environment override wins over everything.
        let env = MapCursorSettings {
            preference: Some(MapCursorMode::System),
            env_override: Some(MapCursorMode::Custom),
            xwayland: true,
            ..MapCursorSettings::default()
        };
        assert_eq!(env.mode(), MapCursorMode::Custom);
    }

    #[test]
    fn the_map_cursor_source_names_the_winning_choice() {
        assert_eq!(
            MapCursorSettings::default().source(),
            MapCursorSource::Default
        );
        assert_eq!(
            MapCursorSettings {
                xwayland: true,
                ..MapCursorSettings::default()
            }
            .source(),
            MapCursorSource::Default,
            "XWayland no longer has its own default"
        );
        assert_eq!(
            MapCursorSettings {
                preference: Some(MapCursorMode::System),
                ..MapCursorSettings::default()
            }
            .source(),
            MapCursorSource::Preference
        );
        assert_eq!(
            MapCursorSettings {
                preference: Some(MapCursorMode::System),
                env_override: Some(MapCursorMode::Custom),
                ..MapCursorSettings::default()
            }
            .source(),
            MapCursorSource::Env
        );
        assert_eq!(
            MapCursorSettings {
                cli_override: Some(MapCursorMode::System),
                env_override: Some(MapCursorMode::Custom),
                ..MapCursorSettings::default()
            }
            .source(),
            MapCursorSource::Cli
        );
        // The labels match the banner's documented spellings.
        assert_eq!(MapCursorSource::Env.label(), "env:ROSM_MAP_CURSOR");
        assert_eq!(MapCursorSource::Default.label(), "default");
    }

    #[test]
    fn a_wayland_display_selects_the_native_backend() {
        assert_eq!(
            unix_backend_from(None, Some("wayland-0"), Some(":1")),
            UnixBackend::Wayland,
            "WAYLAND_DISPLAY wins over DISPLAY in winit"
        );
        assert_eq!(unix_backend_from(None, None, Some(":0")), UnixBackend::X11);
        assert_eq!(unix_backend_from(None, None, None), UnixBackend::Unknown);
        assert_eq!(
            unix_backend_from(None, Some("  "), Some(":0")),
            UnixBackend::X11,
            "an empty WAYLAND_DISPLAY is not a Wayland display"
        );
        // WINIT_UNIX_BACKEND forces either backend for a manual comparison.
        assert_eq!(
            unix_backend_from(Some("x11"), Some("wayland-0"), Some(":1")),
            UnixBackend::X11
        );
        assert_eq!(
            unix_backend_from(Some("wayland"), None, Some(":0")),
            UnixBackend::Wayland
        );
        assert_eq!(
            unix_backend_from(Some("bogus"), None, Some(":0")),
            UnixBackend::X11,
            "an unknown override is ignored, like winit does"
        );
        assert_eq!(UnixBackend::Wayland.key(), "wayland");
        assert_eq!(UnixBackend::X11.key(), "x11");
        assert_eq!(UnixBackend::Unknown.key(), "-");
    }

    #[test]
    fn xwayland_is_a_wayland_session_running_the_x11_backend() {
        // Native Wayland: both displays are set but winit uses Wayland.
        assert!(!is_xwayland(
            Some("wayland"),
            None,
            Some("wayland-0"),
            Some(":1")
        ));
        // A Wayland session with only an X display is XWayland.
        assert!(is_xwayland(Some("wayland"), None, None, Some(":1")));
        // Without any Wayland evidence, an X display is a plain X11 session.
        assert!(!is_xwayland(None, None, None, Some(":1")));
        // WINIT_UNIX_BACKEND=x11 on a Wayland desktop is XWayland.
        assert!(is_xwayland(
            Some("wayland"),
            Some("x11"),
            Some("wayland-0"),
            Some(":1")
        ));
        // An X11 session is not XWayland even with a stray Wayland display.
        assert!(!is_xwayland(
            Some("x11"),
            None,
            Some("wayland-0"),
            Some(":0")
        ));
        assert!(!is_xwayland(Some("wayland"), None, Some("wayland-0"), None));
        assert!(!is_xwayland(None, None, None, Some(":0")));
    }

    #[test]
    fn the_debug_line_is_stable_and_copy_pasteable() {
        let snapshot = CursorDebugSnapshot {
            session_type: "wayland".to_owned(),
            wayland_display: "wayland-0".to_owned(),
            display: ":1".to_owned(),
            window_size: Vec2::new(1280.0, 800.0),
            native_scale: Some(1.0),
            pixels_per_point: 1.0,
            pointer: Some(Pos2::new(640.0, 400.0)),
            hover: Some(Pos2::new(640.0, 400.0)),
            map_rect: Rect::from_min_max(Pos2::new(0.0, 30.0), Pos2::new(1280.0, 770.0)),
            hovered: true,
            sprite: Some(MapCursor::new(Base::Normal, Some(Overlay::Selection))),
            painted: true,
            icon: Some(egui::CursorIcon::None),
            over_map: true,
        };
        assert_eq!(
            snapshot.format(Duration::from_millis(1500)),
            "cursor-debug t=1.500s session=wayland wl=wayland-0 display=:1 \
             window=1280.0x800.0 scale=1.00 ppp=1.00 pointer=(640.0,400.0) \
             hover=(640.0,400.0) map=(0.0,30.0)-(1280.0,770.0) hovered=true \
             over_map=true sprite=normal+selection hotspot=(3.0,2.0) painted=true \
             icon=None"
        );
        // A frame with nothing chosen or painted spells every empty field as
        // `-`, so the line always has the same shape.
        let empty = CursorDebugSnapshot {
            session_type: String::new(),
            wayland_display: String::new(),
            display: String::new(),
            window_size: Vec2::new(640.0, 480.0),
            native_scale: None,
            pixels_per_point: 1.25,
            pointer: None,
            hover: None,
            map_rect: Rect::from_min_max(Pos2::ZERO, Pos2::new(640.0, 480.0)),
            hovered: false,
            sprite: None,
            painted: false,
            icon: None,
            over_map: false,
        };
        let line = empty.format(Duration::ZERO);
        assert!(
            line.starts_with("cursor-debug t=0.000s session=- wl=- display=-"),
            "{line}"
        );
        assert!(line.contains("scale=- ppp=1.25"), "{line}");
        assert!(line.contains("pointer=- hover=-"), "{line}");
        assert!(
            line.contains("sprite=- hotspot=- painted=false icon=-"),
            "{line}"
        );
    }

    #[test]
    fn the_debug_line_is_throttled_to_a_second_and_emitted_on_state_change() {
        let now = Instant::now();
        assert!(debug_line_due(None, now, "a"), "the first line is due");
        assert!(
            !debug_line_due(Some((now, "a")), now + Duration::from_millis(500), "a"),
            "the same state within a second is dropped"
        );
        assert!(
            debug_line_due(Some((now, "a")), now + Duration::from_secs(1), "a"),
            "the once-a-second line"
        );
        assert!(
            debug_line_due(Some((now, "a")), now + Duration::from_millis(10), "b"),
            "a state change logs immediately"
        );
    }

    #[test]
    fn the_debug_writer_stays_silent_when_disabled() {
        let snapshot = CursorDebugSnapshot {
            session_type: String::new(),
            wayland_display: String::new(),
            display: String::new(),
            window_size: Vec2::ZERO,
            native_scale: None,
            pixels_per_point: 1.0,
            pointer: None,
            hover: None,
            map_rect: Rect::ZERO,
            hovered: false,
            sprite: None,
            painted: false,
            icon: None,
            over_map: false,
        };
        let mut debug = CursorDebug::default();
        assert!(!debug.enabled);
        assert_eq!(debug.line(&snapshot), None);
        debug.enabled = true;
        assert!(debug.line(&snapshot).is_some());
        assert_eq!(
            debug.line(&snapshot),
            None,
            "the second frame of the same state is throttled"
        );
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
