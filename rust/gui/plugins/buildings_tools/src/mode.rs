//! The Buildings map mode: a small state machine over pointer events.
//!
//! Rectangle mode has three gestures, matching JOSM's Buildings tools:
//!
//! * drag a wall `A`-`B`, release, then click `C` on the opposite side;
//! * click `A`, click the opposite corner `C` (a diagonal, aligned to a
//!   selected way or to screen axes);
//! * with a configured width: click `A`, move to set direction and length,
//!   click again to place the building.
//!
//! No op is returned before the final click, so a cancelled gesture never
//! leaves a partial edit behind; the host applies the final op list as one
//! undoable command.

use std::collections::BTreeMap;

use crate::geometry::{
    Point, Projection, rectangle_from_corners, rectangle_from_wall, rectangle_from_wall_and_width,
    snap_length,
};
use crate::host::{Host, Level};
use crate::protocol::{Answer, Event, EventKind, Op, PointJson};

/// Setting key: the tag map as a JSON object, e.g. `{"building":"yes"}`.
pub const TAGS: &str = "tags";
/// Setting key: the fixed building width in metres; 0 uses the drag gestures.
pub const WIDTH: &str = "width";
/// Setting key: the wall-length step in metres; 0 disables the snap.
pub const LENGTH_STEP: &str = "length_step";
/// Setting key: select the newly drawn building.
pub const AUTO_SELECT: &str = "auto_select";
/// Setting key: the auto-select replaces the current selection.
pub const AUTO_SELECT_REPLACE: &str = "auto_select_replace";
/// Setting key: the shape; only `rectangle` is implemented in this round.
pub const SHAPE: &str = "shape";

/// The plugin's options, read from the host settings once per event.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub tags: BTreeMap<String, String>,
    pub width: f64,
    pub length_step: f64,
    pub auto_select: bool,
    pub auto_select_replace: bool,
    pub shape: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            tags: BTreeMap::from([("building".to_owned(), "yes".to_owned())]),
            width: 0.0,
            length_step: 0.0,
            auto_select: true,
            auto_select_replace: false,
            shape: "rectangle".to_owned(),
        }
    }
}

impl Settings {
    /// Reads the options, falling back to the JOSM defaults for missing or
    /// malformed values. A bad value is logged, never fatal.
    pub fn load(host: &impl Host) -> Self {
        let mut settings = Self::default();
        if let Some(text) = host.setting(TAGS).filter(|text| !text.trim().is_empty()) {
            match serde_json::from_str::<BTreeMap<String, String>>(&text) {
                Ok(tags) => settings.tags = tags,
                Err(error) => host.log(Level::Warn, &format!("ignoring malformed tags: {error}")),
            }
        }
        settings.width = number(host, WIDTH, settings.width);
        settings.length_step = number(host, LENGTH_STEP, settings.length_step);
        settings.auto_select = boolean(host, AUTO_SELECT, settings.auto_select);
        settings.auto_select_replace =
            boolean(host, AUTO_SELECT_REPLACE, settings.auto_select_replace);
        if let Some(shape) = host.setting(SHAPE).filter(|text| !text.trim().is_empty()) {
            settings.shape = shape.trim().to_ascii_lowercase();
        }
        settings
    }
}

fn number(host: &impl Host, key: &str, default: f64) -> f64 {
    match host.setting(key).filter(|text| !text.trim().is_empty()) {
        Some(text) => match text.trim().parse::<f64>() {
            Ok(value) if value.is_finite() => value,
            _ => {
                host.log(
                    Level::Warn,
                    &format!("ignoring malformed setting {key}={text:?}"),
                );
                default
            }
        },
        None => default,
    }
}

fn boolean(host: &impl Host, key: &str, default: bool) -> bool {
    match host.setting(key).filter(|text| !text.trim().is_empty()) {
        Some(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => true,
            "false" | "0" | "no" | "off" => false,
            _ => {
                host.log(
                    Level::Warn,
                    &format!("ignoring malformed setting {key}={text:?}"),
                );
                default
            }
        },
        None => default,
    }
}

