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
    MIN_SIDE, Point, Projection, circle_nodes, circle_ring, point_in_ring,
    rectangle_from_corners, snap_length,
};
use crate::host::{Host, Level};
use crate::protocol::{
    AddressNode, Answer, Event, EventKind, Geometry, Hover, Op, OpId, PointJson, Preview, WayNode,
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
/// Setting key: the shape, `rectangle` (default) or `circle`.
pub const SHAPE: &str = "shape";
/// Setting key: Shift on the second click uses the wall as the building's
/// diagonal instead of asking for a depth.
pub const BIG_BUILDINGS: &str = "big_buildings";
/// Setting key: tag every new building with the address below.
pub const USE_ADDRESS: &str = "use_address";
/// Setting key: the `addr:street` value.
pub const STREET: &str = "street";
/// Setting key: the `addr:housenumber` value; it advances after each building.
pub const NEXT_HOUSE_NUMBER: &str = "next_house_number";
/// Setting key: how much the house number advances, an integer (default 2).
pub const STEP: &str = "step";
/// Setting key: merge an address node under the new building into it.
pub const USE_ADDRESS_NODES: &str = "use_address_nodes";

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
    pub big_buildings: bool,
    /// Address options: write street and house number on every building.
    pub use_address: bool,
    pub street: String,
    pub next_house_number: String,
    /// Integer step, may be negative.
    pub step: i64,
    /// Merge an address node inside the new building into it.
    pub use_address_nodes: bool,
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
            big_buildings: false,
            use_address: false,
            street: String::new(),
            next_house_number: String::new(),
            step: 2,
            use_address_nodes: false,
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
        settings.big_buildings = boolean(host, BIG_BUILDINGS, settings.big_buildings);
        settings.use_address = boolean(host, USE_ADDRESS, settings.use_address);
        settings.use_address_nodes =
            boolean(host, USE_ADDRESS_NODES, settings.use_address_nodes);
        settings.street = host.setting(STREET).unwrap_or_default();
        settings.next_house_number = host.setting(NEXT_HOUSE_NUMBER).unwrap_or_default();
        settings.step = integer(host, STEP, settings.step);
        if let Some(shape) = host.setting(SHAPE).filter(|text| !text.trim().is_empty()) {
            settings.shape = shape.trim().to_ascii_lowercase();
        }
        settings
    }
}

/// The building shape the mode draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Rectangle,
    Circle,
}

impl Shape {
    fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "rectangle" | "rect" => Some(Self::Rectangle),
            "circle" | "round" => Some(Self::Circle),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Rectangle => "Rectangle",
            Self::Circle => "Circle",
        }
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

