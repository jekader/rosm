//! The agent API: one versioned JSON command surface over the editor.
//!
//! An [`AgentSession`] owns an [`Editor`], a selection, a view and the layer
//! metadata an agent needs to drive ROSM without a window. Every method is a
//! plain Rust call with `serde` request/reply types, so the same surface serves
//! the loopback HTTP API ([`http`]) and the MCP stdio server ([`mcp`]).
//!
//! Edits reuse the plugin map-mode op list ([`crate::plugin::MapModeOp`]) and
//! go through [`Editor::apply_map_mode_ops`], the same undoable command path
//! the GUI plugin host uses: one batch is one undo step, and any refused op
//! rolls the whole batch back. The session adds no second edit engine.
//!
//! Security rules live here rather than in the transports: `save` writes only
//! a path this session opened or a path under the write directory the caller
//! allowed, and `open` rejects `..` components before resolving a path.

pub mod http;
pub mod mcp;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::editor::{EditError, Editor, MapModeSelectionOp, Primitive};
use crate::formats;
use crate::model::{Bounds, DataSet, Tags};
use crate::plugin::{
    MAX_MAP_MODE_MEMBERSHIP_OPS, MAX_MAP_MODE_OPS, MAX_MAP_MODE_WAY_NODES, MapModeId, MapModeOp,
    MapModeWayNode, valid_wgs84,
};
use crate::search::SearchQuery;

/// The command-surface version returned in every reply.
pub const AGENT_API_VERSION: u32 = 1;

/// Default and maximum primitives one `objects`/`search` page returns.
pub const DEFAULT_OBJECT_LIMIT: usize = 1_000;
pub const MAX_OBJECT_LIMIT: usize = 10_000;

/// How many change events the session keeps for `events`.
pub const MAX_EVENT_LOG: usize = 1_024;

/// Longest `events` wait the HTTP API honours, in seconds.
pub const MAX_EVENT_WAIT_SECONDS: u64 = 30;

/// Longest imagery URL an `imagery` command accepts.
pub const MAX_IMAGERY_URL_BYTES: usize = 2_048;

/// Default and maximum screenshot size in pixels.
pub const DEFAULT_SCREENSHOT_SIZE: (u32, u32) = (1_024, 768);
pub const MAX_SCREENSHOT_SIDE: u32 = 4_096;

/// The nominal canvas the view bounds are computed against, in screen points.
///
/// A headless session has no window size, so the view maps center/zoom to a
/// bounding box with this fixed viewport (256-point tiles, like JOSM's zoom).
pub const VIEW_WIDTH_POINTS: f64 = 1_024.0;
pub const VIEW_HEIGHT_POINTS: f64 = 768.0;
const TILE_POINTS: f64 = 256.0;
const MAX_ZOOM: f64 = 24.0;

/// Every method name the command surface accepts, in documentation order.
pub const METHODS: &[&str] = &[
    "state",
    "objects",
    "edit",
    "undo",
    "redo",
    "save",
    "open",
    "view",
    "search",
    "validate",
    "screenshot",
    "imagery",
    "events",
];

/// The methods that only read, which the HTTP API also serves as GET.
pub const READ_METHODS: &[&str] = &["state", "objects", "events", "validate", "search"];

/// One structured error: a stable code plus a human message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentError {
    pub code: AgentErrorCode,
    pub message: String,
}

impl AgentError {
    pub fn new(code: AgentErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// The stable error codes every transport returns unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentErrorCode {
    /// The request itself is malformed.
    BadRequest,
    /// No method has that name.
    UnknownMethod,
    /// A parameter is missing, out of range or the wrong type.
    InvalidParams,
    /// A named primitive, file or layer does not exist.
    NotFound,
    /// The editor refused the edit; nothing changed.
    Refused,
    /// The request conflicts with the current state.
    Conflict,
    /// A path is outside the opened files and the allowed write directory.
    PathNotAllowed,
    /// The feature needs a capability this session does not have.
    Unavailable,
    /// The request body is over the transport cap.
    PayloadTooLarge,
    /// The token is missing or wrong.
    Unauthorized,
    /// An unexpected failure inside the server.
    Internal,
}

impl AgentErrorCode {
    /// The stable lower-case name used in JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BadRequest => "bad_request",
            Self::UnknownMethod => "unknown_method",
            Self::InvalidParams => "invalid_params",
            Self::NotFound => "not_found",
            Self::Refused => "refused",
            Self::Conflict => "conflict",
            Self::PathNotAllowed => "path_not_allowed",
            Self::Unavailable => "unavailable",
            Self::PayloadTooLarge => "payload_too_large",
            Self::Unauthorized => "unauthorized",
            Self::Internal => "internal",
        }
    }

    /// The HTTP status the loopback API answers with.
    pub fn http_status(self) -> u16 {
        match self {
            Self::BadRequest | Self::InvalidParams => 400,
            Self::Unauthorized => 401,
            Self::PathNotAllowed => 403,
            Self::UnknownMethod | Self::NotFound => 404,
            Self::Conflict => 409,
            Self::PayloadTooLarge => 413,
            Self::Refused => 422,
            Self::Unavailable => 503,
            Self::Internal => 500,
        }
    }
}

impl std::fmt::Display for AgentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for AgentError {}

/// One reply: the API version, the session revision after the call and
/// exactly one of `result` or `error`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentResponse {
    pub api: u32,
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<AgentError>,
}

impl AgentResponse {
    pub fn is_ok(&self) -> bool {
        self.error.is_none()
    }

    /// The result typed back into a reply struct, for Rust callers and tests.
    pub fn into_result<T: serde::de::DeserializeOwned>(self) -> Result<T, AgentError> {
        match self.error {
            Some(error) => Err(error),
            None => serde_json::from_value(self.result.unwrap_or(Value::Null))
                .map_err(|error| AgentError::new(AgentErrorCode::Internal, error.to_string())),
        }
    }
}

/// A WGS84 point.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LatLon {
    pub lat: f64,
    pub lon: f64,
}

impl LatLon {
    pub fn new(lat: f64, lon: f64) -> Self {
        Self { lat, lon }
    }

    fn valid(&self) -> bool {
        valid_wgs84(self.lat, self.lon)
    }
}

/// A WGS84 bounding box, the same fields as the core [`Bounds`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentBounds {
    pub min_lat: f64,
    pub min_lon: f64,
    pub max_lat: f64,
    pub max_lon: f64,
}

impl AgentBounds {
    pub fn new(min_lat: f64, min_lon: f64, max_lat: f64, max_lon: f64) -> Self {
        Self {
            min_lat,
            min_lon,
            max_lat,
            max_lon,
        }
    }

    pub fn from_model(bounds: Bounds) -> Self {
        Self::new(
            bounds.min_lat,
            bounds.min_lon,
            bounds.max_lat,
            bounds.max_lon,
        )
    }

    pub fn to_model(self) -> Bounds {
        Bounds {
            min_lat: self.min_lat,
            min_lon: self.min_lon,
            max_lat: self.max_lat,
            max_lon: self.max_lon,
        }
    }

    /// Whether every corner is a finite WGS84 coordinate and the box is not
    /// inverted.
    pub fn is_valid(&self) -> bool {
        valid_wgs84(self.min_lat, self.min_lon)
            && valid_wgs84(self.max_lat, self.max_lon)
            && self.min_lat <= self.max_lat
            && self.min_lon <= self.max_lon
    }

    pub fn center(&self) -> LatLon {
        LatLon::new(
            (self.min_lat + self.max_lat) / 2.0,
            (self.min_lon + self.max_lon) / 2.0,
        )
    }

    /// Whether the box shares any area with `other`.
    pub fn intersects(&self, other: &Self) -> bool {
        self.min_lat <= other.max_lat
            && self.max_lat >= other.min_lat
            && self.min_lon <= other.max_lon
            && self.max_lon >= other.min_lon
    }

    /// Grows the box to include `point`.
    pub fn extend(&mut self, point: LatLon) {
        self.min_lat = self.min_lat.min(point.lat);
        self.min_lon = self.min_lon.min(point.lon);
        self.max_lat = self.max_lat.max(point.lat);
        self.max_lon = self.max_lon.max(point.lon);
    }

    pub fn from_points(points: impl IntoIterator<Item = LatLon>) -> Option<Self> {
        let mut points = points.into_iter();
        let first = points.next()?;
        let mut bounds = Self::new(first.lat, first.lon, first.lat, first.lon);
        for point in points {
            bounds.extend(point);
        }
        Some(bounds)
    }
}

/// The headless viewport: a center and a zoom level.
///
/// Zoom follows the JOSM convention: at zoom `z` one 256-point tile covers
/// `360 / 2^z` degrees of longitude, laid out over the nominal
/// [`VIEW_WIDTH_POINTS`] x [`VIEW_HEIGHT_POINTS`] canvas.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentView {
    pub center: LatLon,
    pub zoom: f64,
}

impl Default for AgentView {
    fn default() -> Self {
        Self {
            center: LatLon::new(0.0, 0.0),
            zoom: 2.0,
        }
    }
}

impl AgentView {
    pub fn new(center: LatLon, zoom: f64) -> Self {
        Self {
            center,
            zoom: zoom.clamp(0.0, MAX_ZOOM),
        }
    }

    /// The geographic box the nominal canvas shows at this center and zoom.
    pub fn bounds(&self) -> AgentBounds {
        let lon_span = 360.0 / 2f64.powf(self.zoom) * (VIEW_WIDTH_POINTS / TILE_POINTS);
        let lat_span = lon_span * (VIEW_HEIGHT_POINTS / VIEW_WIDTH_POINTS)
            * self.center.lat.to_radians().cos().abs().max(0.05);
        let half_lat = (lat_span / 2.0).min(89.0);
        let half_lon = (lon_span / 2.0).min(179.0);
        AgentBounds::new(
            (self.center.lat - half_lat).max(-90.0),
            wrap_lon(self.center.lon - half_lon),
            (self.center.lat + half_lat).min(90.0),
            wrap_lon(self.center.lon + half_lon),
        )
    }