/// Where the half-drawn gesture is.
#[derive(Clone, Debug, Default, PartialEq)]
enum Phase {
    #[default]
    Idle,
    /// Button down at `a`; `drag` is the last dragged point, if any.
    Pressed {
        a: (f64, f64),
        drag: Option<(f64, f64)>,
    },
    /// A wall was dragged; waiting for the opposite-side click.
    Wall { a: (f64, f64), b: (f64, f64) },
    /// Two clicks: waiting for the opposite corner.
    Diagonal { a: (f64, f64) },
    /// Width mode: the first corner is set, the pointer sets the wall.
    Width { a: (f64, f64) },
}

/// The mode's state, kept by the host between events of one active mode.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mode {
    phase: Phase,
}

impl Mode {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears any half-drawn gesture (the host also drops the instance).
    pub fn reset(&mut self) {
        self.phase = Phase::Idle;
    }

    /// Handles one event and returns the answer for the host.
    pub fn handle(&mut self, event: &Event, host: &impl Host) -> Answer {
        // Escape always cancels, even when the configured shape is not
        // available: the user must never be stuck in a half-drawn gesture.
        if matches!(event.kind(), EventKind::Escape | EventKind::DoubleClick) {
            self.reset();
            return Answer::status("Building cancelled");
        }
        let settings = Settings::load(host);
        if settings.shape != "rectangle" {
            return Answer::status(format!(
                "Buildings tools: shape {:?} is not available yet",
                settings.shape
            ));
        }
        let position = event.position();
        match event.kind() {
            EventKind::Escape | EventKind::DoubleClick => Answer::status("Building cancelled"),
            EventKind::Press => self.press(position, &settings, &event.selection_geometry),
            EventKind::Drag => self.drag(position, &settings),
            EventKind::Release => self.release(),
            EventKind::Move => self.move_preview(position, &settings),
            EventKind::Unknown => Answer::consumed(),
        }
    }

    fn press(
        &mut self,
        position: Option<(f64, f64)>,
        settings: &Settings,
        geometry: &crate::protocol::Geometry,
    ) -> Answer {
        let Some(point) = position else {
            return Answer::consumed();
        };
        match self.phase.clone() {
            Phase::Idle => {
                if settings.width != 0.0 {
                    self.phase = Phase::Width { a: point };
                    Answer::status("Move to set the width, click to place the building")
                } else {
                    self.phase = Phase::Pressed {
                        a: point,
                        drag: None,
                    };
                    Answer::status("Drag a wall, then click the opposite side")
                }
            }
            Phase::Pressed { a, drag: Some(b) } => {
                // A press without a release still knows the dragged wall.
                self.phase = Phase::Idle;
                self.build_wall(a, b, point, settings)
            }
            Phase::Pressed { a, drag: None } => {
                // Press twice without moving: treat it as a diagonal.
                self.phase = Phase::Idle;
                self.build_diagonal(a, point, settings, geometry)
            }
            Phase::Wall { a, b } => {
                self.phase = Phase::Idle;
                self.build_wall(a, b, point, settings)
            }
            Phase::Diagonal { a } => {
                self.phase = Phase::Idle;
                self.build_diagonal(a, point, settings, geometry)
            }
            Phase::Width { a } => {
                self.phase = Phase::Idle;
                let projection = Projection::new(a.0, a.1);
                let wall = snap_length(
                    projection.project(a.0, a.1),
                    projection.project(point.0, point.1),
                    settings.length_step,
                );
                self.build_width(a, wall, &projection, settings)
            }
        }
    }

    fn drag(&mut self, position: Option<(f64, f64)>, settings: &Settings) -> Answer {
        let Some(point) = position else {
            return Answer::consumed();
        };
        match &mut self.phase {
            Phase::Pressed { drag, .. } => {
                *drag = Some(point);
                Answer::status("Release to set the wall")
            }
            Phase::Width { a } => {
                let projection = Projection::new(a.0, a.1);
                let wall = snap_length(
                    projection.project(a.0, a.1),
                    projection.project(point.0, point.1),
                    settings.length_step,
                );
                Answer::status(format!(
                    "Width {} m, length {} m, click to place the building",
                    format_length(settings.width.abs()),
                    format_length(wall.length())
                ))
            }
            Phase::Wall { a, b } => {
                let projection = Projection::new(a.0, a.1);
                let depth = projection
                    .project(point.0, point.1)
                    .sub(projection.project(a.0, a.1))
                    .dot(
                        projection
                            .project(b.0, b.1)
                            .sub(projection.project(a.0, a.1))
                            .left_normal()
                            .unwrap_or(Point::new(0.0, 1.0)),
                    )
                    .abs();
                Answer::status(format!(
                    "Click the opposite side (depth {} m)",
                    format_length(depth)
                ))
            }
            _ => Answer::consumed(),
        }
    }