/// A signed integer setting; a malformed value is logged and the default kept.
fn integer(host: &impl Host, key: &str, default: i64) -> i64 {
    match host.setting(key).filter(|text| !text.trim().is_empty()) {
        Some(text) => match text.trim().parse::<i64>() {
            Ok(value) => value,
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

/// Splits a house number into its leading integer and the letter suffix after
/// it: `"12a"` -> `(12, "a")`, `"12"` -> `(12, "")`. `None` when there are no
/// leading digits or the suffix is not letters.
fn parse_house_number(text: &str) -> Option<(i64, &str)> {
    let text = text.trim();
    let digits = text
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(text.len());
    if digits == 0 {
        return None;
    }
    let number = text[..digits].parse().ok()?;
    let suffix = text[digits..].trim();
    if !suffix.chars().all(|character| character.is_ascii_alphabetic()) {
        return None;
    }
    Some((number, suffix))
}

/// The next house number after `text` by `step`, keeping a letter suffix
/// (`12a` + 2 -> `14a`, `12a` - 2 -> `10a`).
///
/// An empty value stays empty (`Ok(None)`). An unparsable value is an error so
/// the caller shows it and leaves the setting unchanged instead of writing a
/// wrong number.
fn advance_house_number(text: &str, step: i64) -> Result<Option<String>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let Some((number, suffix)) = parse_house_number(text) else {
        return Err(format!(
            "Next house number {text:?} is not a number; kept unchanged"
        ));
    };
    let Some(next) = number.checked_add(step) else {
        return Err(format!(
            "Next house number {text:?} overflows; kept unchanged"
        ));
    };
    if next < 0 {
        return Err(format!(
            "Next house number {text:?} would become negative; kept unchanged"
        ));
    }
    Ok(Some(format!("{next}{suffix}")))
}

/// Writes the Address tags onto a new building and advances the next house
/// number. Returns a status message when the number could not be advanced.
fn address_tags(
    host: &impl Host,
    settings: &Settings,
    tags: &mut BTreeMap<String, String>,
) -> Option<String> {
    if !settings.use_address {
        return None;
    }
    let street = settings.street.trim();
    if !street.is_empty() {
        tags.insert("addr:street".to_owned(), street.to_owned());
    }
    let number = settings.next_house_number.trim();
    if !number.is_empty() {
        tags.insert("addr:housenumber".to_owned(), number.to_owned());
    }
    match advance_house_number(number, settings.step) {
        Ok(Some(next)) => {
            if !host.set_setting(NEXT_HOUSE_NUMBER, &next) {
                host.log(Level::Warn, "the host refused the next house number");
            }
            None
        }
        Ok(None) => None,
        Err(message) => Some(message),
    }
}

/// How far outside a wall an address node may be and still count as under the
/// building, in metres.
const ADDRESS_MERGE_TOLERANCE: f64 = 0.05;

/// Merges at most one address node into a finished building (ABI v2.4).
///
/// A node counts when it lies inside `ring` or on its edge within
/// [`ADDRESS_MERGE_TOLERANCE`], and is not one of the building's own corners
/// (`skip`). With exactly one node its `addr:*` tags fill the building's
/// missing address tags - the building's own tags win on a conflict - its
/// parent relation memberships move from the node to the new way (which the
/// caller names `b1`), and the node is deleted. Returns the ops to append
/// after `add_way` and a status line when several nodes are under the building
/// (nothing is merged then).
fn merge_address_node(
    address_nodes: &[AddressNode],
    projection: &Projection,
    ring: &[Point],
    skip: &[i64],
    tags: &mut BTreeMap<String, String>,
) -> (Vec<Op>, Option<String>) {
    let inside: Vec<&AddressNode> = address_nodes
        .iter()
        .filter(|node| !skip.contains(&node.id))
        .filter(|node| {
            point_in_ring(
                projection.project(node.lat, node.lon),
                ring,
                ADDRESS_MERGE_TOLERANCE,
            )
        })
        .collect();
    match inside.len() {
        0 => (Vec::new(), None),
        1 => {
            let node = inside[0];
            for (key, value) in &node.tags {
                if key.starts_with("addr:") {
                    tags.entry(key.clone()).or_insert_with(|| value.clone());
                }
            }
            let mut parents: Vec<(i64, &str)> = Vec::new();
            for parent in &node.parents {
                if !parents
                    .iter()
                    .any(|(relation, role)| *relation == parent.relation && *role == parent.role)
                {
                    parents.push((parent.relation, parent.role.as_str()));
                }
            }
            let mut ops = Vec::with_capacity(parents.len() * 2 + 1);
            for (relation, role) in parents {
                ops.push(Op::AddMember {
                    relation,
                    kind: "way".to_owned(),
                    id: OpId::Ref {
                        reference: "b1".to_owned(),
                    },
                    role: role.to_owned(),
                });
                ops.push(Op::RemoveMember {
                    relation,
                    kind: "node".to_owned(),
                    id: OpId::Number(node.id),
                    role: role.to_owned(),
                });
            }
            ops.push(Op::Delete {
                kind: "node".to_owned(),
                id: OpId::Number(node.id),
            });
            (ops, None)
        }
        count => (
            Vec::new(),
            Some(format!(
                "{count} address nodes under the building; nothing merged"
            )),
        ),
    }
}

/// The id of a corner when it is an existing node, for the merge's skip list.
fn corner_node_id(corner: &Corner) -> Option<i64> {
    match corner {
        Corner::Node { id, .. } => Some(*id),
        _ => None,
    }
}

/// Joins two optional status fragments.
fn combine_status(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first}; {second}")),
        (first, second) => first.or(second),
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
    /// Circle mode: the centre is set; the pointer is on the edge.
    Circle {
        center: (f64, f64),
        /// Screen position of the press that set the centre, so its release
        /// does not create a zero-radius circle.
        press_screen: [f32; 2],
    },
}

/// The mode's state, kept by the host between events of one active mode.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mode {
    phase: Phase,
    /// Last pointer position, so a release without one still draws the preview.
    last_pointer: Option<(f64, f64)>,
    /// How many refs this gesture has named (`p1`, `p2`, ...).
    next_ref: u32,
    /// Alt+Z / Alt+R while the mode is active; wins over the `shape` setting.
    shape_override: Option<Shape>,
    /// Shift state of the last event, so a preview knows the big-buildings
    /// diagonal gesture without re-reading the pointer event.
    last_shift: bool,
    /// The address nodes the host sent for this event (ABI v2.4), read when a
    /// building is finished.
    address_nodes: Vec<AddressNode>,
}

impl Mode {
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears any half-drawn gesture (the host also drops the instance).
    pub fn reset(&mut self) {
        self.cancel_gesture();
        self.shape_override = None;
    }

    /// Clears the half-drawn gesture but keeps the shape the user switched to.
    fn cancel_gesture(&mut self) {
        self.phase = Phase::Idle;
        self.last_pointer = None;
        self.next_ref = 0;
    }

    /// The shape this event draws: the Alt+Z/Alt+R override, else the setting.
    fn shape(&self, settings: &Settings) -> Option<Shape> {
        self.shape_override
            .or_else(|| Shape::parse(&settings.shape))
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
        self.last_shift = event.shift();
        self.address_nodes = event.address_nodes.clone();
        if let Some(position) = event.position() {
            self.last_pointer = Some(position);
        }
        if event.kind() == EventKind::Key {
            return self.key(event);
        }
        let Some(shape) = self.shape(&settings) else {
            return Answer::status(format!(
                "Buildings tools: shape {:?} is not available",
                settings.shape
            ));
        };
        // A shape change under a half-drawn gesture must not mix the two
        // state machines; start that gesture over.
        match (shape, &self.phase) {
            (Shape::Circle, Phase::Wall { .. } | Phase::Depth { .. })
            | (Shape::Rectangle, Phase::Circle { .. }) => self.cancel_gesture(),
            _ => {}
        }
        let answer = match shape {
            Shape::Rectangle => match event.kind() {
                EventKind::Press => self.press(event, &settings, host),
                EventKind::Drag => self.move_event(event, &settings),
                EventKind::Release => self.release(event, &settings, host),
                EventKind::Move => self.move_event(event, &settings),
                EventKind::Escape | EventKind::DoubleClick => unreachable!("handled above"),
                EventKind::Key => unreachable!("handled above"),
                EventKind::Unknown => Answer::consumed(),
            },
            Shape::Circle => match event.kind() {
                EventKind::Press => self.press_circle(event, &settings, host),
                EventKind::Drag => self.move_circle(event, &settings),
                EventKind::Release => self.release_circle(event, &settings, host),
                EventKind::Move => self.move_circle(event, &settings),
                EventKind::Escape | EventKind::DoubleClick => unreachable!("handled above"),
                EventKind::Key => unreachable!("handled above"),
                EventKind::Unknown => Answer::consumed(),
            },
        };
        // A preview is paint-only state: keep the current one on screen for
        // events that do not produce a new drawing (a release, a click that
        // only changed the stage) instead of flickering it off.
        let mut answer = answer;
        if answer.preview.is_none() && !matches!(self.phase, Phase::Idle) {
            answer.preview = self.preview(&settings, &event.selection_geometry);
        }
        if answer.preview.is_some() && answer.cursor_angle.is_none() {
            answer.cursor_angle = self.current_cursor_angle(&settings, &event.selection_geometry);
        }
        answer
    }

