//! The Buildings map mode: the three-click rectangle state machine.
//!
//! Like JOSM's Buildings tools and the Add tool:
//!
//! 1. the first click sets a corner, snapped to an existing node, to a node
//!    inserted into a way, or to a new node in empty space;
//! 2. moving stretches the first wall (preview plus its length in the status
//!    hint) and the second click sets its end;
//! 3. moving stretches the rectangle perpendicular to that wall on the
//!    pointer's side, and the third click applies the building.
//!
//! A short press-drag-release still sets corner and wall end at once. No op is
//! returned before the last click, so a cancelled gesture never leaves a
//! partial edit behind; the host applies the final op list - the inserted
//! corner nodes and the closed ring - as one undoable command.

use std::collections::BTreeMap;

use crate::geometry::{
    MIN_SIDE, Point, Projection, snap_length,
};
use crate::host::{Host, Level};
use crate::protocol::{
    Answer, Event, EventKind, Geometry, Hover, Op, PointJson, Preview, WayNode,
};

/// Setting key: the tag map as a JSON object, e.g. `{"building":"yes"}`.
pub const TAGS: &str = "tags";
/// Setting key: the fixed building width in metres; 0 uses the pointer depth.
pub const WIDTH: &str = "width";
/// Setting key: the wall-length step in metres; 0 disables the snap.
pub const LENGTH_STEP: &str = "length_step";
/// Setting key: select the newly drawn building.
pub const AUTO_SELECT: &str = "auto_select";
/// Setting key: the auto-select replaces the current selection.
pub const AUTO_SELECT_REPLACE: &str = "auto_select_replace";
/// Setting key: the shape; only `rectangle` is implemented in this round.
pub const SHAPE: &str = "shape";

/// How far the pointer must move between press and release to count as a drag
/// rather than a click, in screen points.
const DRAG_THRESHOLD: f32 = 4.0;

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

/// One corner of the building, with the identity the final `add_way` uses.
#[derive(Clone, Debug, PartialEq)]
enum Corner {
    /// An existing node the click reused, with the position the host
    /// reported for it.
    Node { id: i64, lat: f64, lon: f64 },
    /// A node to insert into a way; the id only exists after the host runs
    /// the `insert_node` op of the final answer, so it is referenced by name.
    Insert {
        way: i64,
        lat: f64,
        lon: f64,
        name: String,
    },
    /// A new point in empty space.
    Point { lat: f64, lon: f64 },
}

impl Corner {
    fn position(&self) -> (f64, f64) {
        match self {
            Self::Node { lat, lon, .. }
            | Self::Insert { lat, lon, .. }
            | Self::Point { lat, lon } => (*lat, *lon),
        }
    }

    fn way_node(&self) -> WayNode {
        match self {
            Self::Node { id, .. } => WayNode::Id(*id),
            Self::Insert { name, .. } => WayNode::Ref {
                reference: name.clone(),
            },
            Self::Point { lat, lon } => WayNode::Point(PointJson {
                lat: *lat,
                lon: *lon,
            }),
        }
    }

    fn insert_op(&self) -> Option<Op> {
        match self {
            Self::Insert {
                way,
                lat,
                lon,
                name,
            } => Some(Op::InsertNode {
                way: *way,
                lat: *lat,
                lon: *lon,
                as_ref: Some(name.clone()),
            }),
            _ => None,
        }
    }
}

/// Where the gesture is.
#[derive(Clone, Debug, Default, PartialEq)]
enum Phase {
    #[default]
    Idle,
    /// The first corner is set; the pointer stretches the wall.
    Wall {
        corner: Corner,
        /// Screen position of the press that started the wall, so a release
        /// without movement stays a click instead of finishing the wall.
        press_screen: [f32; 2],
    },
    /// The wall is set; the pointer stretches the depth.
    Depth { corner: Corner, wall_end: Corner },
}

/// The mode's state, kept by the host between events of one active mode.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mode {
    phase: Phase,
    /// Last pointer position, so a release without one still draws the preview.
    last_pointer: Option<(f64, f64)>,
    /// How many refs this gesture has named (`p1`, `p2`, ...).
    next_ref: u32,
}