    fn release(&mut self) -> Answer {
        match self.phase.clone() {
            Phase::Pressed { a, drag: Some(b) } => {
                self.phase = Phase::Wall { a, b };
                Answer::status("Click the opposite side")
            }
            Phase::Pressed { a, drag: None } => {
                self.phase = Phase::Diagonal { a };
                Answer::status("Click the opposite corner")
            }
            _ => Answer::consumed(),
        }
    }

    fn move_preview(&mut self, position: Option<(f64, f64)>, settings: &Settings) -> Answer {
        let Some(point) = position else {
            return Answer::consumed();
        };
        match &self.phase {
            Phase::Width { a } => {
                let projection = Projection::new(a.0, a.1);
                let wall = snap_length(
                    projection.project(a.0, a.1),
                    projection.project(point.0, point.1),
                    settings.length_step,
                );
                Answer::status(format!(
                    "Width {} m, length {} m, click to place",
                    format_length(settings.width.abs()),
                    format_length(wall.length())
                ))
            }
            Phase::Wall { a, b } => {
                let projection = Projection::new(a.0, a.1);
                let wall = projection
                    .project(b.0, b.1)
                    .sub(projection.project(a.0, a.1));
                let depth = projection
                    .project(point.0, point.1)
                    .sub(projection.project(a.0, a.1))
                    .dot(wall.left_normal().unwrap_or(Point::new(0.0, 1.0)))
                    .abs();
                Answer::status(format!(
                    "Click the opposite side: {} × {} m",
                    format_length(wall.length()),
                    format_length(depth)
                ))
            }
            _ => Answer::consumed(),
        }
    }

    /// Builds from a dragged wall and an opposite-side click.
    fn build_wall(
        &self,
        a: (f64, f64),
        b: (f64, f64),
        c: (f64, f64),
        settings: &Settings,
    ) -> Answer {
        let projection = Projection::new(a.0, a.1);
        let a = projection.project(a.0, a.1);
        let b = snap_length(a, projection.project(b.0, b.1), settings.length_step);
        let c = projection.project(c.0, c.1);
        match rectangle_from_wall(a, b, c) {
            Some(corners) => {
                let depth = corners[2].sub(corners[1]).length();
                self.finish(corners, b.sub(a).length(), depth, &projection, settings)
            }
            None => Answer::status("The building is too small; start again"),
        }
    }

    /// Builds from two opposite corners, aligned to a selected way or east.
    fn build_diagonal(
        &self,
        a: (f64, f64),
        c: (f64, f64),
        settings: &Settings,
        geometry: &crate::protocol::Geometry,
    ) -> Answer {
        let projection = Projection::new(a.0, a.1);
        let a_local = projection.project(a.0, a.1);
        let c_local = projection.project(c.0, c.1);
        let direction =
            selected_way_direction(&projection, geometry).unwrap_or(Point::new(1.0, 0.0));
        match rectangle_from_corners(a_local, c_local, direction) {
            Some(corners) => {
                let length = corners[1].sub(corners[0]).length();
                let depth = corners[2].sub(corners[1]).length();
                self.finish(corners, length, depth, &projection, settings)
            }
            None => Answer::status("The building is too small; start again"),
        }
    }

    /// Builds from a fixed width: the wall is the traced direction and length.
    fn build_width(
        &self,
        a: (f64, f64),
        wall_end: Point,
        projection: &Projection,
        settings: &Settings,
    ) -> Answer {
        let a_local = projection.project(a.0, a.1);
        match rectangle_from_wall_and_width(a_local, wall_end, settings.width) {
            Some(corners) => self.finish(
                corners,
                wall_end.sub(a_local).length(),
                settings.width.abs(),
                projection,
                settings,
            ),
            None => Answer::status("The building is too small; start again"),
        }
    }