    /// The center and zoom that frame `bounds` on the nominal canvas.
    pub fn fit_bounds(bounds: AgentBounds) -> Self {
        let center = bounds.center();
        let lon_span = (bounds.max_lon - bounds.min_lon).abs().max(1e-6);
        let lat_span = (bounds.max_lat - bounds.min_lat).abs().max(1e-6)
            / center.lat.to_radians().cos().abs().max(0.05);
        let zoom_lon = (360.0 * (VIEW_WIDTH_POINTS / TILE_POINTS) / lon_span).log2();
        let zoom_lat =
            (360.0 * (VIEW_HEIGHT_POINTS / TILE_POINTS) / lat_span).log2();
        Self::new(center, zoom_lon.min(zoom_lat).clamp(0.0, MAX_ZOOM))
    }
}

/// Normalizes a longitude into `-180..=180`.
fn wrap_lon(lon: f64) -> f64 {
    let mut lon = lon;
    while lon > 180.0 {
        lon -= 360.0;
    }
    while lon < -180.0 {
        lon += 360.0;
    }
    lon
}

/// One primitive reference in a reply: `{"type":"node","id":1}`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AgentPrimitiveId {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: i64,
}

impl AgentPrimitiveId {
    pub fn new(kind: impl Into<String>, id: i64) -> Self {
        Self {
            kind: kind.into(),
            id,
        }
    }

    pub fn from_primitive(primitive: Primitive) -> Self {
        match primitive {
            Primitive::Node(id) => Self::new("node", id),
            Primitive::Way(id) => Self::new("way", id),
            Primitive::Relation(id) => Self::new("relation", id),
        }
    }

    pub fn to_primitive(&self) -> Result<Primitive, AgentError> {
        primitive_of(&self.kind, self.id)
    }
}

/// One entry of the layer list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentLayerInfo {
    pub id: u64,
    /// `data` or `imagery`.
    pub kind: String,
    pub name: String,
    pub visible: bool,
    pub opacity: f64,
    /// Primitives in a data layer; 0 for imagery.
    pub count: usize,
}

/// The `state` reply.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StateReply {
    pub api: u32,
    /// Monotonic session revision; every change bumps it once.
    pub revision: u64,
    /// The editor's own revision, for undo/redo parity with the GUI.
    pub editor_revision: u64,
    pub active_layer: u64,
    pub layers: Vec<AgentLayerInfo>,
    pub view: ViewState,
    pub selection: Vec<AgentPrimitiveId>,
    /// The file this session reads and saves, when one is open.
    pub path: Option<String>,
    /// Whether the document changed since the last open or save.
    pub dirty: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub undo_label: Option<String>,
    pub redo_label: Option<String>,
    pub active_imagery: Option<u64>,
}

/// The view as `state` reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewState {
    pub center: LatLon,
    pub zoom: f64,
    pub bounds: AgentBounds,
}

impl From<AgentView> for ViewState {
    fn from(view: AgentView) -> Self {
        Self {
            center: view.center,
            zoom: view.zoom,
            bounds: view.bounds(),
        }
    }
}

/// The `objects` request; every filter given is applied together.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct ObjectsRequest {
    #[serde(default)]
    pub bbox: Option<AgentBounds>,
    /// Primitive ids such as `node/1`, `way:2` or `n3`.
    #[serde(default)]
    pub ids: Vec<String>,
    /// Restrict to the current session selection.
    #[serde(default)]
    pub selection: bool,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
    /// Include deleted primitives (they are marked `deleted` in the reply).
    #[serde(default)]
    pub include_deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentNode {
    pub id: i64,
    pub lat: f64,
    pub lon: f64,
    pub tags: BTreeMap<String, String>,
    pub deleted: bool,
    pub modified: bool,
    pub version: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentWay {
    pub id: i64,
    pub nodes: Vec<i64>,
    pub tags: BTreeMap<String, String>,
    pub deleted: bool,
    pub modified: bool,
    pub version: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentMember {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: i64,
    pub role: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentRelation {
    pub id: i64,
    pub members: Vec<AgentMember>,
    pub tags: BTreeMap<String, String>,
    pub deleted: bool,
    pub modified: bool,
    pub version: u32,
}

/// The `objects` reply: one page of matching primitives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ObjectsReply {
    pub nodes: Vec<AgentNode>,
    pub ways: Vec<AgentWay>,
    pub relations: Vec<AgentRelation>,
    /// Matching primitives before paging.
    pub total: usize,
    /// Primitives in this page.
    pub returned: usize,
    pub truncated: bool,
    pub next_offset: Option<usize>,
}

/// One way-node entry of an `add_way` op: an id, a new position or a ref.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentWayNode {
    Id(i64),
    New { lat: f64, lon: f64 },
    Ref {
        #[serde(rename = "ref")]
        reference: String,
    },
}

/// A membership/delete id: a number or a ref name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentMapId {
    Id(i64),
    Ref {
        #[serde(rename = "ref")]
        reference: String,
    },
}

/// One edit op, the ABI v2.4 map-mode JSON op list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AgentOp {
    AddNode {
        lat: f64,
        lon: f64,
        #[serde(default)]
        tags: BTreeMap<String, String>,
        #[serde(default, rename = "as")]
        as_ref: Option<String>,
    },
    AddWay {
        nodes: Vec<AgentWayNode>,
        #[serde(default)]
        tags: BTreeMap<String, String>,
        #[serde(default)]
        select: bool,
        #[serde(default, rename = "as")]
        as_ref: Option<String>,
    },
    InsertNode {
        way: i64,
        lat: f64,
        lon: f64,
        #[serde(default, rename = "as")]
        as_ref: Option<String>,
    },
    SetTags {
        #[serde(rename = "type")]
        kind: String,
        id: i64,
        #[serde(default)]
        tags: BTreeMap<String, String>,
    },
    AddMember {
        relation: i64,
        #[serde(rename = "type")]
        kind: String,
        id: AgentMapId,
        #[serde(default)]
        role: String,
    },
    RemoveMember {
        relation: i64,
        #[serde(rename = "type")]
        kind: String,
        id: AgentMapId,
        #[serde(default)]
        role: String,
    },
    Delete {
        #[serde(rename = "type")]
        kind: String,
        id: AgentMapId,
    },
    Select {
        #[serde(rename = "type")]
        kind: String,
        id: i64,
    },
    ClearSelection,
    Message {
        #[serde(default)]
        text: String,
    },
}

impl AgentOp {
    /// Converts to the core op the editor applies.
    pub fn to_map_mode_op(&self) -> Result<MapModeOp, AgentError> {
        Ok(match self {
            Self::AddNode {
                lat,
                lon,
                tags,
                as_ref,
            } => MapModeOp::AddNode {
                lat: *lat,
                lon: *lon,
                tags: tags_from(tags),
                as_ref: as_ref.clone(),
            },
            Self::AddWay {
                nodes,
                tags,
                select,
                as_ref,
            } => MapModeOp::AddWay {
                nodes: nodes
                    .iter()
                    .map(|entry| match entry {
                        AgentWayNode::Id(id) => MapModeWayNode::Id(*id),
                        AgentWayNode::New { lat, lon } => MapModeWayNode::New {
                            lat: *lat,
                            lon: *lon,
                        },
                        AgentWayNode::Ref { reference } => {
                            MapModeWayNode::Ref(reference.clone())
                        }
                    })
                    .collect(),
                tags: tags_from(tags),
                select: *select,
                as_ref: as_ref.clone(),
            },
            Self::InsertNode {
                way,
                lat,
                lon,
                as_ref,
            } => MapModeOp::InsertNode {
                way: *way,
                lat: *lat,
                lon: *lon,
                as_ref: as_ref.clone(),
            },
            Self::SetTags { kind, id, tags } => MapModeOp::SetTags {
                primitive: primitive_of(kind, *id)?,
                tags: tags_from(tags),
            },
            Self::AddMember {
                relation,
                kind,
                id,
                role,
            } => MapModeOp::AddMember {
                relation: *relation,
                kind: kind.clone(),
                id: map_id(id),
                role: role.clone(),
            },
            Self::RemoveMember {
                relation,
                kind,
                id,
                role,
            } => MapModeOp::RemoveMember {
                relation: *relation,
                kind: kind.clone(),
                id: map_id(id),
                role: role.clone(),
            },
            Self::Delete { kind, id } => MapModeOp::Delete {
                kind: kind.clone(),
                id: map_id(id),
            },
            Self::Select { kind, id } => MapModeOp::Select {
                primitive: primitive_of(kind, *id)?,
            },
            Self::ClearSelection => MapModeOp::ClearSelection,
            Self::Message { text } => MapModeOp::Message { text: text.clone() },
        })
    }
}

fn map_id(id: &AgentMapId) -> MapModeId {
    match id {
        AgentMapId::Id(id) => MapModeId::Id(*id),
        AgentMapId::Ref { reference } => MapModeId::Ref(reference.clone()),
    }
}

fn tags_from(tags: &BTreeMap<String, String>) -> Tags {
    let mut result = Tags::new();
    for (key, value) in tags {
        result.put(key.clone(), value.clone());
    }
    result
}