impl Mode {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears any half-drawn gesture (the host also drops the instance).
    pub fn reset(&mut self) {
        self.phase = Phase::Idle;
        self.last_pointer = None;
        self.next_ref = 0;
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
        if let Some(position) = event.position() {
            self.last_pointer = Some(position);
        }
        let answer = match event.kind() {
            EventKind::Press => self.press(event, &settings),
            EventKind::Drag => self.move_event(event, &settings),
            EventKind::Release => self.release(event, &settings),
            EventKind::Move => self.move_event(event, &settings),
            EventKind::Escape | EventKind::DoubleClick => unreachable!("handled above"),
            EventKind::Unknown => Answer::consumed(),
        };
        // A preview is paint-only state: keep the current one on screen for
        // events that do not produce a new drawing (a release, a click that
        // only changed the stage) instead of flickering it off.
        let mut answer = answer;
        if answer.preview.is_none() && !matches!(self.phase, Phase::Idle) {
            answer.preview = self.preview(&settings, &event.selection_geometry);
        }
        answer
    }

    fn press(&mut self, event: &Event, settings: &Settings) -> Answer {
        match self.phase.clone() {
            Phase::Idle => {
                let Some(corner) = self.corner_at(event) else {
                    return Answer::consumed();
                };
                self.phase = Phase::Wall {
                    corner,
                    press_screen: event.screen,
                };
                Answer::status("Click to set the second corner")
            }
            Phase::Wall { corner, .. } => {
                let Some(wall_end) = self.wall_end(event, &corner, settings) else {
                    return Answer::consumed();
                };
                self.phase = Phase::Depth { corner, wall_end };
                Answer::status("Move to set the depth, click to place")
            }
            Phase::Depth { corner, wall_end } => {
                self.build(event.position(), &corner, &wall_end, settings)
            }
        }
    }

    fn release(&mut self, event: &Event, settings: &Settings) -> Answer {
        let Phase::Wall {
            corner,
            press_screen,
        } = self.phase.clone()
        else {
            return Answer::consumed();
        };
        let moved = ((event.screen[0] - press_screen[0]).powi(2)
            + (event.screen[1] - press_screen[1]).powi(2))
        .sqrt();
        if moved < DRAG_THRESHOLD {
            // A click, not a drag: the wall is still waiting for its end.
            return Answer::status("Click to set the second corner");
        }
        let Some(wall_end) = self.wall_end(event, &corner, settings) else {
            return Answer::consumed();
        };
        self.phase = Phase::Depth { corner, wall_end };
        Answer::status("Move to set the depth, click to place")
    }

    fn move_event(&mut self, event: &Event, settings: &Settings) -> Answer {
        match &self.phase {
            Phase::Idle => Answer::consumed(),
            Phase::Wall { corner, .. } => {
                let (length, _) = self.wall(corner, settings, &event.selection_geometry);
                Answer::status_with_preview(
                    format!("Wall {} m - click to set", format_length(length)),
                    self.preview(settings, &event.selection_geometry),
                )
            }
            Phase::Depth { corner, wall_end } => {
                let depth = self
                    .depth_signed(corner, wall_end, settings)
                    .map(|(_, wall, depth)| (wall.length(), depth.abs()))
                    .unwrap_or((0.0, 0.0));
                Answer::status_with_preview(
                    format!(
                        "{} x {} m - click to place",
                        format_length(depth.0),
                        format_length(depth.1)
                    ),
                    self.preview(settings, &event.selection_geometry),
                )
            }
        }
    }

    /// The corner a click sets, snapped the way the Add tool snaps: an
    /// existing node wins, a way gets a node inserted at the click, and empty
    /// space makes a new point.
    fn corner_at(&mut self, event: &Event) -> Option<Corner> {
        match event.hover {
            Some(Hover::Node { id, lat, lon }) => Some(Corner::Node { id, lat, lon }),
            Some(Hover::Way { id, lat, lon, .. }) => {
                self.next_ref += 1;
                Some(Corner::Insert {
                    way: id,
                    lat,
                    lon,
                    name: format!("p{}", self.next_ref),
                })
            }
            None => event.position().map(|(lat, lon)| Corner::Point { lat, lon }),
        }
    }