    /// Turns the four corners into one closed `add_way` op plus selection ops.
    fn finish(
        &self,
        corners: [Point; 4],
        length: f64,
        depth: f64,
        projection: &Projection,
        settings: &Settings,
    ) -> Answer {
        if settings.tags.is_empty() {
            return Answer::status(
                "No tags configured; set at least one tag in the plugin settings",
            );
        }
        let mut nodes: Vec<PointJson> = corners
            .iter()
            .map(|corner| {
                let (lat, lon) = projection.unproject(*corner);
                PointJson { lat, lon }
            })
            .collect();
        // A closed ring repeats the first point: the host reuses that node.
        nodes.push(nodes[0]);
        let mut ops = Vec::new();
        if settings.auto_select && settings.auto_select_replace {
            ops.push(Op::ClearSelection);
        }
        ops.push(Op::AddWay {
            nodes,
            tags: settings.tags.clone(),
            select: settings.auto_select,
        });
        Answer::with_ops(
            ops,
            Some(format!(
                "Building added: {} × {} m",
                format_length(length),
                format_length(depth)
            )),
        )
    }
}

/// The direction of the first segment of the first selected way, if any.
///
/// This is the angle snap: with a way selected, a two-click rectangle is
/// aligned to it instead of to screen axes.
fn selected_way_direction(
    projection: &Projection,
    geometry: &crate::protocol::Geometry,
) -> Option<Point> {
    let way = geometry.ways.first()?;
    let first = way.nodes.first()?;
    let second = way.nodes.get(1)?;
    projection
        .project(second.lat, second.lon)
        .sub(projection.project(first.lat, first.lon))
        .normalized()
}