    /// The crosshair rotation for the current stage: parallel to the wall, so
    /// the next click reads along the building's walls (ABI v2.3).
    fn current_cursor_angle(&self, settings: &Settings, geometry: &Geometry) -> Option<f32> {
        match &self.phase {
            Phase::Wall { corner, .. } => {
                let (_, wall) = self.wall(corner, settings, geometry);
                let (a, b, _) = wall?;
                Some(cursor_degrees(b.sub(a)))
            }
            Phase::Depth { corner, wall_end } => {
                let (a_lat, a_lon) = corner.position();
                let projection = Projection::new(a_lat, a_lon);
                let a = projection.project(a_lat, a_lon);
                let (b_lat, b_lon) = wall_end.position();
                let b = projection.project(b_lat, b_lon);
                Some(cursor_degrees(b.sub(a)))
            }
            Phase::Idle | Phase::Circle { .. } => None,
        }
    }

    /// Alt+Z / Alt+R switch the shape while the mode is active (ABI v2.3).
    fn key(&mut self, event: &Event) -> Answer {
        let Some(key) = event.key() else {
            return Answer::consumed();
        };
        if event.alt() {
            let shape = match key.as_str() {
                "z" => Some(Shape::Circle),
                "r" => Some(Shape::Rectangle),
                _ => None,
            };
            if let Some(shape) = shape {
                if self.shape_override != Some(shape) {
                    self.cancel_gesture();
                }
                self.shape_override = Some(shape);
                return Answer::status(format!("{} mode: click the map to draw", shape.name()));
            }
        }
        Answer::consumed()
    }