fn tags_to(tags: &Tags) -> BTreeMap<String, String> {
    tags.iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

/// Maps a primitive kind name (`node`, `n`, `way`, `w`, `relation`, `r`).
pub fn primitive_of(kind: &str, id: i64) -> Result<Primitive, AgentError> {
    match kind.trim().to_ascii_lowercase().as_str() {
        "node" | "n" => Ok(Primitive::Node(id)),
        "way" | "w" => Ok(Primitive::Way(id)),
        "relation" | "r" => Ok(Primitive::Relation(id)),
        other => Err(AgentError::new(
            AgentErrorCode::InvalidParams,
            format!("unknown primitive type {other:?}: use node, way or relation"),
        )),
    }
}

/// Parses `node/1`, `way:2`, `r3` and the like.
pub fn parse_primitive_id(text: &str) -> Option<Primitive> {
    let text = text.trim();
    let split = text.find(|c: char| c.is_ascii_digit() || c == '-')?;
    let (kind, id) = text.split_at(split);
    let kind = kind.trim_end_matches([':', '/']);
    let id: i64 = id.parse().ok()?;
    if kind.is_empty() {
        return None;
    }
    primitive_of(kind, id).ok()
}

/// The `edit` request.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct EditRequest {
    pub ops: Vec<AgentOp>,
}

/// The `edit` reply: what the batch changed and where the selection landed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditReply {
    pub nodes_added: Vec<i64>,
    pub ways_added: Vec<i64>,
    pub ways_changed: Vec<i64>,
    pub tags_changed: Vec<AgentPrimitiveId>,
    pub members_changed: Vec<i64>,
    pub deleted: Vec<AgentPrimitiveId>,
    pub selection: Vec<AgentPrimitiveId>,
    pub messages: Vec<String>,
    /// `applied`, or `unchanged` for a batch with no document edit.
    pub status: String,
    pub revision: u64,
}

/// The `undo`/`redo` reply.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryReply {
    /// Whether an entry was actually moved.
    pub changed: bool,
    pub label: Option<String>,
    pub revision: u64,
    pub can_undo: bool,
    pub can_redo: bool,
    pub selection: Vec<AgentPrimitiveId>,
}

/// The `save` request: `path` omitted saves to the opened file.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct SaveRequest {
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SaveReply {
    pub path: String,
    pub bytes: usize,
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct OpenRequest {
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenReply {
    pub path: String,
    pub nodes: usize,
    pub ways: usize,
    pub relations: usize,
    pub revision: u64,
    pub view: ViewState,
}

/// The `view` request: `bbox`, `selection` or `center`+`zoom`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct ViewRequest {
    #[serde(default)]
    pub center: Option<LatLon>,
    #[serde(default)]
    pub zoom: Option<f64>,
    #[serde(default)]
    pub bbox: Option<AgentBounds>,
    /// Frame the current selection.
    #[serde(default)]
    pub selection: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewReply {
    pub view: ViewState,
    pub revision: u64,
}

/// The `search` request.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct SearchRequest {
    pub query: String,
    /// Replace the selection with the matches.
    #[serde(default)]
    pub select: bool,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchReply {
    pub ids: Vec<AgentPrimitiveId>,
    pub total: usize,
    pub truncated: bool,
    pub selected: bool,
}

/// One validator finding in the `validate` reply.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentFinding {
    pub test: String,
    pub message: String,
    pub description: Option<String>,
    pub severity: String,
    pub primitives: Vec<AgentPrimitiveId>,
    pub fixes: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ValidateReply {
    pub findings: Vec<AgentFinding>,
    pub total: usize,
    pub truncated: bool,
    pub by_severity: BTreeMap<String, usize>,
    /// Every primitive named by a finding, de-duplicated.
    pub ids: Vec<AgentPrimitiveId>,
}

/// The `screenshot` request.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct ScreenshotRequest {
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

/// The `screenshot` reply: a PNG as base64 so it stays one JSON document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScreenshotReply {
    pub png_base64: String,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
}

/// One imagery layer the session remembers. It never fetches tiles.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImageryLayerInfo {
    pub id: u64,
    pub name: String,
    pub url: String,
    pub opacity: f64,
    pub offset_x: f64,
    pub offset_y: f64,
    pub visible: bool,
    pub active: bool,
}