fn format_length(metres: f64) -> String {
    if (metres - metres.round()).abs() < 0.05 {
        format!("{:.0}", metres)
    } else {
        format!("{metres:.1}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{Point, Projection};
    use crate::host::MemoryHost;
    use crate::protocol::{Geometry, NodeGeometry, WayGeometry};

    fn event(kind: &str, position: Option<(f64, f64)>) -> Event {
        Event {
            kind: kind.to_owned(),
            lat: position.map(|p| p.0),
            lon: position.map(|p| p.1),
            selection_geometry: Geometry::default(),
        }
    }

    fn way_geometry(nodes: &[(f64, f64)]) -> Geometry {
        Geometry {
            nodes: Vec::new(),
            ways: vec![WayGeometry {
                id: 2,
                nodes: nodes
                    .iter()
                    .enumerate()
                    .map(|(index, (lat, lon))| NodeGeometry {
                        id: index as i64 + 1,
                        lat: *lat,
                        lon: *lon,
                    })
                    .collect(),
            }],
            truncated: false,
        }
    }

    fn add_way(answer: &Answer) -> (&Vec<PointJson>, &BTreeMap<String, String>, bool) {
        answer
            .ops
            .iter()
            .find_map(|op| match op {
                Op::AddWay {
                    nodes,
                    tags,
                    select,
                } => Some((nodes, tags, *select)),
                Op::ClearSelection => None,
            })
            .expect("an add_way op")
    }

    const A: (f64, f64) = (52.5, 13.4);

    #[test]
    fn dragging_a_wall_then_clicking_the_opposite_side_builds_a_closed_tagged_way() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        assert!(mode.handle(&event("press", Some(A)), &host).ops.is_empty());
        assert!(
            mode.handle(&event("drag", Some((52.5, 13.401))), &host)
                .ops
                .is_empty()
        );
        let released = mode.handle(&event("release", None), &host);
        assert!(released.ops.is_empty());
        assert_eq!(released.status.as_deref(), Some("Click the opposite side"));
        let answer = mode.handle(&event("press", Some((52.5001, 13.4005))), &host);
        let (nodes, tags, select) = add_way(&answer);
        assert_eq!(nodes.len(), 5);
        assert_eq!(nodes[0], nodes[4], "the ring is closed");
        assert_eq!(tags.get("building").map(String::as_str), Some("yes"));
        assert!(select, "auto-select is on by default");
        let status = answer.status.unwrap();
        assert!(status.starts_with("Building added: "), "{status}");
        assert!(status.ends_with(" m"), "{status}");
        // The next press starts a new building, not a continuation.
        let next = mode.handle(&event("press", Some(A)), &host);
        assert!(next.ops.is_empty());
    }

    #[test]
    fn two_clicks_without_a_drag_use_the_diagonal_and_screen_axes() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        mode.handle(&event("press", Some(A)), &host);
        let released = mode.handle(&event("release", None), &host);
        assert_eq!(
            released.status.as_deref(),
            Some("Click the opposite corner")
        );
        let answer = mode.handle(&event("press", Some((52.5002, 13.4005))), &host);
        let (nodes, _, _) = add_way(&answer);
        // Axis-aligned: the first side runs east, the second north.
        assert!((nodes[1].lat - nodes[0].lat).abs() < 1e-12);
        assert!((nodes[2].lon - nodes[1].lon).abs() < 1e-12);
        assert!((nodes[2].lat - nodes[0].lat).abs() > 1e-6);
    }

    #[test]
    fn a_selected_way_snaps_the_two_click_rectangle_to_its_first_segment() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        let geometry = way_geometry(&[(52.5, 13.4), (52.5001, 13.4001)]);
        let mut press = event("press", Some(A));
        press.selection_geometry = geometry.clone();
        mode.handle(&press, &host);
        mode.handle(&event("release", None), &host);
        let mut opposite = event("press", Some((52.5002, 13.4005)));
        opposite.selection_geometry = geometry;
        let answer = mode.handle(&opposite, &host);
        let (nodes, _, _) = add_way(&answer);
        let projection = Projection::new(A.0, A.1);
        let side = projection
            .project(nodes[1].lat, nodes[1].lon)
            .sub(projection.project(nodes[0].lat, nodes[0].lon));
        let direction = projection
            .project(52.5001, 13.4001)
            .sub(projection.project(52.5, 13.4))
            .normalized()
            .unwrap();
        assert!(
            side.normalized().unwrap().dot(direction).abs() > 0.999,
            "the first side follows the way segment"
        );
    }

    #[test]
    fn a_configured_width_traces_direction_and_length_and_a_negative_width_flips() {
        let host = MemoryHost::with(&[(WIDTH, "6")]);
        let mut mode = Mode::new();
        let first = mode.handle(&event("press", Some(A)), &host);
        assert!(first.status.unwrap().contains("width"));
        let moved = mode.handle(&event("move", Some((52.5, 13.401))), &host);
        assert!(moved.status.unwrap().contains("length"));
        let answer = mode.handle(&event("press", Some((52.5, 13.401))), &host);
        let (nodes, _, _) = add_way(&answer);
        let projection = Projection::new(A.0, A.1);
        let a = projection.project(nodes[0].lat, nodes[0].lon);
        let b = projection.project(nodes[1].lat, nodes[1].lon);
        let d = projection.project(nodes[2].lat, nodes[2].lon);
        assert!((b.sub(a).length() - 68.1).abs() < 1.0);
        assert!((d.sub(b).length() - 6.0).abs() < 1e-6);

        let flipped = MemoryHost::with(&[(WIDTH, "-6")]);
        let mut mode = Mode::new();
        mode.handle(&event("press", Some(A)), &flipped);
        let answer = mode.handle(&event("press", Some((52.5, 13.401))), &flipped);
        let (nodes, _, _) = add_way(&answer);
        let b = projection.project(nodes[1].lat, nodes[1].lon);
        let d = projection.project(nodes[2].lat, nodes[2].lon);
        // The wall runs east, so a positive width is north of it.
        assert!((d.sub(b).length() - 6.0).abs() < 1e-6);
        assert!(d.y < b.y, "the negative width is on the other side");
    }

    #[test]
    fn the_length_step_snaps_the_traced_wall() {
        let host = MemoryHost::with(&[(WIDTH, "4"), (LENGTH_STEP, "5")]);
        let projection = Projection::new(A.0, A.1);
        let (lat, lon) = projection.unproject(Point::new(12.3, 0.0));
        let mut mode = Mode::new();
        mode.handle(&event("press", Some(A)), &host);
        let answer = mode.handle(&event("press", Some((lat, lon))), &host);
        let (nodes, _, _) = add_way(&answer);
        let a = projection.project(nodes[0].lat, nodes[0].lon);
        let b = projection.project(nodes[1].lat, nodes[1].lon);
        assert!(
            (b.sub(a).length() - 10.0).abs() < 1e-6,
            "12.3 m snaps to 10 m"
        );
    }

    #[test]
    fn escape_cancels_the_half_drawn_building_and_the_next_press_starts_over() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        mode.handle(&event("press", Some(A)), &host);
        mode.handle(&event("drag", Some((52.5, 13.401))), &host);
        let cancelled = mode.handle(&event("escape", None), &host);
        assert!(cancelled.ops.is_empty());
        assert_eq!(cancelled.status.as_deref(), Some("Building cancelled"));
        assert_eq!(mode.phase, Phase::Idle);
        // The old wall is gone: a click is the first corner again.
        let next = mode.handle(&event("press", Some((52.5001, 13.4005))), &host);
        assert!(next.ops.is_empty());
        assert!(matches!(mode.phase, Phase::Pressed { .. }));
    }

    #[test]
    fn an_unavailable_shape_says_so_but_escape_still_cancels() {
        let host = MemoryHost::with(&[(SHAPE, "circle")]);
        let mut mode = Mode::new();
        let press = mode.handle(&event("press", Some(A)), &host);
        assert!(
            press.status.unwrap().contains("not available yet"),
            "circle mode is item 95"
        );
        let escape = mode.handle(&event("escape", None), &host);
        assert_eq!(escape.status.as_deref(), Some("Building cancelled"));
    }

    #[test]
    fn auto_select_controls_the_select_flag_and_the_replacement() {
        let host = MemoryHost::with(&[(AUTO_SELECT, "false")]);
        let mut mode = Mode::new();
        mode.handle(&event("press", Some(A)), &host);
        mode.handle(&event("drag", Some((52.5, 13.401))), &host);
        mode.handle(&event("release", None), &host);
        let answer = mode.handle(&event("press", Some((52.5001, 13.4005))), &host);
        let (_, _, select) = add_way(&answer);
        assert!(!select);
        assert!(answer.ops.iter().all(|op| matches!(op, Op::AddWay { .. })));

        let replace = MemoryHost::with(&[(AUTO_SELECT_REPLACE, "true")]);
        let mut mode = Mode::new();
        mode.handle(&event("press", Some(A)), &replace);
        mode.handle(&event("drag", Some((52.5, 13.401))), &replace);
        mode.handle(&event("release", None), &replace);
        let answer = mode.handle(&event("press", Some((52.5001, 13.4005))), &replace);
        assert!(matches!(answer.ops[0], Op::ClearSelection));
        assert!(matches!(answer.ops[1], Op::AddWay { select: true, .. }));
    }

    #[test]
    fn tags_come_from_the_settings_and_a_malformed_value_falls_back() {
        let host = MemoryHost::with(&[(TAGS, r#"{"building":"garage","garage":"yes"}"#)]);
        let mut mode = Mode::new();
        mode.handle(&event("press", Some(A)), &host);
        mode.handle(&event("drag", Some((52.5, 13.401))), &host);
        mode.handle(&event("release", None), &host);
        let answer = mode.handle(&event("press", Some((52.5001, 13.4005))), &host);
        let (_, tags, _) = add_way(&answer);
        assert_eq!(tags.get("building").map(String::as_str), Some("garage"));
        assert_eq!(tags.get("garage").map(String::as_str), Some("yes"));

        let bad = MemoryHost::with(&[(TAGS, "not json")]);
        let mut mode = Mode::new();
        mode.handle(&event("press", Some(A)), &bad);
        mode.handle(&event("drag", Some((52.5, 13.401))), &bad);
        mode.handle(&event("release", None), &bad);
        let answer = mode.handle(&event("press", Some((52.5001, 13.4005))), &bad);
        let (_, tags, _) = add_way(&answer);
        assert_eq!(tags.get("building").map(String::as_str), Some("yes"));
        assert!(
            bad.logs
                .borrow()
                .iter()
                .any(|(level, text)| *level == Level::Warn && text.contains("tags"))
        );
    }
}