    fn press(&mut self, event: &Event, settings: &Settings, host: &impl Host) -> Answer {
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
                if settings.big_buildings && event.shift() {
                    return self.build_diagonal(event, &corner, settings, host);
                }
                let Some(wall_end) = self.wall_end(event, &corner, settings) else {
                    return Answer::consumed();
                };
                self.phase = Phase::Depth { corner, wall_end };
                Answer::status("Move to set the depth, click to place")
            }
            Phase::Depth { corner, wall_end } => {
                self.build(event.position(), &corner, &wall_end, settings, host)
            }
            Phase::Circle { .. } => Answer::consumed(),
        }
    }

    fn release(&mut self, event: &Event, settings: &Settings, host: &impl Host) -> Answer {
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
        if settings.big_buildings && event.shift() {
            return self.build_diagonal(event, &corner, settings, host);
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
                if settings.big_buildings && event.shift() {
                    let (length, _) = self.wall(corner, settings, &event.selection_geometry);
                    return Answer::status_with_preview(
                        format!(
                            "Diagonal {} m - click the opposite corner",
                            format_length(length)
                        ),
                        self.preview(settings, &event.selection_geometry),
                    );
                }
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
            Phase::Circle { .. } => Answer::consumed(),
        }
    }

    /// The diagonal rectangle of the big-buildings mode: `corner` and
    /// `opposite` are opposite corners, and the sides follow the selected
    /// way's direction (or the screen axes when nothing is selected).
    fn diagonal_corners(
        &self,
        corner: &Corner,
        opposite: (f64, f64),
        geometry: &Geometry,
    ) -> Option<(Projection, [Point; 4])> {
        let (a_lat, a_lon) = corner.position();
        let projection = Projection::new(a_lat, a_lon);
        let a = projection.project(a_lat, a_lon);
        let c = projection.project(opposite.0, opposite.1);
        let direction =
            selected_way_direction(&projection, geometry).unwrap_or(Point::new(1.0, 0.0));
        let corners = rectangle_from_corners(a, c, direction)?;
        Some((projection, corners))
    }

    /// Big-buildings mode: the second click is the opposite corner and the
    /// building is finished at once (no depth click).
    fn build_diagonal(
        &mut self,
        event: &Event,
        corner: &Corner,
        settings: &Settings,
        host: &impl Host,
    ) -> Answer {
        if let Some(position) = event.position() {
            self.last_pointer = Some(position);
        }
        let Some(opposite) = self.corner_at(event) else {
            return Answer::status("Click the opposite corner");
        };
        let Some((projection, corners)) =
            self.diagonal_corners(corner, opposite.position(), &event.selection_geometry)
        else {
            return Answer::status("The building is too small; move further from the first corner");
        };
        if settings.tags.is_empty() {
            return Answer::status(
                "No tags configured; set at least one tag in the plugin settings",
            );
        }
        let mut ops = Vec::new();
        for entry in [corner, &opposite] {
            if let Some(op) = entry.insert_op() {
                ops.push(op);
            }
        }
        if settings.auto_select && settings.auto_select_replace {
            ops.push(Op::ClearSelection);
        }
        let point = |projection: &Projection, local: Point| {
            let (lat, lon) = projection.unproject(local);
            WayNode::Point(PointJson { lat, lon })
        };
        let nodes = vec![
            corner.way_node(),
            point(&projection, corners[1]),
            opposite.way_node(),
            point(&projection, corners[3]),
            corner.way_node(),
        ];
        let mut tags = settings.tags.clone();
        let address_status = address_tags(host, settings, &mut tags);
        let skip: Vec<i64> = [corner, &opposite]
            .iter()
            .filter_map(|entry| corner_node_id(entry))
            .collect();
        let (merge_ops, merge_status) = if settings.use_address_nodes {
            merge_address_node(
                &self.address_nodes,
                &projection,
                &corners,
                &skip,
                &mut tags,
            )
        } else {
            (Vec::new(), None)
        };
        ops.push(Op::AddWay {
            nodes,
            tags,
            select: settings.auto_select,
            as_ref: (!merge_ops.is_empty()).then(|| "b1".to_owned()),
        });
        ops.extend(merge_ops);
        let side = corners[1].sub(corners[0]).length();
        let other = corners[3].sub(corners[0]).length();
        self.cancel_gesture();
        Answer::with_ops(
            ops,
            Some(with_address_status(
                format!(
                    "Building added: {} x {} m",
                    format_length(side),
                    format_length(other)
                ),
                combine_status(address_status, merge_status),
            )),
            None,
        )
    }

    fn press_circle(&mut self, event: &Event, settings: &Settings, host: &impl Host) -> Answer {
        match self.phase.clone() {
            Phase::Idle => {
                let Some(center) = event.position() else {
                    return Answer::consumed();
                };
                // A configured width is the diameter: one click makes the
                // circle, as in JOSM.
                if settings.width != 0.0 {
                    return self.build_circle(center, settings.width.abs() / 2.0, settings, host);
                }
                self.phase = Phase::Circle {
                    center,
                    press_screen: event.screen,
                };
                Answer::status("Circle: click the other side")
            }
            Phase::Circle { center, .. } => {
                let Some(radius) = self.circle_radius(center, settings) else {
                    return Answer::status("The circle is too small; move further from the centre");
                };
                self.build_circle(center, radius, settings, host)
            }
            _ => Answer::consumed(),
        }
    }

    fn release_circle(&mut self, event: &Event, settings: &Settings, host: &impl Host) -> Answer {
        let Phase::Circle {
            center,
            press_screen,
        } = self.phase.clone()
        else {
            return Answer::consumed();
        };
        let moved = ((event.screen[0] - press_screen[0]).powi(2)
            + (event.screen[1] - press_screen[1]).powi(2))
        .sqrt();
        if moved < DRAG_THRESHOLD {
            // The click that set the centre is not also the radius click.
            return Answer::status("Circle: click the other side");
        }
        let Some(radius) = self.circle_radius(center, settings) else {
            return Answer::status("The circle is too small; move further from the centre");
        };
        self.build_circle(center, radius, settings, host)
    }

    fn move_circle(&mut self, _event: &Event, settings: &Settings) -> Answer {
        let Phase::Circle { center, .. } = self.phase else {
            return Answer::consumed();
        };
        let Some(radius) = self.circle_radius(center, settings) else {
            return Answer::consumed();
        };
        Answer::status_with_preview(
            format!(
                "Circle diameter {} m - click to place",
                format_length(radius * 2.0)
            ),
            Some(Preview::circle(center, radius)),
        )
    }

    /// The circle radius for the last pointer position: the distance to the
    /// centre, or half the configured diameter (its absolute value), with the
    /// length step snapping the diameter when no width is set.
    fn circle_radius(&self, center: (f64, f64), settings: &Settings) -> Option<f64> {
        let pointer = self.last_pointer?;
        let projection = Projection::new(center.0, center.1);
        let a = projection.project(center.0, center.1);
        let b = projection.project(pointer.0, pointer.1);
        let distance = b.sub(a).length();
        let diameter = if settings.width != 0.0 {
            settings.width.abs()
        } else {
            if distance < MIN_SIDE {
                return None;
            }
            let mut diameter = distance * 2.0;
            if settings.length_step > 0.0 {
                diameter = ((diameter / settings.length_step).round() * settings.length_step)
                    .max(settings.length_step);
            }
            diameter
        };
        (diameter >= MIN_SIDE * 2.0).then_some(diameter / 2.0)
    }

    fn build_circle(
        &mut self,
        center: (f64, f64),
        radius: f64,
        settings: &Settings,
        host: &impl Host,
    ) -> Answer {
        if radius < MIN_SIDE {
            return Answer::status("The circle is too small; move further from the centre");
        }
        if settings.tags.is_empty() {
            return Answer::status(
                "No tags configured; set at least one tag in the plugin settings",
            );
        }
        let projection = Projection::new(center.0, center.1);
        let local = projection.project(center.0, center.1);
        let ring = circle_ring(local, radius, circle_nodes(radius));
        let mut nodes: Vec<WayNode> = ring
            .iter()
            .map(|point| {
                let (lat, lon) = projection.unproject(*point);
                WayNode::Point(PointJson { lat, lon })
            })
            .collect();
        nodes.push(nodes[0].clone());
        let mut ops = Vec::new();
        if settings.auto_select && settings.auto_select_replace {
            ops.push(Op::ClearSelection);
        }
        let mut tags = settings.tags.clone();
        let address_status = address_tags(host, settings, &mut tags);
        let (merge_ops, merge_status) = if settings.use_address_nodes {
            merge_address_node(&self.address_nodes, &projection, &ring, &[], &mut tags)
        } else {
            (Vec::new(), None)
        };
        ops.push(Op::AddWay {
            nodes,
            tags,
            select: settings.auto_select,
            as_ref: (!merge_ops.is_empty()).then(|| "b1".to_owned()),
        });
        ops.extend(merge_ops);
        self.cancel_gesture();
        Answer::with_ops(
            ops,
            Some(with_address_status(
                format!(
                    "Circle added: diameter {} m",
                    format_length(radius * 2.0)
                ),
                combine_status(address_status, merge_status),
            )),
            None,
        )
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
            None => event
                .position()
                .map(|(lat, lon)| Corner::Point { lat, lon }),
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
            p = a.add(direction.scale(if along.abs() < MIN_SIDE {
                MIN_SIDE
            } else {
                along
            }));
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
            b = a.add(direction.scale(if along.abs() < MIN_SIDE {
                MIN_SIDE
            } else {
                along
            }));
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
        let side = projection.project(pointer.0, pointer.1).sub(a).dot(normal);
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
                if settings.big_buildings
                    && self.last_shift
                    && let Some(pointer) = self.last_pointer
                    && let Some((projection, corners)) =
                        self.diagonal_corners(corner, pointer, geometry)
                {
                    let ring: Vec<[f64; 2]> = corners
                        .iter()
                        .chain(std::iter::once(&corners[0]))
                        .map(|point| {
                            let (lat, lon) = projection.unproject(*point);
                            [lat, lon]
                        })
                        .collect();
                    return Some(Preview {
                        polylines: vec![ring.clone()],
                        nodes: ring[..4].to_vec(),
                        circle: None,
                    });
                }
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
            Phase::Circle { center, .. } => {
                let radius = self.circle_radius(*center, settings)?;
                Some(Preview::circle(*center, radius))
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
        host: &impl Host,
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
        let mut tags = settings.tags.clone();
        let address_status = address_tags(host, settings, &mut tags);
        let skip: Vec<i64> = [corner, wall_end]
            .iter()
            .filter_map(|entry| corner_node_id(entry))
            .collect();
        let (merge_ops, merge_status) = if settings.use_address_nodes {
            merge_address_node(
                &self.address_nodes,
                &projection,
                &corners,
                &skip,
                &mut tags,
            )
        } else {
            (Vec::new(), None)
        };
        ops.push(Op::AddWay {
            nodes,
            tags,
            select: settings.auto_select,
            as_ref: (!merge_ops.is_empty()).then(|| "b1".to_owned()),
        });
        ops.extend(merge_ops);
        let length = wall.length();
        let depth = depth.abs();
        self.cancel_gesture();
        Answer::with_ops(
            ops,
            Some(with_address_status(
                format!(
                    "Building added: {} x {} m",
                    format_length(length),
                    format_length(depth)
                ),
                combine_status(address_status, merge_status),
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

/// Joins a building status line with an Address problem, if there is one.
fn with_address_status(base: String, extra: Option<String>) -> String {
    match extra {
        Some(extra) => format!("{base}; {extra}"),
        None => base,
    }
}

/// Degrees clockwise from screen up for a local-plane direction (x east,
/// y north): north is 0, east 90, south 180, west 270.
fn cursor_degrees(direction: Point) -> f32 {
    direction
        .x
        .atan2(direction.y)
        .to_degrees()
        .rem_euclid(360.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;
    use crate::protocol::{AddressNode, AddressParent, NodeGeometry, WayGeometry};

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
                    ..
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
        assert!(
            mode.handle(&event_at("press", A, [10.0, 10.0]), &host)
                .ops
                .is_empty()
        );
        let dragged = mode.handle(&event_at("move", B, [30.0, 10.0]), &host);
        assert!(dragged.preview.is_some());
        assert_eq!(
            dragged.cursor_angle.map(|angle| angle.round() as i32),
            Some(90),
            "an eastward wall turns the crosshair 90 degrees"
        );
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
        assert!(
            answer.preview.is_none(),
            "the final click clears the preview"
        );
        let status = answer.status.clone().unwrap();
        assert!(status.starts_with("Building added: "), "{status}");

        // The first wall is east and the depth is north of it.
        let projection = Projection::new(A.0, A.1);
        let a = projection.project(point_of(&nodes[0]).0, point_of(&nodes[0]).1);
        let b = projection.project(point_of(&nodes[1]).0, point_of(&nodes[1]).1);
        let c = projection.project(point_of(&nodes[2]).0, point_of(&nodes[2]).1);
        assert!((b.sub(a).length() - 6.8).abs() < 1.0);
        assert!(
            b.sub(a).x > 0.0 && b.sub(a).y.abs() < 0.1,
            "the wall is east"
        );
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
        assert!(
            (b.sub(a).length() - 10.0).abs() < 1e-6,
            "12.3 m snaps to 10 m"
        );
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
        assert!(answer.ops.iter().all(|op| matches!(op, Op::AddWay { .. })));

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
        let host = MemoryHost::with(&[(SHAPE, "hexagon")]);
        let mut mode = Mode::new();
        let press = mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        assert!(
            press.status.unwrap().contains("not available"),
            "hexagon mode is not a shape"
        );
        let escape = mode.handle(&event("escape", None), &host);
        assert_eq!(escape.status.as_deref(), Some("Building cancelled"));
    }

    fn key_event(key: &str, alt: bool) -> Event {
        Event {
            kind: "key".to_owned(),
            key: Some(key.to_owned()),
            alt,
            ..Event::default()
        }
    }

    #[test]
    fn alt_z_switches_to_circle_and_alt_r_back() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        let circle = mode.handle(&key_event("z", true), &host);
        assert!(
            circle.status.as_deref().unwrap().contains("Circle mode"),
            "{circle:?}"
        );
        // The next click starts a circle, not a rectangle.
        let press = mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        assert!(matches!(mode.phase, Phase::Circle { .. }));
        assert!(press.status.as_deref().unwrap().contains("Circle"));
        let back = mode.handle(&key_event("r", true), &host);
        assert!(
            back.status.as_deref().unwrap().contains("Rectangle mode"),
            "{back:?}"
        );
        assert_eq!(mode.phase, Phase::Idle, "switching shape starts over");
        // A plain key is consumed and changes nothing.
        let plain = mode.handle(&key_event("z", false), &host);
        assert_eq!(plain, Answer::consumed());
        assert_eq!(mode.shape_override, Some(Shape::Rectangle));
    }

    #[test]
    fn circle_takes_two_clicks_and_previews_the_circle_shape() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        mode.handle(&key_event("z", true), &host);
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        let moved = mode.handle(&event_at("move", B, [30.0, 10.0]), &host);
        let preview = moved.preview.expect("a circle preview");
        assert!(
            preview.polylines.is_empty(),
            "the circle shape, not a polyline"
        );
        let circle = preview.circle.expect("the circle preview");
        assert_eq!(circle.center, [A.0, A.1]);
        assert!(circle.radius_m > 0.0);
        assert!(
            moved.cursor_angle.is_none(),
            "a circle has no wall to turn to"
        );
        let status = moved.status.unwrap();
        assert!(status.contains("Circle diameter"), "{status}");

        let answer = mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        let (nodes, tags, select) = add_way(&answer);
        assert!(
            (17..=33).contains(&nodes.len()),
            "a closed ring of 16..=32 segments, got {}",
            nodes.len()
        );
        assert_eq!(nodes[0], nodes[nodes.len() - 1], "the ring is closed");
        assert_eq!(tags.get("building").map(String::as_str), Some("yes"));
        assert!(select, "auto-select is on by default");
        assert!(answer.preview.is_none());
        assert!(mode.phase == Phase::Idle);
        // Every ring node is on the circle around the first click.
        let projection = Projection::new(A.0, A.1);
        let center = projection.project(A.0, A.1);
        for node in &nodes[..nodes.len() - 1] {
            let point = projection.project(point_of(node).0, point_of(node).1);
            assert!((point.sub(center).length() - circle.radius_m).abs() < 1e-6);
        }
    }

    #[test]
    fn a_configured_width_is_the_circle_diameter_in_one_click() {
        for (width, expected) in [("10", 5.0), ("-10", 5.0)] {
            let host = MemoryHost::with(&[(SHAPE, "circle"), (WIDTH, width)]);
            let mut mode = Mode::new();
            let answer = mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
            let (nodes, _, _) = add_way(&answer);
            assert_eq!(nodes[0], nodes[nodes.len() - 1]);
            let projection = Projection::new(A.0, A.1);
            let center = projection.project(A.0, A.1);
            let radius = projection
                .project(point_of(&nodes[0]).0, point_of(&nodes[0]).1)
                .sub(center)
                .length();
            assert!((radius - expected).abs() < 1e-6, "width {width}: {radius}");
            // One click finished the gesture.
            assert_eq!(mode.phase, Phase::Idle);
        }
    }

    #[test]
    fn big_buildings_shift_builds_a_rotated_diagonal_rectangle_at_once() {
        let host = MemoryHost::with(&[(BIG_BUILDINGS, "true")]);
        let geometry = way_geometry(&[(52.5, 13.4), (52.5001, 13.4001)]);
        let opposite = (52.5002, 13.4003);
        let mut press = event_at("press", A, [10.0, 10.0]);
        press.selection_geometry = geometry.clone();
        let mut mode = Mode::new();
        mode.handle(&press, &host);
        let mut second = event_at("press", opposite, [30.0, 10.0]);
        second.modifiers.shift = true;
        second.selection_geometry = geometry.clone();
        let answer = mode.handle(&second, &host);
        let (nodes, tags, _) = add_way(&answer);
        assert_eq!(nodes.len(), 5, "four corners and the closing repeat");
        assert_eq!(nodes[0], nodes[4]);
        assert_eq!(tags.get("building").map(String::as_str), Some("yes"));
        assert!(mode.phase == Phase::Idle, "no third click is needed");

        let projection = Projection::new(A.0, A.1);
        let a = projection.project(point_of(&nodes[0]).0, point_of(&nodes[0]).1);
        let p1 = projection.project(point_of(&nodes[1]).0, point_of(&nodes[1]).1);
        let c = projection.project(point_of(&nodes[2]).0, point_of(&nodes[2]).1);
        let p3 = projection.project(point_of(&nodes[3]).0, point_of(&nodes[3]).1);
        // The clicked corners are opposite corners of the rectangle.
        assert!((a.add(c).scale(0.5).sub(p1.add(p3).scale(0.5))).length() < 1e-6);
        // Its sides follow the selected way, not the screen axes.
        let direction = projection
            .project(52.5001, 13.4001)
            .sub(projection.project(52.5, 13.4))
            .normalized()
            .unwrap();
        assert!(
            p1.sub(a).normalized().unwrap().dot(direction).abs() > 0.999
                || p3.sub(a).normalized().unwrap().dot(direction).abs() > 0.999
        );
    }

    #[test]
    fn shift_without_big_buildings_keeps_the_depth_stage() {
        let host = MemoryHost::default();
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        let mut second = event_at("press", B, [30.0, 10.0]);
        second.modifiers.shift = true;
        let answer = mode.handle(&second, &host);
        assert!(answer.ops.is_empty());
        assert!(matches!(mode.phase, Phase::Depth { .. }));
    }

    #[test]
    fn escape_still_cancels_a_big_buildings_diagonal() {
        let host = MemoryHost::with(&[(BIG_BUILDINGS, "true")]);
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        let mut moved = event_at("move", C, [30.0, 10.0]);
        moved.modifiers.shift = true;
        let preview = mode.handle(&moved, &host);
        assert_eq!(preview.preview.unwrap().nodes.len(), 4);
        let cancelled = mode.handle(&event("escape", None), &host);
        assert!(cancelled.ops.is_empty());
        assert_eq!(mode.phase, Phase::Idle);
    }

    #[test]
    fn house_numbers_step_with_a_kept_letter_suffix() {
        assert_eq!(
            advance_house_number("12a", 2).unwrap().as_deref(),
            Some("14a")
        );
        assert_eq!(advance_house_number("12", 2).unwrap().as_deref(), Some("14"));
        assert_eq!(
            advance_house_number("12a", -2).unwrap().as_deref(),
            Some("10a"),
            "a negative step goes back and keeps the suffix"
        );
        assert_eq!(advance_house_number("12", -2).unwrap().as_deref(), Some("10"));
        assert_eq!(
            advance_house_number(" 12 b ", 4).unwrap().as_deref(),
            Some("16b"),
            "surrounding spaces are not part of the number"
        );
        assert_eq!(advance_house_number("", 2).unwrap(), None);
        assert_eq!(advance_house_number("   ", 2).unwrap(), None);

        for bad in ["abc", "a12", "12x?", "12-14", "-12"] {
            let error = advance_house_number(bad, 2).unwrap_err();
            assert!(error.contains("not a number"), "{bad}: {error}");
        }
        assert!(
            advance_house_number("12a", i64::MAX).is_err(),
            "an overflow is an error, not a wrapped number"
        );
        assert!(
            advance_house_number("1", -2).is_err(),
            "a negative house number is refused"
        );
    }

    #[test]
    fn use_address_tags_the_building_and_persists_the_next_number() {
        let host = MemoryHost::with(&[
            (USE_ADDRESS, "true"),
            (STREET, "Main Street"),
            (NEXT_HOUSE_NUMBER, "12a"),
        ]);
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &host);
        let (_, tags, _) = add_way(&answer);
        assert_eq!(
            tags.get("addr:street").map(String::as_str),
            Some("Main Street")
        );
        assert_eq!(
            tags.get("addr:housenumber").map(String::as_str),
            Some("12a")
        );
        assert_eq!(
            host.setting(NEXT_HOUSE_NUMBER).as_deref(),
            Some("14a"),
            "the next number is stored in the plugin settings"
        );

        // The next building reads the advanced number and steps again.
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &host);
        let (_, tags, _) = add_way(&answer);
        assert_eq!(
            tags.get("addr:housenumber").map(String::as_str),
            Some("14a")
        );
        assert_eq!(host.setting(NEXT_HOUSE_NUMBER).as_deref(), Some("16a"));
    }

    #[test]
    fn a_negative_step_setting_moves_the_number_back() {
        let host = MemoryHost::with(&[
            (USE_ADDRESS, "true"),
            (NEXT_HOUSE_NUMBER, "12a"),
            (STEP, "-2"),
        ]);
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &host);
        let (_, tags, _) = add_way(&answer);
        assert_eq!(
            tags.get("addr:housenumber").map(String::as_str),
            Some("12a")
        );
        assert_eq!(host.setting(NEXT_HOUSE_NUMBER).as_deref(), Some("10a"));
    }

    #[test]
    fn an_unparsable_house_number_is_kept_and_reported() {
        let host = MemoryHost::with(&[
            (USE_ADDRESS, "true"),
            (STREET, "Main"),
            (NEXT_HOUSE_NUMBER, "12x?"),
        ]);
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &host);
        let (_, tags, _) = add_way(&answer);
        assert_eq!(
            tags.get("addr:housenumber").map(String::as_str),
            Some("12x?"),
            "the configured value is written, never a wrong stepped one"
        );
        assert_eq!(
            host.setting(NEXT_HOUSE_NUMBER).as_deref(),
            Some("12x?"),
            "the value is unchanged"
        );
        let status = answer.status.unwrap();
        assert!(status.contains("not a number"), "{status}");
    }

    #[test]
    fn use_address_off_writes_no_address_and_keeps_the_number() {
        let host = MemoryHost::with(&[
            (USE_ADDRESS, "false"),
            (STREET, "Main"),
            (NEXT_HOUSE_NUMBER, "12"),
        ]);
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), &host);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        let answer = mode.handle(&event_at("press", C, [30.0, 20.0]), &host);
        let (_, tags, _) = add_way(&answer);
        assert!(!tags.contains_key("addr:street") && !tags.contains_key("addr:housenumber"));
        assert_eq!(host.setting(NEXT_HOUSE_NUMBER).as_deref(), Some("12"));
    }

    #[test]
    fn the_step_setting_defaults_to_two_and_a_bad_value_is_logged() {
        let host = MemoryHost::with(&[(STEP, "not a number")]);
        let settings = Settings::load(&host);
        assert_eq!(settings.step, 2);
        assert!(
            host.logs
                .borrow()
                .iter()
                .any(|(level, text)| *level == Level::Warn && text.contains("step"))
        );
    }

    fn address_node(
        id: i64,
        position: (f64, f64),
        tags: &[(&str, &str)],
        parents: &[(i64, &str)],
    ) -> AddressNode {
        AddressNode {
            id,
            lat: position.0,
            lon: position.1,
            tags: tags
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
            parents: parents
                .iter()
                .map(|(relation, role)| AddressParent {
                    relation: *relation,
                    role: (*role).to_owned(),
                })
                .collect(),
        }
    }

    /// Three clicks that make a rectangle, with `nodes` available on the last.
    fn draw_rectangle(host: &MemoryHost, nodes: Vec<AddressNode>) -> Answer {
        let mut mode = Mode::new();
        mode.handle(&event_at("press", A, [10.0, 10.0]), host);
        mode.handle(&event_at("press", B, [30.0, 10.0]), host);
        let mut last = event_at("press", C, [30.0, 20.0]);
        last.address_nodes = nodes;
        mode.handle(&last, host)
    }

    fn merge_refs(answer: &Answer) -> Vec<String> {
        answer
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddMember { .. } | Op::RemoveMember { .. } | Op::Delete { .. } => {
                    Some(format!("{op:?}"))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn one_address_node_under_the_building_is_merged_into_it() {
        let host = MemoryHost::with(&[(USE_ADDRESS_NODES, "true")]);
        let answer = draw_rectangle(
            &host,
            vec![address_node(
                7,
                (52.50002, 13.40002),
                &[
                    ("addr:street", "Node Street"),
                    ("addr:housenumber", "99"),
                    ("addr:city", "Berlin"),
                    ("name", "not an address tag"),
                ],
                &[(20, "label"), (21, "entrance")],
            )],
        );
        let (_, tags, _) = add_way(&answer);
        assert_eq!(tags.get("addr:street").map(String::as_str), Some("Node Street"));
        assert_eq!(tags.get("addr:housenumber").map(String::as_str), Some("99"));
        assert_eq!(tags.get("addr:city").map(String::as_str), Some("Berlin"));
        assert!(
            !tags.contains_key("name"),
            "only addr:* tags are copied"
        );
        let named = answer.ops.iter().find_map(|op| match op {
            Op::AddWay { as_ref, .. } => as_ref.clone(),
            _ => None,
        });
        assert_eq!(named.as_deref(), Some("b1"), "the way is named for the members");
        assert_eq!(
            merge_refs(&answer).len(),
            5,
            "two adds, two removes and one delete"
        );
        let adds: Vec<(i64, String, OpId, String)> = answer
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::AddMember {
                    relation,
                    kind,
                    id,
                    role,
                } => Some((*relation, kind.clone(), id.clone(), role.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            adds,
            vec![
                (
                    20,
                    "way".to_owned(),
                    OpId::Ref {
                        reference: "b1".to_owned()
                    },
                    "label".to_owned()
                ),
                (
                    21,
                    "way".to_owned(),
                    OpId::Ref {
                        reference: "b1".to_owned()
                    },
                    "entrance".to_owned()
                ),
            ]
        );
        for relation in [20, 21] {
            assert!(answer.ops.iter().any(|op| matches!(
                op,
                Op::RemoveMember { relation: r, kind, id: OpId::Number(7), role }
                    if *r == relation && kind.as_str() == "node" && !role.is_empty()
            )));
        }
        assert!(answer.ops.iter().any(|op| matches!(
            op,
            Op::Delete { kind, id: OpId::Number(7) } if kind.as_str() == "node"
        )));
    }

    #[test]
    fn the_buildings_own_address_tags_win_over_the_nodes() {
        let host = MemoryHost::with(&[
            (USE_ADDRESS_NODES, "true"),
            (TAGS, r#"{"building":"yes","addr:street":"Own Street"}"#),
        ]);
        let answer = draw_rectangle(
            &host,
            vec![address_node(
                7,
                (52.50002, 13.40002),
                &[("addr:street", "Node Street"), ("addr:city", "Berlin")],
                &[],
            )],
        );
        let (_, tags, _) = add_way(&answer);
        assert_eq!(tags.get("addr:street").map(String::as_str), Some("Own Street"));
        assert_eq!(
            tags.get("addr:city").map(String::as_str),
            Some("Berlin"),
            "a missing key is filled"
        );
        // No parent: the only merge op is the delete.
        assert_eq!(merge_refs(&answer).len(), 1);
    }

    #[test]
    fn two_address_nodes_under_the_building_merge_none() {
        let host = MemoryHost::with(&[(USE_ADDRESS_NODES, "true")]);
        let answer = draw_rectangle(
            &host,
            vec![
                address_node(7, (52.50002, 13.40002), &[("addr:housenumber", "1")], &[]),
                address_node(8, (52.50003, 13.40003), &[("addr:housenumber", "2")], &[]),
            ],
        );
        assert!(merge_refs(&answer).is_empty());
        let (_, tags, _) = add_way(&answer);
        assert!(!tags.contains_key("addr:housenumber"));
        let status = answer.status.unwrap();
        assert!(
            status.contains("2 address nodes under the building; nothing merged"),
            "{status}"
        );
    }

    #[test]
    fn an_address_node_outside_the_building_is_untouched() {
        let host = MemoryHost::with(&[(USE_ADDRESS_NODES, "true")]);
        let answer = draw_rectangle(
            &host,
            vec![address_node(
                7,
                (52.51, 13.41),
                &[("addr:housenumber", "1")],
                &[(20, "label")],
            )],
        );
        assert!(merge_refs(&answer).is_empty());
        let (_, tags, _) = add_way(&answer);
        assert!(!tags.contains_key("addr:housenumber"));
        assert!(!answer.status.unwrap().contains("address nodes"));
    }

    #[test]
    fn an_address_node_on_the_wall_counts_as_under_the_building() {
        // The wall runs from A east to B; this node is exactly on it.
        let host = MemoryHost::with(&[(USE_ADDRESS_NODES, "true")]);
        let answer = draw_rectangle(
            &host,
            vec![address_node(
                7,
                (A.0, A.1 + 0.00005),
                &[("addr:housenumber", "1")],
                &[],
            )],
        );
        assert_eq!(merge_refs(&answer).len(), 1, "only the delete");
    }

    #[test]
    fn use_address_nodes_off_ignores_the_nodes() {
        let host = MemoryHost::with(&[(USE_ADDRESS_NODES, "false")]);
        let answer = draw_rectangle(
            &host,
            vec![address_node(
                7,
                (52.50002, 13.40002),
                &[("addr:housenumber", "1")],
                &[(20, "label")],
            )],
        );
        assert!(merge_refs(&answer).is_empty());
        let (_, tags, _) = add_way(&answer);
        assert!(!tags.contains_key("addr:housenumber"));
    }

    #[test]
    fn an_address_node_used_as_a_corner_is_not_merged() {
        let host = MemoryHost::with(&[(USE_ADDRESS_NODES, "true")]);
        let mut mode = Mode::new();
        let hover = Hover::Node {
            id: 7,
            lat: A.0,
            lon: A.1,
        };
        let nodes = vec![address_node(7, A, &[("addr:housenumber", "1")], &[])];
        let mut first = hover_event("press", hover, [10.0, 10.0]);
        first.address_nodes = nodes.clone();
        mode.handle(&first, &host);
        mode.handle(&event_at("press", B, [30.0, 10.0]), &host);
        let mut last = event_at("press", C, [30.0, 20.0]);
        last.address_nodes = nodes;
        let answer = mode.handle(&last, &host);
        assert!(
            merge_refs(&answer).is_empty(),
            "the corner node is part of the building"
        );
    }
}