    /// The wall end for a pointer event: the hovered corner as-is, or a point
    /// snapped to the selected way's direction and then to the length step.
    fn wall_end(&mut self, event: &Event, corner: &Corner, settings: &Settings) -> Option<Corner> {
        let end = self.corner_at(event)?;
        let Corner::Point { lat, lon } = end else {
            return Some(end);
        };
        let (a_lat, a_lon) = corner.position();
        let projection = Projection::new(a_lat, a_lon);
        let a = projection.project(a_lat, a_lon);
        let mut p = projection.project(lat, lon);
        if let Some(direction) = selected_way_direction(&projection, &event.selection_geometry) {
            let along = p.sub(a).dot(direction);
            p = a.add(
                direction.scale(if along.abs() < MIN_SIDE {
                    MIN_SIDE
                } else {
                    along
                }),
            );
        }
        p = snap_length(a, p, settings.length_step);
        let (lat, lon) = projection.unproject(p);
        Some(Corner::Point { lat, lon })
    }

    /// The stretched wall for a corner and the last pointer position.
    fn wall(
        &self,
        corner: &Corner,
        settings: &Settings,
        geometry: &Geometry,
    ) -> (f64, Option<(Point, Point, Projection)>) {
        let Some(pointer) = self.last_pointer else {
            return (0.0, None);
        };
        let (a_lat, a_lon) = corner.position();
        let projection = Projection::new(a_lat, a_lon);
        let a = projection.project(a_lat, a_lon);
        let mut b = projection.project(pointer.0, pointer.1);
        if let Some(direction) = selected_way_direction(&projection, geometry) {
            let along = b.sub(a).dot(direction);
            b = a.add(
                direction.scale(if along.abs() < MIN_SIDE {
                    MIN_SIDE
                } else {
                    along
                }),
            );
        }
        b = snap_length(a, b, settings.length_step);
        (b.sub(a).length(), Some((a, b, projection)))
    }

    /// The rectangle's signed depth for the last pointer position.
    ///
    /// Without a fixed width this is the pointer's perpendicular distance to
    /// the wall line, on its side. With one, the magnitude is the configured
    /// width, the pointer only chooses the side, and a negative width flips it.
    fn depth_signed(
        &self,
        corner: &Corner,
        wall_end: &Corner,
        settings: &Settings,
    ) -> Option<(Projection, Point, f64)> {
        let pointer = self.last_pointer?;
        let (a_lat, a_lon) = corner.position();
        let projection = Projection::new(a_lat, a_lon);
        let a = projection.project(a_lat, a_lon);
        let (b_lat, b_lon) = wall_end.position();
        let b = projection.project(b_lat, b_lon);
        let wall = b.sub(a);
        let normal = wall.left_normal()?;
        let side = projection
            .project(pointer.0, pointer.1)
            .sub(a)
            .dot(normal);
        let depth = if settings.width != 0.0 {
            let side_sign = if side < 0.0 { -1.0 } else { 1.0 };
            settings.width.abs() * side_sign * settings.width.signum()
        } else {
            side
        };
        Some((projection, wall, depth))
    }

    /// The temporary overlay for the current stage.
    fn preview(&self, settings: &Settings, geometry: &Geometry) -> Option<Preview> {
        match &self.phase {
            Phase::Idle => None,
            Phase::Wall { corner, .. } => {
                let (_, wall) = self.wall(corner, settings, geometry);
                let (a, b, projection) = wall?;
                let start = projection.unproject(a);
                let end = projection.unproject(b);
                Some(Preview {
                    polylines: vec![vec![[start.0, start.1], [end.0, end.1]]],
                    nodes: vec![[start.0, start.1], [end.0, end.1]],
                    circle: None,
                })
            }
            Phase::Depth { corner, wall_end } => {
                let (projection, wall, depth) = self.depth_signed(corner, wall_end, settings)?;
                let a = projection.project(corner.position().0, corner.position().1);
                let b = a.add(wall);
                if depth.abs() < MIN_SIDE {
                    let start = projection.unproject(a);
                    let end = projection.unproject(b);
                    return Some(Preview {
                        polylines: vec![vec![[start.0, start.1], [end.0, end.1]]],
                        nodes: vec![[start.0, start.1], [end.0, end.1]],
                        circle: None,
                    });
                }
                let offset = wall.left_normal()?.scale(depth);
                let corners = [a, b, b.add(offset), a.add(offset)];
                let ring: Vec<[f64; 2]> = corners
                    .iter()
                    .chain(std::iter::once(&corners[0]))
                    .map(|point| {
                        let (lat, lon) = projection.unproject(*point);
                        [lat, lon]
                    })
                    .collect();
                Some(Preview {
                    polylines: vec![ring.clone()],
                    nodes: ring[..4].to_vec(),
                    circle: None,
                })
            }
        }
    }