/// The `imagery` request.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ImageryRequest {
    Add {
        url: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        opacity: Option<f64>,
        #[serde(default)]
        offset: Option<(f64, f64)>,
    },
    List,
    Set {
        id: u64,
        #[serde(default)]
        opacity: Option<f64>,
        #[serde(default)]
        offset: Option<(f64, f64)>,
        #[serde(default)]
        visible: Option<bool>,
    },
    Activate {
        #[serde(default)]
        id: Option<u64>,
    },
    Remove {
        id: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImageryReply {
    pub layers: Vec<ImageryLayerInfo>,
    pub active: Option<u64>,
    pub revision: u64,
}

/// The `events` request.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct EventsRequest {
    /// Only events after this revision.
    #[serde(default)]
    pub since: Option<u64>,
    /// Long-poll seconds (HTTP only; capped at [`MAX_EVENT_WAIT_SECONDS`]).
    #[serde(default)]
    pub wait: Option<u64>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// One revision-stamped change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentEvent {
    pub revision: u64,
    /// `edit`, `undo`, `redo`, `open`, `save`, `view`, `selection` or `imagery`.
    pub kind: String,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventsReply {
    pub revision: u64,
    pub events: Vec<AgentEvent>,
    /// Whether the wait expired with no new event.
    pub timed_out: bool,
}

/// Renders a session's document to a PNG without a window.
///
/// `rosm-core` has no painter, so a headless session leaves this unset and the
/// `screenshot` command answers `unavailable`; the GUI binary supplies an
/// implementation backed by its offscreen renderer.
pub trait AgentRenderer: Send {
    fn render_png(
        &mut self,
        data: &DataSet,
        view: &AgentView,
        selection: &[Primitive],
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, String>;
}

/// A session with a document, a selection, a view and layer metadata.
pub struct AgentSession {
    editor: Editor,
    selection: Vec<Primitive>,
    view: AgentView,
    path: Option<PathBuf>,
    /// Every file this session opened or saved, canonicalized.
    opened: BTreeSet<PathBuf>,
    /// Where `save` may write even for a path it never opened.
    write_dir: Option<PathBuf>,
    revision: u64,
    saved_revision: u64,
    events: VecDeque<AgentEvent>,
    messages: Vec<String>,
    imagery: Vec<ImageryState>,
    active_imagery: Option<u64>,
    next_imagery_id: u64,
    next_layer_id: u64,
    renderer: Option<Box<dyn AgentRenderer>>,
    /// Milliseconds since the Unix epoch, for event stamps in transcripts.
    started_millis: u64,
}

#[derive(Clone, Debug)]
struct ImageryState {
    id: u64,
    layer_id: u64,
    name: String,
    url: String,
    opacity: f64,
    offset: (f64, f64),
    visible: bool,
}

impl AgentSession {
    /// A session over an existing editor.
    pub fn new(editor: Editor) -> Self {
        let path = None;
        let data = &editor.data;
        let view = match data.bounds {
            Some(bounds) => AgentView::fit_bounds(AgentBounds::from_model(bounds)),
            None => AgentView::default(),
        };
        Self {
            editor,
            selection: Vec::new(),
            view,
            path,
            opened: BTreeSet::new(),
            write_dir: None,
            revision: 0,
            saved_revision: 0,
            events: VecDeque::new(),
            messages: Vec::new(),
            imagery: Vec::new(),
            active_imagery: None,
            next_imagery_id: 1,
            next_layer_id: 2,
            renderer: None,
            started_millis: now_millis(),
        }
    }

    /// A session over a fresh document.
    pub fn from_data(data: DataSet) -> Self {
        Self::new(Editor::from_data(data))
    }

    /// Opens `path` and records it as one of the files this session may save.
    pub fn open_path(path: impl AsRef<Path>) -> Result<Self, AgentError> {
        let path = path.as_ref();
        let canonical = checked_existing_path(path)?;
        let data = formats::read_osm_file(&canonical).map_err(|error| {
            AgentError::new(
                if error.kind() == std::io::ErrorKind::NotFound {
                    AgentErrorCode::NotFound
                } else {
                    AgentErrorCode::BadRequest
                },
                format!("cannot open {}: {error}", canonical.display()),
            )
        })?;
        let mut session = Self::from_data(data);
        session.path = Some(canonical.clone());
        session.opened.insert(canonical);
        session.saved_revision = session.revision;
        Ok(session)
    }

    /// Allows `save` to write anywhere under `dir`.
    pub fn with_write_dir(mut self, dir: impl AsRef<Path>) -> Self {
        self.write_dir = Some(dir.as_ref().to_path_buf());
        self
    }

    /// Installs a renderer for the `screenshot` command.
    pub fn with_renderer(mut self, renderer: Box<dyn AgentRenderer>) -> Self {
        self.renderer = Some(renderer);
        self
    }

    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    pub fn editor_mut(&mut self) -> &mut Editor {
        &mut self.editor
    }

    pub fn data(&self) -> &DataSet {
        &self.editor.data
    }

    pub fn selection(&self) -> &[Primitive] {
        &self.selection
    }

    pub fn view(&self) -> AgentView {
        self.view
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn write_dir(&self) -> Option<&Path> {
        self.write_dir.as_deref()
    }

    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    /// The event log, oldest first.
    pub fn event_log(&self) -> &VecDeque<AgentEvent> {
        &self.events
    }

    pub fn messages(&self) -> &[String] {
        &self.messages
    }

    /// Runs one command by name with JSON parameters.
    pub fn call(&mut self, method: &str, params: Value) -> AgentResponse {
        let result = match method {
            "state" => self.state(params),
            "objects" => self.objects(params),
            "edit" => self.edit(params),
            "undo" => self.undo(params),
            "redo" => self.redo(params),
            "save" => self.save(params),
            "open" => self.open(params),
            "view" => self.view_command(params),
            "search" => self.search(params),
            "validate" => self.validate(params),
            "screenshot" => self.screenshot(params),
            "imagery" => self.imagery(params),
            "events" => self.events(params),
            other => Err(AgentError::new(
                AgentErrorCode::UnknownMethod,
                format!("unknown method {other:?}; known methods: {}", METHODS.join(", ")),
            )),
        };
        match result {
            Ok(value) => AgentResponse {
                api: AGENT_API_VERSION,
                revision: self.revision,
                result: Some(value),
                error: None,
            },
            Err(error) => AgentResponse {
                api: AGENT_API_VERSION,
                revision: self.revision,
                result: None,
                error: Some(error),
            },
        }
    }

    fn bump(&mut self) {
        self.revision += 1;
    }

    fn record(&mut self, kind: &str, summary: impl Into<String>) {
        self.events.push_back(AgentEvent {
            revision: self.revision,
            kind: kind.to_owned(),
            summary: summary.into(),
        });
        while self.events.len() > MAX_EVENT_LOG {
            self.events.pop_front();
        }
    }

    /// The events after `since`, newest last.
    pub fn events_since(&self, since: u64, limit: usize) -> Vec<AgentEvent> {
        self.events
            .iter()
            .filter(|event| event.revision > since)
            .take(limit)
            .cloned()
            .collect()
    }

    // ---------------------------------------------------------------- state

    fn state(&mut self, _params: Value) -> Result<Value, AgentError> {
        Ok(json!(self.state_reply()))
    }

    pub fn state_reply(&self) -> StateReply {
        let data = &self.editor.data;
        let count = data
            .nodes
            .values()
            .filter(|node| !node.deleted)
            .count()
            + data.ways.values().filter(|way| !way.deleted).count()
            + data
                .relations
                .values()
                .filter(|relation| !relation.deleted)
                .count();
        let mut layers = vec![AgentLayerInfo {
            id: 1,
            kind: "data".to_owned(),
            name: self
                .path
                .as_deref()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .unwrap_or("Data Layer")
                .to_owned(),
            visible: true,
            opacity: 1.0,
            count,
        }];
        for imagery in &self.imagery {
            layers.push(AgentLayerInfo {
                id: imagery.layer_id,
                kind: "imagery".to_owned(),
                name: imagery.name.clone(),
                visible: imagery.visible,
                opacity: imagery.opacity,
                count: 0,
            });
        }
        StateReply {
            api: AGENT_API_VERSION,
            revision: self.revision,
            editor_revision: self.editor.revision(),
            active_layer: 1,
            layers,
            view: ViewState::from(self.view),
            selection: self
                .selection
                .iter()
                .map(|primitive| AgentPrimitiveId::from_primitive(*primitive))
                .collect(),
            path: self.path.as_ref().map(|path| path.display().to_string()),
            dirty: self.is_dirty(),
            can_undo: self.editor.can_undo(),
            can_redo: self.editor.can_redo(),
            undo_label: self.editor.undo_label().map(str::to_owned),
            redo_label: self.editor.redo_label().map(str::to_owned),
            active_imagery: self.active_imagery,
        }
    }

    // -------------------------------------------------------------- objects

    fn objects(&mut self, params: Value) -> Result<Value, AgentError> {
        let request: ObjectsRequest = parse_params(params)?;
        Ok(json!(self.objects_reply(&request)?))
    }

    pub fn objects_reply(&self, request: &ObjectsRequest) -> Result<ObjectsReply, AgentError> {
        let limit = page_limit(request.limit)?;
        let offset = request.offset.unwrap_or(0);
        let bbox = match request.bbox {
            Some(bbox) if bbox.is_valid() => Some(bbox),
            Some(_) => {
                return Err(AgentError::new(
                    AgentErrorCode::InvalidParams,
                    "bbox must be a valid WGS84 box with min <= max",
                ));
            }
            None => None,
        };
        let mut wanted: Option<BTreeSet<Primitive>> = None;
        for text in &request.ids {
            let primitive = parse_primitive_id(text).ok_or_else(|| {
                AgentError::new(
                    AgentErrorCode::InvalidParams,
                    format!("bad primitive id {text:?}: use node/1, way/2 or relation/3"),
                )
            })?;
            wanted.get_or_insert_with(BTreeSet::new).insert(primitive);
        }
        if request.selection {
            let selection: BTreeSet<Primitive> = self.selection.iter().copied().collect();
            wanted = Some(match wanted {
                Some(wanted) => wanted.intersection(&selection).copied().collect(),
                None => selection,
            });
        }
        let matches = |primitive: Primitive| -> bool {
            if let Some(wanted) = &wanted
                && !wanted.contains(&primitive)
            {
                return false;
            }
            if let Some(bbox) = bbox {
                let Some(found) = primitive_bounds(self.data(), primitive) else {
                    return false;
                };
                if !found.intersects(&bbox) {
                    return false;
                }
            }
            true
        };
        let data = self.data();
        let mut all: Vec<Primitive> = Vec::new();
        for node in data.nodes.values() {
            if (request.include_deleted || !node.deleted) && matches(Primitive::Node(node.id)) {
                all.push(Primitive::Node(node.id));
            }
        }
        for way in data.ways.values() {
            if (request.include_deleted || !way.deleted) && matches(Primitive::Way(way.id)) {
                all.push(Primitive::Way(way.id));
            }
        }
        for relation in data.relations.values() {
            if (request.include_deleted || !relation.deleted)
                && matches(Primitive::Relation(relation.id))
            {
                all.push(Primitive::Relation(relation.id));
            }
        }
        let total = all.len();
        let page = all.into_iter().skip(offset).take(limit);
        let mut reply = ObjectsReply {
            nodes: Vec::new(),
            ways: Vec::new(),
            relations: Vec::new(),
            total,
            returned: 0,
            truncated: false,
            next_offset: None,
        };
        for primitive in page {
            reply.returned += 1;
            match primitive {
                Primitive::Node(id) => {
                    if let Some(node) = data.node(id) {
                        reply.nodes.push(AgentNode {
                            id: node.id,
                            lat: node.lat,
                            lon: node.lon,
                            tags: tags_to(&node.tags),
                            deleted: node.deleted,
                            modified: node.modified,
                            version: node.meta.version,
                        });
                    }
                }
                Primitive::Way(id) => {
                    if let Some(way) = data.way(id) {
                        reply.ways.push(AgentWay {
                            id: way.id,
                            nodes: way.nodes.clone(),
                            tags: tags_to(&way.tags),
                            deleted: way.deleted,
                            modified: way.modified,
                            version: way.meta.version,
                        });
                    }
                }
                Primitive::Relation(id) => {
                    if let Some(relation) = data.relation(id) {
                        reply.relations.push(AgentRelation {
                            id: relation.id,
                            members: relation
                                .members
                                .iter()
                                .map(|member| AgentMember {
                                    kind: member.kind.clone(),
                                    id: member.id,
                                    role: member.role.clone(),
                                })
                                .collect(),
                            tags: tags_to(&relation.tags),
                            deleted: relation.deleted,
                            modified: relation.modified,
                            version: relation.meta.version,
                        });
                    }
                }
            }
        }
        let end = offset + reply.returned;
        reply.truncated = end < total;
        reply.next_offset = reply.truncated.then_some(end);
        Ok(reply)
    }

    // ----------------------------------------------------------------- edit

    fn edit(&mut self, params: Value) -> Result<Value, AgentError> {
        let request: EditRequest = parse_params(params)?;
        self.edit_ops(&request.ops).map(|reply| json!(reply))
    }

    /// Applies one ABI op batch as one undoable command.
    pub fn edit_ops(&mut self, ops: &[AgentOp]) -> Result<EditReply, AgentError> {
        if ops.len() > MAX_MAP_MODE_OPS {
            return Err(AgentError::new(
                AgentErrorCode::InvalidParams,
                format!("{} ops, over the {MAX_MAP_MODE_OPS} op limit", ops.len()),
            ));
        }
        let converted: Vec<MapModeOp> = ops
            .iter()
            .map(AgentOp::to_map_mode_op)
            .collect::<Result<_, _>>()?;
        // Re-check the shared limits here so the refusal names the API field
        // even when the editor would refuse it too.
        let membership = converted
            .iter()
            .filter(|op| {
                matches!(
                    op,
                    MapModeOp::AddMember { .. }
                        | MapModeOp::RemoveMember { .. }
                        | MapModeOp::Delete { .. }
                )
            })
            .count();
        if membership > MAX_MAP_MODE_MEMBERSHIP_OPS {
            return Err(AgentError::new(
                AgentErrorCode::InvalidParams,
                format!("{membership} membership/delete ops, over the {MAX_MAP_MODE_MEMBERSHIP_OPS} limit"),
            ));
        }
        for op in &converted {
            if let MapModeOp::AddWay { nodes, .. } = op
                && nodes.len() > MAX_MAP_MODE_WAY_NODES
            {
                return Err(AgentError::new(
                    AgentErrorCode::InvalidParams,
                    format!(
                        "a way has {} nodes, over the {MAX_MAP_MODE_WAY_NODES} limit",
                        nodes.len()
                    ),
                ));
            }
        }
        let report = self
            .editor
            .apply_map_mode_ops(&converted)
            .map_err(|EditError(message)| AgentError::new(AgentErrorCode::Refused, message))?;
        let is_edit = !(report.nodes_added.is_empty()
            && report.ways_added.is_empty()
            && report.ways_changed.is_empty()
            && report.tags_changed.is_empty()
            && report.members_changed.is_empty()
            && report.deleted.is_empty());
        let mut selection_changes = Vec::new();
        for change in &report.selection {
            match change {
                MapModeSelectionOp::Select(primitive) => {
                    selection_changes.push(*primitive);
                    if !self.selection.contains(primitive) {
                        self.selection.push(*primitive);
                    }
                }
                MapModeSelectionOp::Clear => {
                    selection_changes.clear();
                    self.selection.clear();
                }
            }
        }
        let data = self.data().clone();
        self.selection
            .retain(|primitive| primitive_is_live(&data, *primitive));
        for message in &report.messages {
            self.messages.push(message.clone());
        }
        if self.messages.len() > 256 {
            let excess = self.messages.len() - 256;
            self.messages.drain(..excess);
        }
        if is_edit || !selection_changes.is_empty() {
            self.bump();
            if is_edit {
                self.record(
                    "edit",
                    format!(
                        "{} nodes, {} ways added",
                        report.nodes_added.len(),
                        report.ways_added.len()
                    ),
                );
            } else {
                self.record("selection", format!("{} selected", self.selection.len()));
            }
        }
        Ok(EditReply {
            nodes_added: report.nodes_added,
            ways_added: report.ways_added,
            ways_changed: report.ways_changed,
            tags_changed: report
                .tags_changed
                .iter()
                .map(|primitive| AgentPrimitiveId::from_primitive(*primitive))
                .collect(),
            members_changed: report.members_changed,
            deleted: report
                .deleted
                .iter()
                .map(|primitive| AgentPrimitiveId::from_primitive(*primitive))
                .collect(),
            selection: self
                .selection
                .iter()
                .map(|primitive| AgentPrimitiveId::from_primitive(*primitive))
                .collect(),
            messages: report.messages,
            status: if is_edit { "applied" } else { "unchanged" }.to_owned(),
            revision: self.revision,
        })
    }

    // ------------------------------------------------------------ undo/redo

    fn undo(&mut self, _params: Value) -> Result<Value, AgentError> {
        let label = self.editor.undo_label().map(str::to_owned);
        let changed = self.editor.undo();
        if changed {
            self.bump();
            self.record("undo", label.clone().unwrap_or_else(|| "undo".to_owned()));
            self.retain_selection();
        }
        Ok(json!(self.history_reply(changed, label)))
    }

    fn redo(&mut self, _params: Value) -> Result<Value, AgentError> {
        let label = self.editor.redo_label().map(str::to_owned);
        let changed = self.editor.redo();
        if changed {
            self.bump();
            self.record("redo", label.clone().unwrap_or_else(|| "redo".to_owned()));
            self.retain_selection();
        }
        Ok(json!(self.history_reply(changed, label)))
    }

    fn history_reply(&self, changed: bool, label: Option<String>) -> HistoryReply {
        HistoryReply {
            changed,
            label,
            revision: self.revision,
            can_undo: self.editor.can_undo(),
            can_redo: self.editor.can_redo(),
            selection: self
                .selection
                .iter()
                .map(|primitive| AgentPrimitiveId::from_primitive(*primitive))
                .collect(),
        }
    }

    fn retain_selection(&mut self) {
        let data = self.data().clone();
        self.selection
            .retain(|primitive| primitive_is_live(&data, *primitive));
    }

    // ------------------------------------------------------------ save/open

    fn save(&mut self, params: Value) -> Result<Value, AgentError> {
        let request: SaveRequest = parse_params(params)?;
        let target = match request.path {
            Some(path) => self.allowed_write_path(Path::new(&path))?,
            None => self.path.clone().ok_or_else(|| {
                AgentError::new(
                    AgentErrorCode::InvalidParams,
                    "no file is open: pass a path or open a file first",
                )
            })?,
        };
        formats::write_osm_file(&target, self.data()).map_err(|error| {
            AgentError::new(
                AgentErrorCode::Internal,
                format!("cannot save {}: {error}", target.display()),
            )
        })?;
        let bytes = std::fs::metadata(&target).map(|meta| meta.len() as usize).unwrap_or(0);
        let display = target.display().to_string();
        self.path = Some(target.clone());
        self.opened.insert(target);
        self.saved_revision = self.revision;
        self.record("save", display.clone());
        Ok(json!(SaveReply {
            path: display,
            bytes,
            revision: self.revision,
        }))
    }

    fn open(&mut self, params: Value) -> Result<Value, AgentError> {
        let request: OpenRequest = parse_params(params)?;
        let path = checked_existing_path(Path::new(&request.path))?;
        let data = formats::read_osm_file(&path).map_err(|error| {
            AgentError::new(
                if error.kind() == std::io::ErrorKind::NotFound {
                    AgentErrorCode::NotFound
                } else {
                    AgentErrorCode::BadRequest
                },
                format!("cannot open {}: {error}", path.display()),
            )
        })?;
        let nodes = data.nodes.values().filter(|node| !node.deleted).count();
        let ways = data.ways.values().filter(|way| !way.deleted).count();
        let relations = data
            .relations
            .values()
            .filter(|relation| !relation.deleted)
            .count();
        if let Some(bounds) = data.bounds {
            self.view = AgentView::fit_bounds(AgentBounds::from_model(bounds));
        }
        self.editor = Editor::from_data(data);
        self.selection.clear();
        self.path = Some(path.clone());
        self.opened.insert(path.clone());
        self.bump();
        self.saved_revision = self.revision;
        self.record("open", path.display().to_string());
        Ok(json!(OpenReply {
            path: path.display().to_string(),
            nodes,
            ways,
            relations,
            revision: self.revision,
            view: ViewState::from(self.view),
        }))
    }

    /// Resolves a save target: an opened path, or a new file under the
    /// allowed write directory.
    fn allowed_write_path(&self, path: &Path) -> Result<PathBuf, AgentError> {
        if path.as_os_str().is_empty() {
            return Err(AgentError::new(
                AgentErrorCode::InvalidParams,
                "the path must not be empty",
            ));
        }
        if path.components().any(|part| part == Component::ParentDir) {
            return Err(AgentError::new(
                AgentErrorCode::PathNotAllowed,
                format!("{} contains a `..` component", path.display()),
            ));
        }
        let target = absolute_lexical(path)?;
        if self.opened.contains(&target) {
            return Ok(target);
        }
        let Some(dir) = &self.write_dir else {
            return Err(AgentError::new(
                AgentErrorCode::PathNotAllowed,
                format!(
                    "{} was not opened by this session and no write directory is allowed",
                    target.display()
                ),
            ));
        };
        let dir = std::fs::canonicalize(dir).map_err(|error| {
            AgentError::new(
                AgentErrorCode::PathNotAllowed,
                format!("cannot resolve the write directory {}: {error}", dir.display()),
            )
        })?;
        // Resolve the parent so a symlink cannot point outside the directory.
        let parent = target.parent().unwrap_or(Path::new("/"));
        let resolved_parent = std::fs::canonicalize(parent).map_err(|error| {
            AgentError::new(
                AgentErrorCode::PathNotAllowed,
                format!("cannot resolve {}: {error}", parent.display()),
            )
        })?;
        let resolved = resolved_parent.join(
            target
                .file_name()
                .ok_or_else(|| {
                    AgentError::new(AgentErrorCode::InvalidParams, "the path names no file")
                })?,
        );
        if !resolved.starts_with(&dir) {
            return Err(AgentError::new(
                AgentErrorCode::PathNotAllowed,
                format!(
                    "{} is outside the allowed write directory {}",
                    resolved.display(),
                    dir.display()
                ),
            ));
        }
        Ok(resolved)
    }

    // ----------------------------------------------------------------- view

    fn view_command(&mut self, params: Value) -> Result<Value, AgentError> {
        let request: ViewRequest = parse_params(params)?;
        self.apply_view(&request)?;
        Ok(json!(ViewReply {
            view: ViewState::from(self.view),
            revision: self.revision,
        }))
    }

    pub fn apply_view(&mut self, request: &ViewRequest) -> Result<(), AgentError> {
        let previous = self.view;
        if let Some(bbox) = request.bbox {
            if !bbox.is_valid() {
                return Err(AgentError::new(
                    AgentErrorCode::InvalidParams,
                    "bbox must be a valid WGS84 box with min <= max",
                ));
            }
            self.view = AgentView::fit_bounds(bbox);
        } else if request.selection {
            let points = self
                .selection
                .iter()
                .flat_map(|primitive| primitive_points(self.data(), *primitive))
                .collect::<Vec<_>>();
            let bounds = AgentBounds::from_points(points).ok_or_else(|| {
                AgentError::new(
                    AgentErrorCode::InvalidParams,
                    "the selection has no geometry to frame",
                )
            })?;
            self.view = AgentView::fit_bounds(bounds);
        } else {
            let center = request.center.unwrap_or(self.view.center);
            if !center.valid() {
                return Err(AgentError::new(
                    AgentErrorCode::InvalidParams,
                    "center must be a WGS84 lat/lon pair",
                ));
            }
            let zoom = request.zoom.unwrap_or(self.view.zoom);
            if !zoom.is_finite() || !(0.0..=MAX_ZOOM).contains(&zoom) {
                return Err(AgentError::new(
                    AgentErrorCode::InvalidParams,
                    format!("zoom must be between 0 and {MAX_ZOOM}"),
                ));
            }
            self.view = AgentView::new(center, zoom);
        }
        if self.view != previous {
            self.bump();
            self.record("view", format!("{} at zoom {}", self.view.center.lat, self.view.zoom));
        }
        Ok(())
    }

    // --------------------------------------------------------------- search

    fn search(&mut self, params: Value) -> Result<Value, AgentError> {
        let request: SearchRequest = parse_params(params)?;
        let query = SearchQuery::parse(&request.query).map_err(|error| {
            AgentError::new(AgentErrorCode::InvalidParams, format!("bad search query: {error}"))
        })?;
        let limit = page_limit(request.limit)?;
        let all = query.select(self.data(), &self.selection);
        let total = all.len();
        let ids: Vec<AgentPrimitiveId> = all
            .iter()
            .take(limit)
            .map(|primitive| AgentPrimitiveId::from_primitive(*primitive))
            .collect();
        if request.select {
            self.selection = all.iter().take(limit).copied().collect();
            self.bump();
            self.record("selection", format!("{} selected", self.selection.len()));
        }
        Ok(json!(SearchReply {
            ids,
            total,
            truncated: total > limit,
            selected: request.select,
        }))
    }

    // ------------------------------------------------------------- validate

    fn validate(&mut self, _params: Value) -> Result<Value, AgentError> {
        Ok(json!(self.validate_reply()))
    }

    pub fn validate_reply(&self) -> ValidateReply {
        let errors = crate::validation::validate(self.data());
        let total = errors.len();
        let mut by_severity: BTreeMap<String, usize> = BTreeMap::new();
        let mut ids: BTreeSet<AgentPrimitiveId> = BTreeSet::new();
        let mut findings = Vec::new();
        for error in errors.iter().take(MAX_OBJECT_LIMIT) {
            let severity = severity_name(error.severity);
            *by_severity.entry(severity.clone()).or_default() += 1;
            let primitives: Vec<AgentPrimitiveId> = error
                .primitives
                .iter()
                .map(|primitive| AgentPrimitiveId::new(validation_kind(*primitive), primitive.id()))
                .collect();
            for primitive in &primitives {
                ids.insert(primitive.clone());
            }
            findings.push(AgentFinding {
                test: error.test.to_owned(),
                message: error.message.clone(),
                description: error.description.clone(),
                severity,
                primitives,
                fixes: error.fixes.len(),
            });
        }
        ValidateReply {
            findings,
            total,
            truncated: total > MAX_OBJECT_LIMIT,
            by_severity,
            ids: ids.into_iter().collect(),
        }
    }

    // ----------------------------------------------------------- screenshot

    fn screenshot(&mut self, params: Value) -> Result<Value, AgentError> {
        let request: ScreenshotRequest = parse_params(params)?;
        self.render_screenshot(&request).map(|reply| json!(reply))
    }

    /// Renders the current document through the installed renderer.
    pub fn render_screenshot(
        &mut self,
        request: &ScreenshotRequest,
    ) -> Result<ScreenshotReply, AgentError> {
        let width = request.width.unwrap_or(DEFAULT_SCREENSHOT_SIZE.0);
        let height = request.height.unwrap_or(DEFAULT_SCREENSHOT_SIZE.1);
        if width == 0 || height == 0 || width > MAX_SCREENSHOT_SIDE || height > MAX_SCREENSHOT_SIDE
        {
            return Err(AgentError::new(
                AgentErrorCode::InvalidParams,
                format!(
                    "width and height must be 1..={MAX_SCREENSHOT_SIDE}, got {width}x{height}"
                ),
            ));
        }
        let data = self.data().clone();
        let view = self.view;
        let selection = self.selection.clone();
        let Some(renderer) = self.renderer.as_mut() else {
            return Err(AgentError::new(
                AgentErrorCode::Unavailable,
                "screenshot needs a renderer; this headless session has none",
            ));
        };
        let png = renderer
            .render_png(&data, &view, &selection, width, height)
            .map_err(|error| {
                AgentError::new(
                    AgentErrorCode::Internal,
                    format!("cannot render the screenshot: {error}"),
                )
            })?;
        let bytes = png.len();
        Ok(ScreenshotReply {
            png_base64: base64(&png),
            width,
            height,
            bytes,
        })
    }

    // --------------------------------------------------------------- imagery

    fn imagery(&mut self, params: Value) -> Result<Value, AgentError> {
        let request: ImageryRequest = parse_params(params)?;
        self.apply_imagery(&request).map(|reply| json!(reply))
    }

    pub fn apply_imagery(&mut self, request: &ImageryRequest) -> Result<ImageryReply, AgentError> {
        match request {
            ImageryRequest::Add {
                url,
                name,
                opacity,
                offset,
            } => {
                check_imagery_url(url)?;
                let opacity = check_opacity(opacity.unwrap_or(1.0))?;
                let offset = check_offset(offset.unwrap_or((0.0, 0.0)))?;
                let id = self.next_imagery_id;
                self.next_imagery_id += 1;
                let layer_id = self.next_layer_id;
                self.next_layer_id += 1;
                self.imagery.push(ImageryState {
                    id,
                    layer_id,
                    name: name.clone().unwrap_or_else(|| format!("Imagery {id}")),
                    url: url.clone(),
                    opacity,
                    offset,
                    visible: true,
                });
                if self.active_imagery.is_none() {
                    self.active_imagery = Some(id);
                }
                self.bump();
                self.record("imagery", format!("added {url}"));
            }
            ImageryRequest::List => {}
            ImageryRequest::Set {
                id,
                opacity,
                offset,
                visible,
            } => {
                let layer = self.imagery.iter_mut().find(|layer| layer.id == *id).ok_or_else(
                    || {
                        AgentError::new(
                            AgentErrorCode::NotFound,
                            format!("no imagery layer {id}"),
                        )
                    },
                )?;
                if let Some(opacity) = opacity {
                    layer.opacity = check_opacity(*opacity)?;
                }
                if let Some(offset) = offset {
                    layer.offset = check_offset(*offset)?;
                }
                if let Some(visible) = visible {
                    layer.visible = *visible;
                }
                self.bump();
                self.record("imagery", format!("changed imagery {id}"));
            }
            ImageryRequest::Activate { id } => {
                if let Some(id) = id {
                    if !self.imagery.iter().any(|layer| layer.id == *id) {
                        return Err(AgentError::new(
                            AgentErrorCode::NotFound,
                            format!("no imagery layer {id}"),
                        ));
                    }
                    self.active_imagery = Some(*id);
                } else {
                    self.active_imagery = None;
                }
                self.bump();
                self.record("imagery", "activated an imagery layer");
            }
            ImageryRequest::Remove { id } => {
                let before = self.imagery.len();
                self.imagery.retain(|layer| layer.id != *id);
                if self.imagery.len() == before {
                    return Err(AgentError::new(
                        AgentErrorCode::NotFound,
                        format!("no imagery layer {id}"),
                    ));
                }
                if self.active_imagery == Some(*id) {
                    self.active_imagery = self.imagery.first().map(|layer| layer.id);
                }
                self.bump();
                self.record("imagery", format!("removed imagery {id}"));
            }
        }
        Ok(ImageryReply {
            layers: self.imagery_reply(),
            active: self.active_imagery,
            revision: self.revision,
        })
    }

    fn imagery_reply(&self) -> Vec<ImageryLayerInfo> {
        self.imagery
            .iter()
            .map(|layer| ImageryLayerInfo {
                id: layer.id,
                name: layer.name.clone(),
                url: layer.url.clone(),
                opacity: layer.opacity,
                offset_x: layer.offset.0,
                offset_y: layer.offset.1,
                visible: layer.visible,
                active: self.active_imagery == Some(layer.id),
            })
            .collect()
    }

    // ---------------------------------------------------------------- events

    fn events(&mut self, params: Value) -> Result<Value, AgentError> {
        let request: EventsRequest = parse_params(params)?;
        let since = request.since.unwrap_or(0);
        let limit = request.limit.unwrap_or(100).min(MAX_EVENT_LOG);
        let events = self.events_since(since, limit);
        let timed_out = request.wait.unwrap_or(0) > 0 && events.is_empty();
        Ok(json!(EventsReply {
            revision: self.revision,
            events,
            // Without a transport that can wait, a wait is reported as expired.
            timed_out,
        }))
    }

    // --------------------------------------------------------------- helpers

    /// A short, transcript-friendly label for this session.
    pub fn label(&self) -> String {
        self.path
            .as_deref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "untitled".to_owned())
    }

    /// Milliseconds since the Unix epoch when the session started.
    pub fn started_millis(&self) -> u64 {
        self.started_millis
    }
}

impl std::fmt::Debug for AgentSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentSession")
            .field("path", &self.path)
            .field("revision", &self.revision)
            .field("selection", &self.selection.len())
            .finish_non_exhaustive()
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn parse_params<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, AgentError> {
    let params = if params.is_null() { json!({}) } else { params };
    serde_json::from_value(params).map_err(|error| {
        AgentError::new(
            AgentErrorCode::InvalidParams,
            format!("bad parameters: {error}"),
        )
    })
}

fn page_limit(limit: Option<usize>) -> Result<usize, AgentError> {
    let limit = limit.unwrap_or(DEFAULT_OBJECT_LIMIT);
    if limit == 0 || limit > MAX_OBJECT_LIMIT {
        return Err(AgentError::new(
            AgentErrorCode::InvalidParams,
            format!("limit must be 1..={MAX_OBJECT_LIMIT}, got {limit}"),
        ));
    }
    Ok(limit)
}

fn primitive_is_live(data: &DataSet, primitive: Primitive) -> bool {
    match primitive {
        Primitive::Node(id) => data.node(id).is_some_and(|node| !node.deleted),
        Primitive::Way(id) => data.way(id).is_some_and(|way| !way.deleted),
        Primitive::Relation(id) => data.relation(id).is_some_and(|relation| !relation.deleted),
    }
}

fn primitive_points(data: &DataSet, primitive: Primitive) -> Vec<LatLon> {
    match primitive {
        Primitive::Node(id) => data
            .node(id)
            .filter(|node| !node.deleted)
            .map(|node| vec![LatLon::new(node.lat, node.lon)])
            .unwrap_or_default(),
        Primitive::Way(id) => data
            .way(id)
            .filter(|way| !way.deleted)
            .map(|way| {
                way.nodes
                    .iter()
                    .filter_map(|node| data.node(*node))
                    .filter(|node| !node.deleted)
                    .map(|node| LatLon::new(node.lat, node.lon))
                    .collect()
            })
            .unwrap_or_default(),
        Primitive::Relation(id) => data
            .relation(id)
            .filter(|relation| !relation.deleted)
            .map(|relation| {
                relation
                    .members
                    .iter()
                    .flat_map(|member| {
                        let primitive = match member.kind.as_str() {
                            "way" => Primitive::Way(member.id),
                            "relation" => Primitive::Relation(member.id),
                            _ => Primitive::Node(member.id),
                        };
                        // One level of members keeps a cyclic relation bounded.
                        if matches!(primitive, Primitive::Relation(_)) {
                            Vec::new()
                        } else {
                            primitive_points(data, primitive)
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn primitive_bounds(data: &DataSet, primitive: Primitive) -> Option<AgentBounds> {
    AgentBounds::from_points(primitive_points(data, primitive))
}

fn validation_kind(primitive: crate::validation::Primitive) -> &'static str {
    match primitive {
        crate::validation::Primitive::Node(_) => "node",
        crate::validation::Primitive::Way(_) => "way",
        crate::validation::Primitive::Relation(_) => "relation",
    }
}

fn severity_name(severity: crate::validation::Severity) -> String {
    match severity {
        crate::validation::Severity::Error => "error",
        crate::validation::Severity::Warning => "warning",
        crate::validation::Severity::Other => "other",
    }
    .to_owned()
}

/// Resolves a path that must already exist, rejecting `..` components.
pub fn checked_existing_path(path: &Path) -> Result<PathBuf, AgentError> {
    if path.as_os_str().is_empty() {
        return Err(AgentError::new(
            AgentErrorCode::InvalidParams,
            "the path must not be empty",
        ));
    }
    if path.components().any(|part| part == Component::ParentDir) {
        return Err(AgentError::new(
            AgentErrorCode::PathNotAllowed,
            format!("{} contains a `..` component", path.display()),
        ));
    }
    let absolute = absolute_lexical(path)?;
    let canonical = std::fs::canonicalize(&absolute).map_err(|error| {
        AgentError::new(
            if error.kind() == std::io::ErrorKind::NotFound {
                AgentErrorCode::NotFound
            } else {
                AgentErrorCode::BadRequest
            },
            format!("cannot resolve {}: {error}", path.display()),
        )
    })?;
    if !canonical.is_file() {
        return Err(AgentError::new(
            AgentErrorCode::NotFound,
            format!("{} is not a file", canonical.display()),
        ));
    }
    Ok(canonical)
}

/// Makes `path` absolute against the current directory without touching the
/// filesystem, then normalizes `.` components.
fn absolute_lexical(path: &Path) -> Result<PathBuf, AgentError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| {
                AgentError::new(
                    AgentErrorCode::Internal,
                    format!("cannot read the current directory: {error}"),
                )
            })?
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(AgentError::new(
                    AgentErrorCode::PathNotAllowed,
                    format!("{} contains a `..` component", path.display()),
                ));
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

fn check_imagery_url(url: &str) -> Result<(), AgentError> {
    if url.len() > MAX_IMAGERY_URL_BYTES {
        return Err(AgentError::new(
            AgentErrorCode::InvalidParams,
            format!("the URL is {} bytes, over the {MAX_IMAGERY_URL_BYTES} byte limit", url.len()),
        ));
    }
    if url.chars().any(char::is_control) || url.chars().any(char::is_whitespace) {
        return Err(AgentError::new(
            AgentErrorCode::InvalidParams,
            "the URL contains whitespace or a control character",
        ));
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(AgentError::new(
            AgentErrorCode::InvalidParams,
            "the imagery URL must be http:// or https://",
        ));
    }
    Ok(())
}

fn check_opacity(opacity: f64) -> Result<f64, AgentError> {
    if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
        return Err(AgentError::new(
            AgentErrorCode::InvalidParams,
            format!("opacity must be between 0 and 1, got {opacity}"),
        ));
    }
    Ok(opacity)
}

fn check_offset(offset: (f64, f64)) -> Result<(f64, f64), AgentError> {
    if !offset.0.is_finite() || !offset.1.is_finite() || offset.0.abs() > 360.0 || offset.1.abs() > 360.0
    {
        return Err(AgentError::new(
            AgentErrorCode::InvalidParams,
            "the imagery offset must be a finite pair within ±360",
        ));
    }
    Ok(offset)
}

/// Standard base64 with padding, so a PNG fits in a JSON string.
pub fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[(triple >> 18) as usize & 63] as char);
        out.push(ALPHABET[(triple >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(triple >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[triple as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Node;

    fn sample() -> AgentSession {
        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 52.5, 13.4));
        data.insert_node(Node::new(2, 52.5001, 13.4001));
        let mut session = AgentSession::from_data(data);
        session.editor_mut().add_way(&[1, 2]).unwrap();
        session
    }

    fn call(session: &mut AgentSession, method: &str, params: Value) -> Value {
        let response = session.call(method, params);
        assert!(
            response.is_ok(),
            "{method} failed: {:?}",
            response.error
        );
        response.result.unwrap()
    }

    #[test]
    fn state_reports_the_layer_view_and_selection() {
        let mut session = sample();
        let state: StateReply =
            serde_json::from_value(call(&mut session, "state", json!({}))).unwrap();
        assert_eq!(state.api, AGENT_API_VERSION);
        assert_eq!(state.layers.len(), 1);
        assert_eq!(state.layers[0].kind, "data");
        assert_eq!(state.layers[0].count, 3);
        assert_eq!(state.active_layer, 1);
        assert!(state.view.zoom > 0.0);
        assert!(!state.dirty);
        assert!(state.can_undo, "the sample session added a way");
    }

    #[test]
    fn objects_filter_by_ids_selection_bbox_and_page() {
        let mut session = sample();
        let reply: ObjectsReply = serde_json::from_value(call(
            &mut session,
            "objects",
            json!({"ids": ["node/1", "way/-1"]}),
        ))
        .unwrap();
        assert_eq!(reply.nodes.len(), 1);
        assert_eq!(reply.ways.len(), 1);
        assert_eq!(reply.total, 2);
        assert!(!reply.truncated);

        let reply: ObjectsReply = serde_json::from_value(call(
            &mut session,
            "objects",
            json!({"bbox": {"min_lat": 52.4, "min_lon": 13.3, "max_lat": 52.6, "max_lon": 13.5}}),
        ))
        .unwrap();
        assert_eq!(reply.total, 3);

        let reply: ObjectsReply = serde_json::from_value(call(
            &mut session,
            "objects",
            json!({"limit": 1, "offset": 1}),
        ))
        .unwrap();
        assert_eq!(reply.returned, 1);
        assert!(reply.truncated);
        assert_eq!(reply.next_offset, Some(2));

        call(&mut session, "edit", json!({"ops": [{"op": "select", "type": "node", "id": 1}]}));
        let reply: ObjectsReply = serde_json::from_value(call(
            &mut session,
            "objects",
            json!({"selection": true}),
        ))
        .unwrap();
        assert_eq!(reply.total, 1);
        assert_eq!(reply.nodes[0].id, 1);
    }

    #[test]
    fn objects_reject_a_bad_id_and_an_inverted_bbox() {
        let mut session = sample();
        let response = session.call("objects", json!({"ids": ["banana"]}));
        assert_eq!(response.error.unwrap().code, AgentErrorCode::InvalidParams);
        let response = session.call(
            "objects",
            json!({"bbox": {"min_lat": 2.0, "min_lon": 0.0, "max_lat": 1.0, "max_lon": 1.0}}),
        );
        assert_eq!(response.error.unwrap().code, AgentErrorCode::InvalidParams);
    }

    #[test]
    fn edit_adds_one_building_as_one_undo_step() {
        let mut session = sample();
        let before = session.revision();
        let reply: EditReply = serde_json::from_value(call(
            &mut session,
            "edit",
            json!({"ops": [
                {"op": "add_way",
                 "nodes": [
                    {"lat": 52.51, "lon": 13.41},
                    {"lat": 52.51, "lon": 13.411},
                    {"lat": 52.511, "lon": 13.411},
                    {"lat": 52.51, "lon": 13.41}
                 ],
                 "tags": {"building": "yes"},
                 "select": true}
            ]}),
        ))
        .unwrap();
        assert_eq!(reply.ways_added.len(), 1);
        assert_eq!(reply.nodes_added.len(), 3, "the closing coordinate reuses node 1");
        assert_eq!(reply.status, "applied");
        assert_eq!(reply.selection.len(), 1);
        assert_eq!(reply.revision, before + 1);
        let way = session.data().way(reply.ways_added[0]).unwrap();
        assert_eq!(way.tags.get("building"), Some("yes"));

        let undo: HistoryReply =
            serde_json::from_value(call(&mut session, "undo", json!({}))).unwrap();
        assert!(undo.changed);
        assert!(session.data().way(reply.ways_added[0]).is_none());
        let redo: HistoryReply =
            serde_json::from_value(call(&mut session, "redo", json!({}))).unwrap();
        assert!(redo.changed);
        assert!(session.data().way(reply.ways_added[0]).is_some());
    }

    #[test]
    fn a_refused_edit_changes_nothing() {
        let mut session = sample();
        let revision = session.revision();
        let data_revision = session.editor().revision();
        let response = session.call(
            "edit",
            json!({"ops": [
                {"op": "add_node", "lat": 1.0, "lon": 2.0},
                {"op": "add_way", "nodes": [{"ref": "missing"}]}
            ]}),
        );
        let error = response.error.unwrap();
        assert_eq!(error.code, AgentErrorCode::Refused);
        assert!(error.message.contains("unknown ref"));
        assert_eq!(session.revision(), revision);
        assert_eq!(session.editor().revision(), data_revision);
        assert!(session.editor().can_undo(), "only the sample's way is in history");
        assert_eq!(session.editor().undo_len(), 1);
    }

    #[test]
    fn an_out_of_range_coordinate_is_refused() {
        let mut session = sample();
        let response = session.call(
            "edit",
            json!({"ops": [{"op": "add_node", "lat": 91.0, "lon": 0.0}]}),
        );
        let error = response.error.unwrap();
        assert_eq!(error.code, AgentErrorCode::Refused);
        assert!(error.message.contains("invalid node coordinate"));
    }

    #[test]
    fn selection_ops_do_not_add_an_undo_step() {
        let mut session = sample();
        let undo_len = session.editor().undo_len();
        let reply: EditReply = serde_json::from_value(call(
            &mut session,
            "edit",
            json!({"ops": [
                {"op": "select", "type": "node", "id": 1},
                {"op": "message", "text": "hello"}
            ]}),
        ))
        .unwrap();
        assert_eq!(reply.status, "unchanged");
        assert_eq!(reply.messages, vec!["hello"]);
        assert_eq!(session.editor().undo_len(), undo_len);
        assert_eq!(session.selection(), &[Primitive::Node(1)]);
    }

    #[test]
    fn save_and_open_round_trip_inside_a_temp_dir() {
        let dir = std::env::temp_dir().join(format!("rosm-agent-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("map.osm");
        let mut session = sample().with_write_dir(&dir);
        let saved: SaveReply = serde_json::from_value(call(
            &mut session,
            "save",
            json!({"path": file.to_str().unwrap()}),
        ))
        .unwrap();
        assert!(saved.bytes > 0);
        assert!(!session.is_dirty());

        let mut other = AgentSession::from_data(DataSet::default());
        let opened: OpenReply = serde_json::from_value(call(
            &mut other,
            "open",
            json!({"path": file.to_str().unwrap()}),
        ))
        .unwrap();
        assert_eq!(opened.ways, 1);
        assert_eq!(other.data().ways.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_outside_the_write_dir_is_refused() {
        let mut session = sample().with_write_dir(std::env::temp_dir());
        let response = session.call("save", json!({"path": "/etc/rosm-agent-test.osm"}));
        assert_eq!(
            response.error.unwrap().code,
            AgentErrorCode::PathNotAllowed
        );
    }

    #[test]
    fn open_rejects_parent_components_and_missing_files() {
        let mut session = sample();
        let response = session.call("open", json!({"path": "../map.osm"}));
        assert_eq!(
            response.error.unwrap().code,
            AgentErrorCode::PathNotAllowed
        );
        let response = session.call("open", json!({"path": "/nonexistent/rosm.osm"}));
        assert_eq!(response.error.unwrap().code, AgentErrorCode::NotFound);
    }

    #[test]
    fn view_sets_center_and_fits_bounds_and_selection() {
        let mut session = sample();
        let reply: ViewReply = serde_json::from_value(call(
            &mut session,
            "view",
            json!({"center": {"lat": 10.0, "lon": 20.0}, "zoom": 8}),
        ))
        .unwrap();
        assert_eq!(reply.view.center, LatLon::new(10.0, 20.0));
        assert_eq!(reply.view.zoom, 8.0);

        let reply: ViewReply = serde_json::from_value(call(
            &mut session,
            "view",
            json!({"bbox": {"min_lat": 52.5, "min_lon": 13.4, "max_lat": 52.6, "max_lon": 13.5}}),
        ))
        .unwrap();
        assert!((reply.view.center.lat - 52.55).abs() < 1e-9);

        call(&mut session, "edit", json!({"ops": [{"op": "select", "type": "node", "id": 1}]}));
        let reply: ViewReply =
            serde_json::from_value(call(&mut session, "view", json!({"selection": true})))
                .unwrap();
        assert!((reply.view.center.lat - 52.5).abs() < 1e-9);

        let response = session.call("view", json!({"zoom": 99}));
        assert_eq!(response.error.unwrap().code, AgentErrorCode::InvalidParams);
    }

    #[test]
    fn search_returns_ids_and_can_replace_the_selection() {
        let mut session = sample();
        let reply: SearchReply = serde_json::from_value(call(
            &mut session,
            "search",
            json!({"query": "type:node", "select": true}),
        ))
        .unwrap();
        assert_eq!(reply.total, 2);
        assert_eq!(session.selection().len(), 2);
        assert_eq!(reply.ids[0], AgentPrimitiveId::new("node", 1));
        let response = session.call("search", json!({"query": "type:"}));
        assert_eq!(response.error.unwrap().code, AgentErrorCode::InvalidParams);
    }

    #[test]
    fn validate_lists_findings_with_ids() {
        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 52.5, 13.4));
        let mut session = AgentSession::from_data(data);
        let reply: ValidateReply =
            serde_json::from_value(call(&mut session, "validate", json!({}))).unwrap();
        assert!(reply.total >= 1);
        assert!(reply.ids.iter().any(|id| id.id == 1));
    }

    #[test]
    fn events_are_revision_stamped_and_filterable() {
        let mut session = sample();
        let first = session.revision();
        call(&mut session, "edit", json!({"ops": [{"op": "add_node", "lat": 1.0, "lon": 2.0}]}));
        call(&mut session, "view", json!({"zoom": 7}));
        let events: EventsReply =
            serde_json::from_value(call(&mut session, "events", json!({"since": first}))).unwrap();
        assert_eq!(events.events.len(), 2);
        assert_eq!(events.events[0].kind, "edit");
        assert_eq!(events.events[1].kind, "view");
        assert!(events.events[0].revision > first);
    }

    #[test]
    fn imagery_adds_sets_activates_and_removes() {
        let mut session = sample();
        let reply: ImageryReply = serde_json::from_value(call(
            &mut session,
            "imagery",
            json!({"action": "add", "url": "https://tile.example/{z}/{x}/{y}.png", "name": "Demo"}),
        ))
        .unwrap();
        assert_eq!(reply.layers.len(), 1);
        assert_eq!(reply.active, Some(1));
        let id = reply.layers[0].id;
        let reply: ImageryReply = serde_json::from_value(call(
            &mut session,
            "imagery",
            json!({"action": "set", "id": id, "opacity": 0.5, "offset": [10.0, -2.0]}),
        ))
        .unwrap();
        assert_eq!(reply.layers[0].opacity, 0.5);
        let reply: ImageryReply =
            serde_json::from_value(call(&mut session, "imagery", json!({"action": "list"})))
                .unwrap();
        assert_eq!(reply.layers.len(), 1);
        let state: StateReply =
            serde_json::from_value(call(&mut session, "state", json!({}))).unwrap();
        assert_eq!(state.layers.len(), 2);
        assert_eq!(state.active_imagery, Some(id));
        let response = session.call(
            "imagery",
            json!({"action": "add", "url": "file:///etc/passwd"}),
        );
        assert_eq!(response.error.unwrap().code, AgentErrorCode::InvalidParams);
        let reply: ImageryReply = serde_json::from_value(call(
            &mut session,
            "imagery",
            json!({"action": "remove", "id": id}),
        ))
        .unwrap();
        assert!(reply.layers.is_empty());
        assert_eq!(reply.active, None);
    }

    struct FakeRenderer;

    impl AgentRenderer for FakeRenderer {
        fn render_png(
            &mut self,
            data: &DataSet,
            view: &AgentView,
            selection: &[Primitive],
            width: u32,
            height: u32,
        ) -> Result<Vec<u8>, String> {
            assert_eq!(width, 32);
            assert_eq!(height, 16);
            assert!(view.zoom > 0.0);
            Ok(vec![
                0x89, b'P', b'N', b'G', data.nodes.len() as u8, selection.len() as u8,
            ])
        }
    }

    #[test]
    fn screenshot_uses_the_renderer_or_reports_unavailable() {
        let mut session = sample();
        let response = session.call("screenshot", json!({}));
        assert_eq!(response.error.unwrap().code, AgentErrorCode::Unavailable);
        let mut session = sample().with_renderer(Box::new(FakeRenderer));
        let reply: ScreenshotReply = serde_json::from_value(call(
            &mut session,
            "screenshot",
            json!({"width": 32, "height": 16}),
        ))
        .unwrap();
        assert_eq!(reply.width, 32);
        assert_eq!(reply.bytes, 6);
        assert_eq!(reply.png_base64, base64(&[0x89, b'P', b'N', b'G', 2, 0]));
        let response = session.call("screenshot", json!({"width": 0}));
        assert_eq!(response.error.unwrap().code, AgentErrorCode::InvalidParams);
    }

    #[test]
    fn unknown_methods_and_bad_params_are_structured_errors() {
        let mut session = sample();
        let response = session.call("teleport", json!({}));
        assert_eq!(response.error.unwrap().code, AgentErrorCode::UnknownMethod);
        let response = session.call("objects", json!({"limit": 0}));
        assert_eq!(response.error.unwrap().code, AgentErrorCode::InvalidParams);
        let response = session.call("objects", json!({"limit": "many"}));
        assert_eq!(response.error.unwrap().code, AgentErrorCode::InvalidParams);
    }

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn view_bounds_round_trip_through_fit() {
        let bounds = AgentBounds::new(52.4, 13.3, 52.6, 13.5);
        let view = AgentView::fit_bounds(bounds);
        let shown = view.bounds();
        assert!(shown.min_lat <= bounds.min_lat + 1e-9);
        assert!(shown.max_lat >= bounds.max_lat - 1e-9);
        assert!(shown.min_lon <= bounds.min_lon + 1e-9);
        assert!(shown.max_lon >= bounds.max_lon - 1e-9);
    }

    #[test]
    fn the_api_surface_is_documented() {
        for method in METHODS {
            let mut session = sample();
            let response = session.call(method, json!({}));
            assert_ne!(
                response.error.map(|error| error.code),
                Some(AgentErrorCode::UnknownMethod),
                "{method} is in METHODS but not dispatched"
            );
        }
    }
}