    /// Applies the building: the pending `insert_node` corners, then one
    /// closed tagged `add_way`, all in the host's single undoable command.
    fn build(
        &mut self,
        pointer: Option<(f64, f64)>,
        corner: &Corner,
        wall_end: &Corner,
        settings: &Settings,
    ) -> Answer {
        if pointer.is_some() {
            self.last_pointer = pointer;
        }
        let Some((projection, wall, depth)) = self.depth_signed(corner, wall_end, settings) else {
            return Answer::status("The building is too small; start again");
        };
        if wall.length() < MIN_SIDE || depth.abs() < MIN_SIDE {
            return Answer::status("The building is too small; move further from the wall");
        }
        if settings.tags.is_empty() {
            return Answer::status(
                "No tags configured; set at least one tag in the plugin settings",
            );
        }
        let a = projection.project(corner.position().0, corner.position().1);
        let b = a.add(wall);
        let offset = wall.left_normal().map(|normal| normal.scale(depth));
        let Some(offset) = offset else {
            return Answer::status("The building is too small; start again");
        };
        let corners = [a, b, b.add(offset), a.add(offset)];
        let mut ops = Vec::new();
        for entry in [corner, wall_end] {
            if let Some(op) = entry.insert_op() {
                ops.push(op);
            }
        }
        if settings.auto_select && settings.auto_select_replace {
            ops.push(Op::ClearSelection);
        }
        let mut nodes = vec![corner.way_node(), wall_end.way_node()];
        for point in &corners[2..] {
            let (lat, lon) = projection.unproject(*point);
            nodes.push(WayNode::Point(PointJson { lat, lon }));
        }
        nodes.push(corner.way_node());
        ops.push(Op::AddWay {
            nodes,
            tags: settings.tags.clone(),
            select: settings.auto_select,
        });
        let length = wall.length();
        let depth = depth.abs();
        self.reset();
        Answer::with_ops(
            ops,
            Some(format!(
                "Building added: {} x {} m",
                format_length(length),
                format_length(depth)
            )),
            None,
        )
    }
}

/// The direction of the first segment of the first selected way, if any.
///
/// This is the angle snap: with a way selected, the wall follows it instead of
/// the pointer's exact direction.
fn selected_way_direction(projection: &Projection, geometry: &Geometry) -> Option<Point> {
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
    use crate::host::MemoryHost;
    use crate::protocol::{NodeGeometry, WayGeometry};

    fn event(kind: &str, position: Option<(f64, f64)>) -> Event {
        Event {
            kind: kind.to_owned(),
            lat: position.map(|p| p.0),
            lon: position.map(|p| p.1),
            ..Event::default()
        }
    }

    fn event_at(kind: &str, position: (f64, f64), screen: [f32; 2]) -> Event {
        Event {
            screen,
            ..event(kind, Some(position))
        }
    }

    fn hover_event(kind: &str, hover: Hover, screen: [f32; 2]) -> Event {
        Event {
            screen,
            hover: Some(hover),
            ..event(kind, Some(hover.position()))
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

    fn add_way(answer: &Answer) -> (&Vec<WayNode>, &BTreeMap<String, String>, bool) {
        answer
            .ops
            .iter()
            .find_map(|op| match op {
                Op::AddWay {
                    nodes,
                    tags,
                    select,
                } => Some((nodes, tags, *select)),
                _ => None,
            })
            .expect("an add_way op")
    }

    fn point_of(node: &WayNode) -> (f64, f64) {
        match node {
            WayNode::Point(point) => (point.lat, point.lon),
            WayNode::Id(id) => panic!("expected a point, got node {id}"),
            WayNode::Ref { reference } => panic!("expected a point, got ref {reference}"),
        }
    }

    fn insert_op(answer: &Answer) -> Option<(&i64, &str)> {
        answer.ops.iter().find_map(|op| match op {
            Op::InsertNode { way, as_ref, .. } => Some((way, as_ref.as_deref().unwrap_or(""))),
            _ => None,
        })
    }

    const A: (f64, f64) = (52.5, 13.4);
    /// About 8 m east of A.
    const B: (f64, f64) = (52.5, 13.4001);
    /// About 4 m north of the A-B wall.
    const C: (f64, f64) = (52.50004, 13.40005);

    #[test]
    fn three_clicks_make_one_closed_add_way_with_the_four_corners() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        assert!(mode.handle(&event_at("press", A, [10.0, 10.0]), &host).ops.is_empty());
        let dragged = mode.handle(&event_at("move", B, [30.0, 10.0]), &host);
        assert!(dragged.preview.is_some());
        let wall = mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        assert!(wall.ops.is_empty());
        let depth = mode.handle(&event_at("move", C, [30.0, 20.0]), &host);
        let preview = depth.preview.expect("a rectangle preview");
        assert_eq!(preview.nodes.len(), 4);
        assert_eq!(preview.polylines[0].len(), 5, "the ring is closed");
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &host);
        let (nodes, tags, select) = add_way(&answer);
        assert_eq!(nodes.len(), 5, "four corners and the closing repeat");
        assert_eq!(nodes[0], nodes[4], "the ring is closed");
        assert_eq!(tags.get("building").map(String::as_str), Some("yes"));
        assert!(select, "auto-select is on by default");
        assert!(answer.preview.is_none(), "the final click clears the preview");
        let status = answer.status.clone().unwrap();
        assert!(status.starts_with("Building added: "), "{status}");

        // The first wall is east and the depth is north of it.
        let projection = Projection::new(A.0, A.1);
        let a = projection.project(point_of(&nodes[0]).0, point_of(&nodes[0]).1);
        let b = projection.project(point_of(&nodes[1]).0, point_of(&nodes[1]).1);
        let c = projection.project(point_of(&nodes[2]).0, point_of(&nodes[2]).1);
        assert!((b.sub(a).length() - 6.8).abs() < 1.0);
        assert!(b.sub(a).x > 0.0 && b.sub(a).y.abs() < 0.1, "the wall is east");
        assert!(c.y > b.y, "the depth is on the pointer's side (north)");
        assert!((c.sub(b).length() - 4.4).abs() < 0.5);

        // The next press starts a new building.
        let next = mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        assert!(next.ops.is_empty());
        assert!(matches!(mode.phase, Phase::Wall { .. }));
    }

    #[test]
    fn the_depth_follows_the_pointer_side_of_the_wall() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        let south = (52.49996, 13.40005);
        let answer = mode.handle(&event_at("press", south, [30.0, 20.0]), &host);
        let (nodes, _, _) = add_way(&answer);
        let projection = Projection::new(A.0, A.1);
        let b = projection.project(point_of(&nodes[1]).0, point_of(&nodes[1]).1);
        let c = projection.project(point_of(&nodes[2]).0, point_of(&nodes[2]).1);
        assert!(c.y < b.y, "the rectangle is south of the eastward wall");
    }

    #[test]
    fn a_fixed_width_sets_the_depth_and_a_negative_width_flips_the_side() {
        let projection = Projection::new(A.0, A.1);
        let north = projection.unproject(Point::new(0.0, 20.0));

        let host = MemoryHost::with(&[(WIDTH, "6")]);
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        let answer = mode.handle(&event_at("press", north, [30.0, 20.0]), &host);
        let (nodes, _, _) = add_way(&answer);
        let b = projection.project(point_of(&nodes[1]).0, point_of(&nodes[1]).1);
        let c = projection.project(point_of(&nodes[2]).0, point_of(&nodes[2]).1);
        assert!((c.sub(b).length() - 6.0).abs() < 1e-6);
        assert!(c.y > b.y, "positive width on the pointer's side");

        let flipped = MemoryHost::with(&[(WIDTH, "-6")]);
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &flipped);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &flipped);
        let answer = mode.handle(&event_at("press", north, [30.0, 20.0]), &flipped);
        let (nodes, _, _) = add_way(&answer);
        let b = projection.project(point_of(&nodes[1]).0, point_of(&nodes[1]).1);
        let c = projection.project(point_of(&nodes[2]).0, point_of(&nodes[2]).1);
        assert!((c.sub(b).length() - 6.0).abs() < 1e-6);
        assert!(c.y < b.y, "the negative width flips to the other side");
    }

    #[test]
    fn the_length_step_snaps_the_wall_while_moving() {
        let host = MemoryHost::with(&[(LENGTH_STEP, "5")]);
        let projection = Projection::new(A.0, A.1);
        let (lat, lon) = projection.unproject(Point::new(12.3, 0.0));
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        let moved = mode.handle(&event_at("move", (lat, lon), [30.0, 10.0]), &host);
        assert!(
            moved.status.as_ref().unwrap().contains("Wall 10 m"),
            "{moved:?}"
        );
        mode.handle(&event_at("press", (lat, lon), [30.0, 10.0]), &host);
        let north = projection.unproject(Point::new(10.0, 4.0));
        let answer = mode.handle(&event_at("press", north, [30.0, 20.0]), &host);
        let (nodes, _, _) = add_way(&answer);
        let a = projection.project(point_of(&nodes[0]).0, point_of(&nodes[0]).1);
        let b = projection.project(point_of(&nodes[1]).0, point_of(&nodes[1]).1);
        assert!((b.sub(a).length() - 10.0).abs() < 1e-6, "12.3 m snaps to 10 m");
    }

    #[test]
    fn escape_cancels_at_every_stage_and_the_next_press_starts_over() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        // Idle.
        let cancelled = mode.handle(&event("escape", None), &host);
        assert_eq!(cancelled.status.as_deref(), Some("Building cancelled"));
        assert_eq!(mode.phase, Phase::Idle);
        // Wall.
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        assert!(matches!(mode.phase, Phase::Wall { .. }));
        mode.handle(&event("escape", None), &host);
        assert_eq!(mode.phase, Phase::Idle);
        // Depth.
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        assert!(matches!(mode.phase, Phase::Depth { .. }));
        let cancelled = mode.handle(&event("escape", None), &host);
        assert!(cancelled.ops.is_empty());
        assert!(cancelled.preview.is_none());
        assert_eq!(mode.phase, Phase::Idle);
        // A new press is the first corner again.
        let next = mode.handle(&event_at("press", C, [10.0, 10.0]), &host);
        assert!(next.ops.is_empty());
        assert!(matches!(mode.phase, Phase::Wall { .. }));
    }

    #[test]
    fn starting_on_an_existing_node_reuses_its_id() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        let hover = Hover::Node {
            id: 7,
            lat: A.0,
            lon: A.1,
        };
        mode.handle(&hover_event("press", hover, [10.0, 10.0]), &host);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &host);
        let (nodes, _, _) = add_way(&answer);
        assert_eq!(nodes[0], WayNode::Id(7));
        assert_eq!(nodes[4], WayNode::Id(7), "the ring closes on the same node");
        assert!(insert_op(&answer).is_none(), "nothing to insert");
    }

    #[test]
    fn starting_on_a_way_inserts_a_node_and_the_wall_uses_its_ref() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        let hover = Hover::Way {
            id: 9,
            segment: 2,
            lat: A.0,
            lon: A.1,
        };
        let first = mode.handle(&hover_event("press", hover, [10.0, 10.0]), &host);
        assert!(
            first.ops.is_empty(),
            "the insert waits for the final answer, in the same undo step"
        );
        mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &host);
        let (way, name) = insert_op(&answer).expect("an insert_node op");
        assert_eq!(*way, 9);
        assert_eq!(name, "p1");
        let (nodes, _, _) = add_way(&answer);
        assert_eq!(
            nodes[0],
            WayNode::Ref {
                reference: "p1".to_owned()
            }
        );
        assert_eq!(nodes[4], nodes[0], "the ring closes on the inserted node");
    }

    #[test]
    fn a_short_drag_sets_the_corner_and_the_wall_at_once() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        mode.handle(&event_at("drag", B, [30.0, 10.0]), &host);
        let released = mode.handle(&event_at("release", B, [30.0, 10.0]), &host);
        assert!(released.ops.is_empty());
        assert!(matches!(mode.phase, Phase::Depth { .. }));
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &host);
        let (nodes, _, _) = add_way(&answer);
        assert_eq!(nodes.len(), 5);
    }

    #[test]
    fn a_release_without_movement_keeps_waiting_for_the_second_corner() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        mode.handle(&event_at("release", A, [11.0, 10.0]), &host);
        assert!(matches!(mode.phase, Phase::Wall { .. }));
    }

    #[test]
    fn a_selected_way_snaps_the_wall_direction() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        let geometry = way_geometry(&[(52.5, 13.4), (52.5001, 13.4001)]);
        let mut press = event_at("press", A, [10.0, 10.0]);
        press.selection_geometry = geometry.clone();
        mode.handle(&press, &host);
        let mut second = event_at("press", B, [30.0, 10.0]);
        second.selection_geometry = geometry;
        mode.handle(&second, &host);
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &host);
        let (nodes, _, _) = add_way(&answer);
        let projection = Projection::new(A.0, A.1);
        let side = projection
            .project(point_of(&nodes[1]).0, point_of(&nodes[1]).1)
            .sub(projection.project(point_of(&nodes[0]).0, point_of(&nodes[0]).1));
        let direction = projection
            .project(52.5001, 13.4001)
            .sub(projection.project(52.5, 13.4))
            .normalized()
            .unwrap();
        assert!(
            side.normalized().unwrap().dot(direction).abs() > 0.999,
            "the wall follows the way segment"
        );
    }

    #[test]
    fn auto_select_controls_the_select_flag_and_the_replacement() {
        let host = MemoryHost::with(&[(AUTO_SELECT, "false")]);
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &host);
        let (_, _, select) = add_way(&answer);
        assert!(!select);
        assert!(
            answer
                .ops
                .iter()
                .all(|op| matches!(op, Op::AddWay { .. }))
        );

        let replace = MemoryHost::with(&[(AUTO_SELECT_REPLACE, "true")]);
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &replace);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &replace);
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &replace);
        assert_eq!(answer.ops[0], Op::ClearSelection);
        assert!(matches!(answer.ops[1], Op::AddWay { select: true, .. }));
    }

    #[test]
    fn tags_come_from_the_settings_and_a_malformed_value_falls_back() {
        let host = MemoryHost::with(&[(TAGS, r#"{"building":"garage","garage":"yes"}"#)]);
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &host);
        let (_, tags, _) = add_way(&answer);
        assert_eq!(tags.get("building").map(String::as_str), Some("garage"));
        assert_eq!(tags.get("garage").map(String::as_str), Some("yes"));

        let bad = MemoryHost::with(&[(TAGS, "not json")]);
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &bad);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &bad);
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &bad);
        let (_, tags, _) = add_way(&answer);
        assert_eq!(tags.get("building").map(String::as_str), Some("yes"));
        assert!(
            bad.logs
                .borrow()
                .iter()
                .any(|(level, text)| *level == Level::Warn && text.contains("tags"))
        );
    }

    #[test]
    fn an_unavailable_shape_says_so_but_escape_still_cancels() {
        let host = MemoryHost::with(&[(SHAPE, "circle")]);
        let mut mode = Mode::new();
        let press = mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        assert!(
            press.status.unwrap().contains("not available yet"),
            "circle mode is item 95"
        );
        let escape = mode.handle(&event("escape", None), &host);
        assert_eq!(escape.status.as_deref(), Some("Building cancelled"));
    }
}
