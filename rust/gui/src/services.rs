//! OSM services: the API client and the download/upload dialogs.
//!
//! The dialogs are plain state (testable without a window); the operations on
//! [`RosmApp`] call the `rosm_core::api` client and apply the result through
//! the core editor, so a download or upload is undoable like any other edit.

use std::rc::Rc;

use rosm_core::api::gui::{ApiError, PrimitiveKind};
use rosm_core::api::{Bounds, Changeset, Note, OAuthToken, UploadConflict};
use rosm_core::model::DataSet;

use crate::app::RosmApp;
use crate::layers::{HttpTileFetcher, ImageryLayer};
use crate::map::MapView;
use crate::osm::PrimitiveRef;
use crate::settings::{RedirectListener, SavedSettings};

/// The OSM API refuses a bounding box larger than 0.25 square degrees.
pub const MAX_DOWNLOAD_AREA_DEG2: f64 = 0.25;

/// The largest remote-control `/import` response accepted (64 MiB).
pub const MAX_IMPORT_BYTES: usize = 64 * 1024 * 1024;

/// The tile template the download dialog's overview map uses.
pub const DOWNLOAD_TILE_URL: &str = "https://tile.openstreetmap.org/{z}/{x}/{y}.png";

/// The size of one download box in degrees, with the OSM API's limit as a
/// constant so the dialog and its tests share one definition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DownloadSize {
    pub width_deg: f64,
    pub height_deg: f64,
    pub area_deg2: f64,
}

impl DownloadSize {
    pub fn of(bounds: Bounds) -> Self {
        let width_deg = (bounds.max_lon - bounds.min_lon).max(0.0);
        let height_deg = (bounds.max_lat - bounds.min_lat).max(0.0);
        Self {
            width_deg,
            height_deg,
            area_deg2: width_deg * height_deg,
        }
    }

    pub fn is_too_large(self) -> bool {
        self.area_deg2 > MAX_DOWNLOAD_AREA_DEG2
    }

    /// The readout under the overview map.
    pub fn summary(self) -> String {
        format!(
            "{:.4}° wide × {:.4}° tall — {:.4} square degrees",
            self.width_deg, self.height_deg, self.area_deg2
        )
    }

    /// The warning shown (and the error stored) when the server's limit is
    /// exceeded. The OSM API also caps the returned node count, so a box at the
    /// area limit can still be refused by the server.
    pub fn warning(self) -> Option<String> {
        self.is_too_large().then(|| {
            format!(
                "This area is {:.4} square degrees; the OSM API allows at most \
                 {MAX_DOWNLOAD_AREA_DEG2:.2} (and about 50,000 nodes). Shrink the box, \
                 or press Download again to try anyway.",
                self.area_deg2
            )
        })
    }
}

/// Which corner of the download box a resize drag moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BBoxCorner {
    SouthWest,
    SouthEast,
    NorthWest,
    NorthEast,
}

/// What a drag on the download overview map does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BBoxDragMode {
    Pan,
    Move,
    Resize(BBoxCorner),
    /// Drag on the empty map draws a replacement bounding box.
    NewSelection,
}

/// An in-progress drag of the download box (or of the map).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BBoxDrag {
    pub mode: BBoxDragMode,
    pub start: Bounds,
    pub start_lat: f64,
    pub start_lon: f64,
}

/// The screen rectangle of `bounds` on the overview map.
pub fn bbox_screen_rect(map: &MapView, rect: egui::Rect, bounds: Bounds) -> egui::Rect {
    let a = map.screen_pos(rect, bounds.min_lat, bounds.min_lon);
    let b = map.screen_pos(rect, bounds.max_lat, bounds.max_lon);
    egui::Rect::from_two_pos(a, b)
}

/// Keyboard modifiers and pointer buttons that change what a drag on the
/// download overview map does. Plain dragging pans the map (a right-button
/// drag always pans); Shift draws a new box and Alt moves the existing one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DragModifiers {
    pub shift: bool,
    pub alt: bool,
    /// The drag started with the secondary (right) mouse button.
    pub secondary: bool,
}

/// What dragging from `pos` should do: a right-button drag or Alt pans the
/// map, a corner resizes the box, the inside moves it and anywhere outside
/// starts a new selection (replacing the old box).
pub fn bbox_drag_mode(
    map: &MapView,
    rect: egui::Rect,
    bounds: Bounds,
    pos: egui::Pos2,
    handle_radius: f32,
    modifiers: DragModifiers,
) -> BBoxDragMode {
    if modifiers.secondary || modifiers.alt {
        return BBoxDragMode::Pan;
    }
    if modifiers.shift {
        return BBoxDragMode::NewSelection;
    }
    let box_rect = bbox_screen_rect(map, rect, bounds);
    let corners = [
        (BBoxCorner::SouthWest, box_rect.left_bottom()),
        (BBoxCorner::SouthEast, box_rect.right_bottom()),
        (BBoxCorner::NorthWest, box_rect.left_top()),
        (BBoxCorner::NorthEast, box_rect.right_top()),
    ];
    if box_rect.contains(pos) {
        for (corner, point) in corners {
            if point.distance(pos) <= handle_radius {
                return BBoxDragMode::Resize(corner);
            }
        }
        return BBoxDragMode::Move;
    }
    BBoxDragMode::NewSelection
}

/// The box spanned by a new-selection drag from one coordinate to another.
pub fn drag_bounds(from_lat: f64, from_lon: f64, lat: f64, lon: f64) -> Bounds {
    Bounds::new(
        (from_lat.min(lat), from_lon.min(lon)),
        (from_lat.max(lat), from_lon.max(lon)),
    )
    .clamped()
}

/// Moves a download box by a latitude/longitude delta.
pub fn move_bounds(bounds: Bounds, dlat: f64, dlon: f64) -> Bounds {
    Bounds::new(
        (bounds.min_lat + dlat, bounds.min_lon + dlon),
        (bounds.max_lat + dlat, bounds.max_lon + dlon),
    )
    .clamped()
}

/// Moves one corner of a download box to the given coordinate, keeping the
/// opposite corner and a tiny minimum span so the box never collapses.
pub fn resize_bounds(bounds: Bounds, corner: BBoxCorner, lat: f64, lon: f64) -> Bounds {
    const MIN_SPAN: f64 = 1e-6;
    let mut bounds = bounds;
    let lat = lat.clamp(-90.0, 90.0);
    let lon = lon.clamp(-180.0, 180.0);
    match corner {
        BBoxCorner::SouthWest => {
            bounds.min_lat = lat.min(bounds.max_lat - MIN_SPAN);
            bounds.min_lon = lon.min(bounds.max_lon - MIN_SPAN);
        }
        BBoxCorner::SouthEast => {
            bounds.min_lat = lat.min(bounds.max_lat - MIN_SPAN);
            bounds.max_lon = lon.max(bounds.min_lon + MIN_SPAN);
        }
        BBoxCorner::NorthWest => {
            bounds.max_lat = lat.max(bounds.min_lat + MIN_SPAN);
            bounds.min_lon = lon.min(bounds.max_lon - MIN_SPAN);
        }
        BBoxCorner::NorthEast => {
            bounds.max_lat = lat.max(bounds.min_lat + MIN_SPAN);
            bounds.max_lon = lon.max(bounds.min_lon + MIN_SPAN);
        }
    }
    bounds.clamped()
}

/// Which tab of the download dialog is showing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DownloadTab {
    /// The OSM tile map with a draggable, resizable box.
    #[default]
    SlippyMap,
    /// A Nominatim place search plus a radius that becomes the bbox.
    Places,
    /// Direct bbox fields and a primitive id.
    Coordinates,
}

impl DownloadTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::SlippyMap => "Slippy map",
            Self::Places => "Areas around places",
            Self::Coordinates => "Bookmarks / Coordinates",
        }
    }
}

/// The bounding-box download dialog: the editable box, the overview map that
/// shows it over OSM tiles and the API's size limit.
pub struct DownloadDialog {
    pub open: bool,
    pub min_lat: String,
    pub min_lon: String,
    pub max_lat: String,
    pub max_lon: String,
    pub error: Option<String>,
    /// The box drawn on the overview map, kept in sync with the text fields.
    pub selection: Bounds,
    /// Centre/zoom of the overview map.
    pub map: MapView,
    /// Fit the overview map to `selection` on the next frame.
    pub needs_fit: bool,
    /// The user has already been warned that the box is too large; a second
    /// Download asks the server anyway.
    pub confirm_large: bool,
    pub drag: Option<BBoxDrag>,
    /// The OSM tile layer under the box, created when the dialog opens.
    pub background: Option<ImageryLayer>,
    /// The selected tab.
    pub tab: DownloadTab,
    /// Download into a fresh data layer instead of merging into the active one.
    pub new_layer: bool,
    /// Nominatim query and its last results, for the places tab.
    pub place_query: String,
    pub place_results: Vec<rosm_core::api::GeocodeResult>,
    pub place_selected: Option<usize>,
    /// Radius around the selected place, in kilometres.
    pub place_radius_km: String,
    /// A primitive (`node 123`, `way 123`, `relation 123` or `n123`) or a bare
    /// node id, for the coordinates tab.
    pub object_id: String,
    /// The last successfully downloaded area. The dialog opens centred on it
    /// when the active layer is empty, and it is persisted in the
    /// configuration.
    pub last_bounds: Option<Bounds>,
}

impl Default for DownloadDialog {
    fn default() -> Self {
        Self {
            open: false,
            min_lat: String::new(),
            min_lon: String::new(),
            max_lat: String::new(),
            max_lon: String::new(),
            error: None,
            selection: Bounds::new((0.0, 0.0), (0.0, 0.0)),
            map: MapView::default(),
            needs_fit: false,
            confirm_large: false,
            drag: None,
            background: None,
            tab: DownloadTab::default(),
            new_layer: false,
            place_query: String::new(),
            place_results: Vec::new(),
            place_selected: None,
            place_radius_km: "1.0".to_owned(),
            object_id: String::new(),
            last_bounds: None,
        }
    }
}

/// Parses the persisted `min_lat min_lon max_lat max_lon` last-download area.
fn parse_download_area(text: &str) -> Option<Bounds> {
    let mut parts = text
        .split_whitespace()
        .filter_map(|part| part.parse::<f64>().ok());
    let (min_lat, min_lon, max_lat, max_lon) =
        (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if [min_lat, min_lon, max_lat, max_lon]
        .iter()
        .all(|value| value.is_finite())
    {
        Some(Bounds::new((min_lat, min_lon), (max_lat, max_lon)))
    } else {
        None
    }
}

fn download_area_text(bounds: Bounds) -> String {
    format!(
        "{} {} {} {}",
        bounds.min_lat, bounds.min_lon, bounds.max_lat, bounds.max_lon
    )
}

impl DownloadDialog {
    pub fn set_bounds(&mut self, bounds: Bounds) {
        self.selection = bounds;
        self.min_lat = format!("{:.7}", bounds.min_lat);
        self.min_lon = format!("{:.7}", bounds.min_lon);
        self.max_lat = format!("{:.7}", bounds.max_lat);
        self.max_lon = format!("{:.7}", bounds.max_lon);
        // Any edit invalidates a previous "download anyway" confirmation.
        self.confirm_large = false;
    }

    /// Creates the OSM tile layer for the overview map on first use.
    pub fn ensure_background(&mut self) {
        if self.background.is_none() {
            self.background = Some(ImageryLayer::new(
                "OpenStreetMap",
                DOWNLOAD_TILE_URL,
                Rc::new(HttpTileFetcher),
            ));
        }
    }

    /// Parses the four fields, normalising the corners.
    pub fn bounds(&self) -> Result<Bounds, String> {
        let parse = |text: &str, what: &str| -> Result<f64, String> {
            text.trim()
                .parse()
                .map_err(|_| format!("{what} is not a number"))
        };
        let min_lat = parse(&self.min_lat, "min latitude")?;
        let min_lon = parse(&self.min_lon, "min longitude")?;
        let max_lat = parse(&self.max_lat, "max latitude")?;
        let max_lon = parse(&self.max_lon, "max longitude")?;
        let bounds = Bounds::new((min_lat, min_lon), (max_lat, max_lon));
        if bounds.is_empty() {
            return Err("The download area is empty".to_owned());
        }
        Ok(bounds)
    }

    /// The radius in kilometres from the places tab.
    pub fn place_radius(&self) -> Result<f64, String> {
        let radius: f64 = self
            .place_radius_km
            .trim()
            .parse()
            .map_err(|_| "The radius is not a number".to_owned())?;
        if !radius.is_finite() || radius <= 0.0 {
            return Err("The radius must be more than 0 km".to_owned());
        }
        Ok(radius)
    }

    /// The box around one place result: a square of `radius_km` in each
    /// direction, converted to degrees at the place's latitude.
    pub fn place_bounds(&self, index: usize) -> Result<Bounds, String> {
        let result = self
            .place_results
            .get(index)
            .ok_or_else(|| "No place selected".to_owned())?;
        let radius_km = self.place_radius()?;
        let dlat = radius_km / 111.32;
        let dlon = radius_km / (111.32 * result.lat.to_radians().cos().abs().max(1e-6));
        Ok(Bounds::new(
            (result.lat - dlat, result.lon - dlon),
            (result.lat + dlat, result.lon + dlon),
        )
        .clamped())
    }

    /// Parses the coordinates tab's object id: `node 123`, `way 123`,
    /// `relation 123`, `n123`/`w123`/`r123`, or a bare node id.
    pub fn object_primitive(&self) -> Result<(PrimitiveKind, i64), String> {
        let text = self.object_id.trim();
        if text.is_empty() {
            return Err("Enter an object id first".to_owned());
        }
        let (kind, id) = if let Some((kind, id)) = text.split_once(char::is_whitespace) {
            let kind = match kind.to_ascii_lowercase().as_str() {
                "node" | "n" => PrimitiveKind::Node,
                "way" | "w" => PrimitiveKind::Way,
                "relation" | "r" => PrimitiveKind::Relation,
                other => return Err(format!("Unknown object type {other}")),
            };
            (kind, id.trim())
        } else if let Some(id) = text.strip_prefix('n').or_else(|| text.strip_prefix('N')) {
            (PrimitiveKind::Node, id)
        } else if let Some(id) = text.strip_prefix('w').or_else(|| text.strip_prefix('W')) {
            (PrimitiveKind::Way, id)
        } else if let Some(id) = text.strip_prefix('r').or_else(|| text.strip_prefix('R')) {
            (PrimitiveKind::Relation, id)
        } else {
            (PrimitiveKind::Node, text)
        };
        let id: i64 = id
            .trim()
            .parse()
            .map_err(|_| "The object id is not a number".to_owned())?;
        if id <= 0 {
            return Err("The object id must be positive".to_owned());
        }
        Ok((kind, id))
    }
}

/// How the upload is split into requests, JOSM's `UploadStrategy`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UploadStrategy {
    /// One osmChange diff for every pending primitive.
    #[default]
    SingleRequest,
    /// Groups of `chunk_size` primitives, created/modified nodes first and
    /// deleted relations first, so references always exist server-side.
    Chunked,
    /// One request per primitive, in the same safe order.
    IndividualObjects,
}

impl UploadStrategy {
    pub fn label(self) -> &'static str {
        match self {
            Self::SingleRequest => "Single request",
            Self::Chunked => "Chunked",
            Self::IndividualObjects => "Individual objects",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::SingleRequest => "Send every change in one osmChange diff.",
            Self::Chunked => "Split the upload into chunks of the given size.",
            Self::IndividualObjects => "Send one request per primitive.",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::SingleRequest => "single",
            Self::Chunked => "chunked",
            Self::IndividualObjects => "individual",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key.trim().to_lowercase().as_str() {
            "single" | "singlerequest" | "single_request" => Some(Self::SingleRequest),
            "chunked" => Some(Self::Chunked),
            "individual" | "individualobjects" | "individual_objects" => {
                Some(Self::IndividualObjects)
            }
            _ => None,
        }
    }
}

/// Per-primitive-kind counts for the upload summary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UploadCounts {
    pub created: usize,
    pub modified: usize,
    pub deleted: usize,
}

impl UploadCounts {
    pub fn total(self) -> usize {
        self.created + self.modified + self.deleted
    }
}

/// The per-object summary shown at the top of the upload dialog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UploadSummary {
    pub nodes: UploadCounts,
    pub ways: UploadCounts,
    pub relations: UploadCounts,
}

impl UploadSummary {
    pub fn total(&self) -> usize {
        self.nodes.total() + self.ways.total() + self.relations.total()
    }

    /// Counts the pending primitives of a data set, JOSM's "Objects to upload".
    pub fn count(data: &DataSet) -> Self {
        let mut summary = Self::default();
        for node in data.nodes.values() {
            count_one(&mut summary.nodes, node.id, node.modified, node.deleted);
        }
        for way in data.ways.values() {
            count_one(&mut summary.ways, way.id, way.modified, way.deleted);
        }
        for relation in data.relations.values() {
            count_one(
                &mut summary.relations,
                relation.id,
                relation.modified,
                relation.deleted,
            );
        }
        summary
    }
}

fn count_one(counts: &mut UploadCounts, id: i64, modified: bool, deleted: bool) {
    if deleted {
        counts.deleted += 1;
    } else if id < 0 {
        counts.created += 1;
    } else if modified {
        counts.modified += 1;
    }
}

/// Splits the pending primitives into upload requests.
///
/// Created and modified primitives go nodes → ways → relations; deleted
/// primitives go relations → ways → nodes, so a referenced object exists
/// before it is used and is removed after its referrers. `chunk_size` bounds
/// each request; 1 gives JOSM's individual-object strategy.
pub fn upload_parts(data: &DataSet, chunk_size: usize) -> Vec<DataSet> {
    let chunk = chunk_size.max(1);
    let modified_nodes: Vec<i64> = data
        .nodes
        .values()
        .filter(|node| !node.deleted && (node.modified || node.id < 0))
        .map(|node| node.id)
        .collect();
    let modified_ways: Vec<i64> = data
        .ways
        .values()
        .filter(|way| !way.deleted && (way.modified || way.id < 0))
        .map(|way| way.id)
        .collect();
    let modified_relations: Vec<i64> = data
        .relations
        .values()
        .filter(|relation| !relation.deleted && (relation.modified || relation.id < 0))
        .map(|relation| relation.id)
        .collect();
    let deleted_relations: Vec<i64> = data
        .relations
        .values()
        .filter(|relation| relation.deleted)
        .map(|relation| relation.id)
        .collect();
    let deleted_ways: Vec<i64> = data
        .ways
        .values()
        .filter(|way| way.deleted)
        .map(|way| way.id)
        .collect();
    let deleted_nodes: Vec<i64> = data
        .nodes
        .values()
        .filter(|node| node.deleted)
        .map(|node| node.id)
        .collect();

    let mut parts = Vec::new();
    append_parts(&mut parts, data, &modified_nodes, chunk, PartKind::Node);
    append_parts(&mut parts, data, &modified_ways, chunk, PartKind::Way);
    append_parts(&mut parts, data, &modified_relations, chunk, PartKind::Relation);
    append_parts(&mut parts, data, &deleted_relations, chunk, PartKind::Relation);
    append_parts(&mut parts, data, &deleted_ways, chunk, PartKind::Way);
    append_parts(&mut parts, data, &deleted_nodes, chunk, PartKind::Node);
    parts
}

#[derive(Clone, Copy)]
enum PartKind {
    Node,
    Way,
    Relation,
}

/// Rewrites negative ids in upload parts after the server assigned real ids to
/// a previous part, so a new way that references a new node stays valid.
fn remap_pending(parts: &mut [DataSet], entries: &[rosm_core::api::gui::DiffEntry]) {
    use rosm_core::api::gui::PrimitiveKind;
    for entry in entries {
        if entry.old_id >= 0 {
            continue;
        }
        for part in parts.iter_mut() {
            match entry.kind {
                PrimitiveKind::Node => {
                    for way_id in part.ways.keys().copied().collect::<Vec<_>>() {
                        let way = part.ways.get_mut(&way_id).expect("way key");
                        for node in &mut way.nodes {
                            if *node == entry.old_id {
                                *node = entry.new_id;
                            }
                        }
                    }
                }
                PrimitiveKind::Way => {
                    for relation_id in part.relations.keys().copied().collect::<Vec<_>>() {
                        let relation = part.relations.get_mut(&relation_id).expect("relation key");
                        for member in &mut relation.members {
                            if member.kind == "way" && member.id == entry.old_id {
                                member.id = entry.new_id;
                            }
                        }
                    }
                }
                PrimitiveKind::Relation => {
                    for relation_id in part.relations.keys().copied().collect::<Vec<_>>() {
                        let relation = part.relations.get_mut(&relation_id).expect("relation key");
                        for member in &mut relation.members {
                            if member.kind == "relation" && member.id == entry.old_id {
                                member.id = entry.new_id;
                            }
                        }
                    }
                }
            }
        }
    }
}

fn append_parts(
    parts: &mut Vec<DataSet>,
    data: &DataSet,
    ids: &[i64],
    chunk: usize,
    kind: PartKind,
) {
    for group in ids.chunks(chunk) {
        let mut part = DataSet::default();
        for id in group {
            match kind {
                PartKind::Node => {
                    if let Some(node) = data.node(*id) {
                        part.insert_node(node.clone());
                    }
                }
                PartKind::Way => {
                    if let Some(way) = data.way(*id) {
                        part.insert_way(way.clone());
                    }
                }
                PartKind::Relation => {
                    if let Some(relation) = data.relation(*id) {
                        part.insert_relation(relation.clone());
                    }
                }
            }
        }
        parts.push(part);
    }
}

/// The "Download along way" dialog: a buffer distance around the selection.
#[derive(Clone, Debug, Default)]
pub struct DownloadAlongDialog {
    pub open: bool,
    /// Buffer on each side of the selected ways, in metres.
    pub distance: String,
    pub error: Option<String>,
}

/// Where an upload goes: a freshly created changeset, or an existing open one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UploadTarget {
    /// Create a changeset from the dialog's tags and close it afterwards.
    #[default]
    New,
    /// Upload into an existing open changeset, which stays open.
    Existing,
}

impl UploadTarget {
    pub fn is_existing(self) -> bool {
        matches!(self, Self::Existing)
    }
}

/// The changeset-tags upload dialog.
#[derive(Clone, Debug, Default)]
pub struct UploadDialog {
    pub open: bool,
    pub comment: String,
    pub source: String,
    /// Send only the selected primitives (and the members they reference)
    /// instead of every pending change in the active layer.
    pub selection_only: bool,
    /// How many requests the upload is split into.
    pub strategy: UploadStrategy,
    /// Maximum primitives per request for [`UploadStrategy::Chunked`].
    pub chunk_size: String,
    /// Send the diff into a new changeset or an existing open one.
    pub target: UploadTarget,
    /// The id of the existing changeset target, as typed or picked.
    pub existing_id: String,
    /// The open changesets the dialog offers as targets, from the changeset
    /// manager.
    pub open_changesets: Vec<rosm_core::api::Changeset>,
    pub error: Option<String>,
}

/// A data set holding the selected primitives plus everything they reference,
/// so an upload selection sends complete ways and relations. Unchanged
/// referenced objects are included for the diff writer but are not sent.
pub fn upload_subset(data: &DataSet, selected: &[PrimitiveRef]) -> DataSet {
    use std::collections::HashSet;

    let mut subset = DataSet::default();
    let mut nodes = HashSet::new();
    let mut ways = HashSet::new();
    let mut relations = HashSet::new();
    let mut pending: Vec<PrimitiveRef> = selected.to_vec();
    while let Some(primitive) = pending.pop() {
        match primitive {
            PrimitiveRef::Node(id) => {
                if !nodes.insert(id) {
                    continue;
                }
                if let Some(node) = data.node(id) {
                    subset.insert_node(node.clone());
                }
            }
            PrimitiveRef::Way(id) => {
                if !ways.insert(id) {
                    continue;
                }
                if let Some(way) = data.way(id) {
                    subset.insert_way(way.clone());
                    pending.extend(way.nodes.iter().copied().map(PrimitiveRef::Node));
                }
            }
            PrimitiveRef::Relation(id) => {
                if !relations.insert(id) {
                    continue;
                }
                if let Some(relation) = data.relation(id) {
                    subset.insert_relation(relation.clone());
                    for member in &relation.members {
                        pending.push(match member.kind.as_str() {
                            "node" => PrimitiveRef::Node(member.id),
                            "way" => PrimitiveRef::Way(member.id),
                            _ => PrimitiveRef::Relation(member.id),
                        });
                    }
                }
            }
        }
    }
    subset
}

pub use crate::merge::{
    ConflictChoice, ConflictItem, ConflictTagRow, MembershipSummary, TagDiff, member_label,
};

/// The conflict resolution window: the merge items, the one shown in the
/// panes, the unresolved-only filter and the changeset kept open for the retry.
#[derive(Default)]
pub struct ConflictDialog {
    pub open: bool,
    /// The changeset kept open for the retry.
    pub changeset: Option<i64>,
    pub items: Vec<ConflictItem>,
    /// Index of the conflict shown in the merge panes.
    pub current: usize,
    /// Show only conflicts that are not resolved yet.
    pub show_unresolved_only: bool,
    /// Items whose decision was applied through the undo stack, oldest first.
    pub resolved_order: Vec<usize>,
    pub error: Option<String>,
}

impl ConflictDialog {
    /// How many conflicts still need a decision.
    pub fn unresolved(&self) -> usize {
        self.items.iter().filter(|item| !item.resolved).count()
    }

    /// Whether every conflict was resolved (applied or chosen).
    pub fn all_resolved(&self) -> bool {
        !self.items.is_empty()
            && self
                .items
                .iter()
                .all(|item| item.resolved || item.choice.is_some())
    }

    /// The indices the window lists, honouring the unresolved-only filter.
    pub fn visible_indices(&self) -> Vec<usize> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| !self.show_unresolved_only || !item.resolved)
            .map(|(index, _)| index)
            .collect()
    }
}

/// JOSM's dedicated CloseChangesetDialog: load a changeset by id or find the
/// user's open changesets, inspect it and close it.
#[derive(Default)]
pub struct CloseChangesetDialog {
    pub open: bool,
    pub id_input: String,
    pub info: Option<Changeset>,
    /// User name for finding open changesets.
    pub user: String,
    pub results: Vec<Changeset>,
    pub error: Option<String>,
}

impl CloseChangesetDialog {
    pub fn id(&self) -> Result<i64, String> {
        self.id_input
            .trim()
            .parse()
            .map_err(|_| "The changeset id is not a number".to_owned())
    }
}

/// The changeset manager window.
#[derive(Default)]
pub struct ChangesetManager {
    pub open: bool,
    /// The id field; prefilled with the last uploaded changeset.
    pub id_input: String,
    pub info: Option<Changeset>,
    /// The primitives the changeset contains, as the server returns them.
    pub contents: Option<DataSet>,
    /// Text of a comment to add to the loaded changeset.
    pub comment: String,
    /// User name for the changeset search.
    pub search_user: String,
    /// Numeric user id for the changeset search.
    pub search_uid: String,
    /// Only list still-open changesets.
    pub search_open_only: bool,
    /// Only list closed changesets.
    pub search_closed_only: bool,
    /// Inclusive YYYY-MM-DD date range for the search.
    pub search_date_from: String,
    pub search_date_to: String,
    /// An osm.org changeset URL, loaded by the URL panel.
    pub search_url: String,
    /// Restrict the search to the current map view or loaded data.
    pub search_in_view: bool,
    /// The last search's changesets, newest first.
    pub results: Vec<Changeset>,
    /// The result page shown, 0-based.
    pub page: usize,
    /// Results per page; 0 means the default of 20.
    pub page_size: usize,
    /// Draft key and value for a tag edit on the loaded changeset.
    pub tag_key: String,
    pub tag_value: String,
    /// The close button asked for a confirmation.
    pub confirm_close: bool,
    pub error: Option<String>,
}

impl ChangesetManager {
    /// The id typed in the field.
    pub fn id(&self) -> Result<i64, String> {
        self.id_input
            .trim()
            .parse()
            .map_err(|_| "The changeset id is not a number".to_owned())
    }

    /// Results per page, with the default when none was chosen.
    pub fn per_page(&self) -> usize {
        if self.page_size == 0 {
            20
        } else {
            self.page_size
        }
    }

    /// Number of result pages; one empty page when nothing was found.
    pub fn page_count(&self) -> usize {
        self.results.len().div_ceil(self.per_page()).max(1)
    }

    /// The current page, clamped to the available pages.
    pub fn current_page(&self) -> usize {
        self.page.min(self.page_count() - 1)
    }

    /// The changesets of the current page.
    pub fn page_slice(&self) -> &[Changeset] {
        let start = (self.current_page() * self.per_page()).min(self.results.len());
        let end = (start + self.per_page()).min(self.results.len());
        &self.results[start..end]
    }

    /// Moves to the next page; returns whether it moved.
    pub fn next_page(&mut self) -> bool {
        if self.current_page() + 1 < self.page_count() {
            self.page = self.current_page() + 1;
            true
        } else {
            false
        }
    }

    /// Moves to the previous page; returns whether it moved.
    pub fn previous_page(&mut self) -> bool {
        if self.current_page() > 0 {
            self.page = self.current_page() - 1;
            true
        } else {
            false
        }
    }
}

/// A short `key=value` summary of a tag list, for the changeset contents list.
pub fn tag_summary(tags: &rosm_core::model::Tags, max: usize) -> String {
    let total = tags.len();
    let mut summary = tags
        .sorted()
        .into_iter()
        .take(max)
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(", ");
    if total > max {
        summary.push_str(&format!(", +{}", total - max));
    }
    summary
}

/// One search result as the manager lists it: id, state, user, created and
/// closed times, size, bounds and the comment.
pub fn changeset_label(changeset: &Changeset) -> String {
    let mut line = format!(
        "#{} {}",
        changeset.id,
        if changeset.open { "open" } else { "closed" }
    );
    if let Some(user) = &changeset.user {
        line.push_str(&format!(" {user}"));
    }
    if let Some(created) = &changeset.created_at {
        line.push_str(&format!("  created {created}"));
    }
    if let Some(closed) = &changeset.closed_at {
        line.push_str(&format!("  closed {closed}"));
    }
    if let Some(count) = changeset.changes_count {
        line.push_str(&format!("  {count} change(s)"));
    }
    if let Some(bounds) = changeset.bounds {
        line.push_str(&format!(
            "  {:.5},{:.5}–{:.5},{:.5}",
            bounds.min_lat, bounds.min_lon, bounds.max_lat, bounds.max_lon
        ));
    }
    if let Some(comment) = changeset.tag("comment") {
        let short: String = comment.chars().take(80).collect();
        let ellipsis = if comment.chars().count() > 80 { "…" } else { "" };
        line.push_str(&format!("\n    {short}{ellipsis}"));
    }
    line
}

/// Extracts the numeric id from an osm.org changeset URL, a bare
/// `changeset/123` path or a plain id. Returns `None` for anything else.
pub fn parse_changeset_url(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(id) = text.parse::<i64>() {
        return (id > 0).then_some(id);
    }
    let rest = text
        .split(['?', '#'])
        .next()
        .unwrap_or(text)
        .trim_end_matches('/');
    let id = rest
        .rsplit('/')
        .next()
        .filter(|segment| segment.chars().all(|ch| ch.is_ascii_digit()))
        .filter(|_| rest.contains("/changeset/") || rest.starts_with("changeset/"))?;
    id.parse::<i64>().ok().filter(|id| *id > 0)
}

/// The status/author filters of the notes dock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoteFilter {
    #[default]
    All,
    Open,
    Closed,
    /// Notes opened by the configured user (`me`).
    Mine,
    /// Notes with a comment by the configured user (`me`).
    CommentedByMe,
}

impl NoteFilter {
    pub const ALL: [Self; 5] = [
        Self::All,
        Self::Open,
        Self::Closed,
        Self::Mine,
        Self::CommentedByMe,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Open => "Open",
            Self::Closed => "Closed",
            Self::Mine => "Mine",
            Self::CommentedByMe => "Commented by me",
        }
    }

    /// The stable script/settings key.
    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Open => "open",
            Self::Closed => "closed",
            Self::Mine => "mine",
            Self::CommentedByMe => "commented",
        }
    }

    pub fn from_key(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|filter| filter.key() == text.trim().to_ascii_lowercase())
    }

    /// Whether `note` passes the filter. `me` is the OSM user name; the
    /// author filters match nothing without one.
    pub fn matches(self, note: &Note, me: Option<&str>) -> bool {
        match self {
            Self::All => true,
            Self::Open => note.is_open(),
            Self::Closed => !note.is_open(),
            Self::Mine => me.is_some_and(|me| note.opened_by(me)),
            Self::CommentedByMe => me.is_some_and(|me| note.commented_by(me)),
        }
    }
}

/// The notes list and the notes map layer.
pub struct NotesState {
    pub open: bool,
    /// Whether the note detail window is open.
    pub detail_open: bool,
    /// Whether note markers are drawn on the map.
    pub visible: bool,
    /// Layer transparency, `0.0..=1.0`; applied to the note markers.
    pub opacity: f32,
    pub notes: Vec<Note>,
    pub selected: Option<i64>,
    /// Text of a new note to create.
    pub new_text: String,
    /// The position picked by the Add note map mode, or `None` for the map
    /// centre.
    pub new_position: Option<(f64, f64)>,
    /// Text of the comment/close/reopen action on the selected note.
    pub comment_text: String,
    /// The status/author filter of the dock list.
    pub mode: NoteFilter,
    /// The OSM user name, for the Mine and Commented by me filters.
    pub me: Option<String>,
    /// Case-insensitive text filter over the notes and their comments.
    pub filter: String,
    /// Notes requested per download (the API caps this at 10,000).
    pub limit: usize,
    /// Days of closed notes to include (`closed=`, -1 all, 0 only open).
    pub closed_days: i64,
    /// The downloaded area, the notes layer's own bounds.
    pub bounds: Option<Bounds>,
    /// The last download hit the limit: the area may hold more notes.
    pub truncated: bool,
    /// The next map drag draws a box to download notes in.
    pub drawing_box: bool,
    pub error: Option<String>,
}

impl Default for NotesState {
    fn default() -> Self {
        Self {
            open: false,
            detail_open: false,
            visible: false,
            opacity: 1.0,
            notes: Vec::new(),
            selected: None,
            new_text: String::new(),
            new_position: None,
            comment_text: String::new(),
            mode: NoteFilter::All,
            me: None,
            filter: String::new(),
            // JOSM's defaults: 1000 notes and a week of closed ones.
            limit: 1000,
            closed_days: 7,
            bounds: None,
            truncated: false,
            drawing_box: false,
            error: None,
        }
    }
}

impl NotesState {
    /// The notes the list and the map layer show: those matching the status
    /// filter and the text filter.
    pub fn visible_notes(&self) -> Vec<&Note> {
        self.notes
            .iter()
            .filter(|note| self.mode.matches(note, self.me.as_deref()))
            .filter(|note| self.matches_text(note))
            .collect()
    }

    /// The case-insensitive text filter over a note's id, status, comments and
    /// comment authors.
    pub fn matches_text(&self, note: &Note) -> bool {
        let filter = self.filter.trim().to_ascii_lowercase();
        filter.is_empty()
            || note.id.to_string().contains(&filter)
            || note.status.to_ascii_lowercase().contains(&filter)
            || note.comments.iter().any(|comment| {
                comment.text.to_ascii_lowercase().contains(&filter)
                    || comment
                        .user
                        .as_deref()
                        .is_some_and(|user| user.to_ascii_lowercase().contains(&filter))
            })
    }

    /// The selected note, if it is loaded.
    pub fn selected_note(&self) -> Option<&Note> {
        self.notes
            .iter()
            .find(|note| Some(note.id) == self.selected)
    }

    /// How old the note is (from its opening comment), e.g. `3 d`.
    pub fn age_label(&self, note: &Note, now: i64) -> String {
        note.opened_at()
            .and_then(timestamp_secs)
            .map(|then| duration_label(now - then))
            .unwrap_or_else(|| "?".to_owned())
    }
}

/// Seconds since the Unix epoch of an ISO-8601 UTC timestamp as the OSM API
/// writes it (`2026-12-01`, `2026-12-01T10:30:00Z`). A trailing zone offset
/// other than `Z` is ignored; the API only sends UTC.
pub fn timestamp_secs(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, time) = match text.split_once(['T', ' ']) {
        Some((date, time)) => (date, time),
        None => (text, ""),
    };
    let mut date_parts = date.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;
    if date_parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let time = time.trim_end_matches('Z');
    let mut time_parts = time.split(':');
    let hour: i64 = time_parts.next().unwrap_or("0").parse().unwrap_or(0);
    let minute: i64 = time_parts.next().unwrap_or("0").parse().unwrap_or(0);
    let second: i64 = time_parts
        .next()
        .unwrap_or("0")
        .split('.')
        .next()
        .unwrap_or("0")
        .parse()
        .unwrap_or(0);
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = (month + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The current time in seconds since the Unix epoch.
pub fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

/// A coarse age label for a duration in seconds, e.g. `3 d` or `2 mo`.
pub fn duration_label(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let days = seconds / 86_400;
    if seconds < 3_600 {
        format!("{} min", seconds / 60)
    } else if days == 0 {
        format!("{} h", seconds / 3_600)
    } else if days < 30 {
        format!("{days} d")
    } else if days < 365 {
        format!("{} mo", days / 30)
    } else {
        format!("{} y", days / 365)
    }
}

/// The Nominatim place search window.
#[derive(Default)]
pub struct GeocodeState {
    pub open: bool,
    pub query: String,
    pub results: Vec<rosm_core::api::GeocodeResult>,
    pub error: Option<String>,
}

/// The settings window: API endpoint, OAuth2 authorization and token refresh.
pub struct SettingsDialog {
    pub open: bool,
    /// The single OSM API server URL (canonical JOSM-style root, e.g.
    /// `https://api.openstreetmap.org/api`). OAuth endpoints and built-in
    /// client defaults are derived from it.
    pub api_url: String,
    /// Whether OAuth uses the built-in/derived application for the server
    /// instead of the custom fields below.
    pub oauth_use_defaults: bool,
    /// The OAuth2 authorization endpoint opened in the browser (custom mode).
    pub authorize_url: String,
    /// The OAuth2 token endpoint (custom mode).
    pub token_url: String,
    pub client_id: String,
    pub client_secret: String,
    /// Where the authorization server sends the code back.
    pub redirect_uri: String,
    /// The requested OAuth2 scopes, space separated.
    pub scope: String,
    /// The authentication method (`oauth2` or `basic`).
    pub auth_method: String,
    /// Basic-authentication user name (per-user authentication).
    pub auth_user: String,
    /// Basic-authentication password. Stored in the same 0600 config file as
    /// the OAuth secrets and never printed.
    pub auth_password: String,
    /// The Overpass API endpoint.
    pub overpass_url: String,
    /// HTTP proxy host for OSM/Overpass traffic (empty disables the proxy).
    pub proxy_host: String,
    /// HTTP proxy port.
    pub proxy_port: String,
    /// Proxy user name, when the proxy needs authentication.
    pub proxy_user: String,
    /// Proxy password.
    pub proxy_password: String,
    /// Comma-separated hosts that bypass the proxy.
    pub proxy_noproxy: String,
    /// The `state` sent with the authorization request and checked on the
    /// redirect, so a stray request cannot inject a code.
    pub state: String,
    /// The RFC 7636 PKCE verifier for the pending authorization; its S256
    /// challenge is sent to the authorization endpoint and the verifier to the
    /// token endpoint. Never persisted.
    pub code_verifier: String,
    /// The local redirect listener while an authorization is pending.
    pub redirect: Option<crate::settings::RedirectListener>,
    /// The authorization code pasted back from the browser.
    pub code: String,
    /// The last authorization URL built, shown for copying.
    pub authorize_link: Option<String>,
    pub refresh_token: String,
    /// What the last refresh did.
    pub message: Option<String>,
    pub error: Option<String>,
}

impl Default for SettingsDialog {
    fn default() -> Self {
        Self {
            open: false,
            api_url: rosm_core::api::OSM_API_PRODUCTION.to_owned(),
            oauth_use_defaults: true,
            authorize_url: String::new(),
            token_url: String::new(),
            client_id: String::new(),
            client_secret: String::new(),
            redirect_uri: rosm_core::api::DEFAULT_REDIRECT_URI.to_owned(),
            scope: rosm_core::api::DEFAULT_SCOPES.to_owned(),
            auth_method: "oauth2".to_owned(),
            auth_user: String::new(),
            auth_password: String::new(),
            overpass_url: "https://overpass-api.de/api/interpreter".to_owned(),
            proxy_host: String::new(),
            proxy_port: "3128".to_owned(),
            proxy_user: String::new(),
            proxy_password: String::new(),
            proxy_noproxy: String::new(),
            state: String::new(),
            code_verifier: String::new(),
            redirect: None,
            code: String::new(),
            authorize_link: None,
            refresh_token: String::new(),
            message: None,
            error: None,
        }
    }
}

impl SettingsDialog {
    /// The effective OAuth 2.0 parameters for the chosen API server.
    ///
    /// In normal mode these come from [`rosm_core::api::oauth_config_for_api`]:
    /// the official servers get JOSM's built-in application and endpoints
    /// derived from the API URL, while a custom server gets no built-in client
    /// id or secret. In custom mode only the fields the user entered are
    /// used; built-in credentials are never mixed into a custom server.
    pub fn effective_oauth(&self) -> rosm_core::api::OAuthConfig {
        let defaults = rosm_core::api::oauth_config_for_api(&self.api_url);
        if self.oauth_use_defaults {
            return defaults;
        }
        let client_id = self.client_id.trim().to_owned();
        let secret = self.client_secret.trim();
        rosm_core::api::OAuthConfig {
            api_url: defaults.api_url,
            website: defaults.website,
            client_id,
            client_secret: (!secret.is_empty()).then(|| secret.to_owned()),
            authorize_url: if self.authorize_url.trim().is_empty() {
                defaults.authorize_url
            } else {
                self.authorize_url.trim().to_owned()
            },
            token_url: if self.token_url.trim().is_empty() {
                defaults.token_url
            } else {
                self.token_url.trim().to_owned()
            },
            redirect_uri: if self.redirect_uri.trim().is_empty() {
                rosm_core::api::DEFAULT_REDIRECT_URI.to_owned()
            } else {
                self.redirect_uri.trim().to_owned()
            },
            scope: if self.scope.trim().is_empty() {
                rosm_core::api::DEFAULT_SCOPES.to_owned()
            } else {
                self.scope.trim().to_owned()
            },
            built_in_client: false,
        }
    }

    /// Prefills the custom endpoint fields from the chosen server when the
    /// user switches to a custom OAuth application. Built-in client ids and
    /// secrets are deliberately never copied into the editable fields.
    pub fn seed_custom_oauth_fields(&mut self) {
        let defaults = rosm_core::api::oauth_config_for_api(&self.api_url);
        if self.authorize_url.trim().is_empty() {
            self.authorize_url = defaults.authorize_url;
        }
        if self.token_url.trim().is_empty() {
            self.token_url = defaults.token_url;
        }
        if self.redirect_uri.trim().is_empty() {
            self.redirect_uri = defaults.redirect_uri;
        }
        if self.scope.trim().is_empty() {
            self.scope = defaults.scope;
        }
    }
}

/// Download/upload dialog state.
#[derive(Default)]
pub struct Services {
    pub download: DownloadDialog,
    pub upload: UploadDialog,
    pub conflicts: ConflictDialog,
    pub changesets: ChangesetManager,
    pub close_changeset: CloseChangesetDialog,
    pub notes: NotesState,
    pub geocode: GeocodeState,
    pub settings: SettingsDialog,
    pub download_along: DownloadAlongDialog,
}

impl RosmApp {
    /// Bounds of the current data, when there is any.
    pub fn data_bounds(&self) -> Option<Bounds> {
        crate::map::data_bounds(&self.editor.data).map(
            |(min_lat, min_lon, max_lat, max_lon)| Bounds {
                min_lat,
                min_lon,
                max_lat,
                max_lon,
            },
        )
    }

    /// Bounds of the visible map, from the last canvas rectangle.
    pub fn view_bounds(&self) -> Option<Bounds> {
        let rect = self.last_map_rect?;
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return None;
        }
        // Screen y grows downwards: the bottom-left corner has the minimum
        // latitude, the top-right the maximum.
        let (min_lat, min_lon) = self
            .map
            .lat_lon_at(rect, egui::pos2(rect.min.x, rect.max.y));
        let (max_lat, max_lon) = self
            .map
            .lat_lon_at(rect, egui::pos2(rect.max.x, rect.min.y));
        let bounds = Bounds::new((min_lat, min_lon), (max_lat, max_lon));
        (!bounds.is_empty()).then_some(bounds)
    }

    /// Opens the download modal prefilled with the current view (or the
    /// loaded data). It never downloads by itself.
    pub fn open_download_dialog(&mut self) {
        // With data on the active layer, preselect the current view. An empty
        // layer reopens on the last downloaded area instead, falling back to
        // the data bounds and then the view.
        let data = &self.editor.data;
        let has_data =
            !data.nodes.is_empty() || !data.ways.is_empty() || !data.relations.is_empty();
        let view = self.view_bounds();
        let bounds = if has_data && view.is_some() {
            view
        } else {
            self.services.download.last_bounds.or_else(|| {
                self.data_bounds()
                    .or(view)
                    .map(|bounds| bounds.padded(0.01))
            })
        };
        if let Some(bounds) = bounds {
            self.services.download.set_bounds(bounds);
        }
        self.services.download.error = None;
        self.services.download.confirm_large = false;
        self.services.download.needs_fit = true;
        self.services.download.ensure_background();
        self.services.download.open = true;
        self.shell.set_status(self.shell.t("Download from OSM: choose the area and download"));
    }

    /// Fills the download box from the current view.
    pub fn download_current_view(&mut self) {
        match self.view_bounds() {
            Some(bounds) => {
                self.services.download.set_bounds(bounds);
                self.services.download.error = None;
                self.services.download.needs_fit = true;
            }
            None => {
                self.services.download.error = Some("The map view is not known yet".to_owned());
            }
        }
    }

    /// Downloads the area in the dialog and applies it to the active layer or
    /// a fresh one. A box above the OSM API's 0.25-square-degree limit first
    /// asks for confirmation: the warning is shown and a second Download tries
    /// anyway.
    pub fn download_from_osm(&mut self) {
        let bounds = match self.services.download.bounds() {
            Ok(bounds) => bounds,
            Err(error) => {
                self.services.download.error = Some(error);
                return;
            }
        };
        self.services.download.selection = bounds;
        let size = DownloadSize::of(bounds);
        if size.is_too_large() && !self.services.download.confirm_large {
            self.services.download.confirm_large = true;
            self.services.download.error = size.warning();
            return;
        }
        let new_layer = self.services.download.new_layer;
        self.apply_download(bounds, true, new_layer, true);
    }

    /// Searches the download modal's places tab with Nominatim.
    pub fn search_download_places(&mut self) {
        let query = self.services.download.place_query.clone();
        if query.trim().is_empty() {
            self.services.download.error = Some("Enter a place name first".to_owned());
            return;
        }
        let endpoint = std::env::var("ROSM_NOMINATIM_URL").ok();
        let found = match endpoint.as_deref() {
            Some(endpoint) => self.api.geocode_at(endpoint, &query),
            None => self.api.geocode(&query),
        };
        match found {
            Ok(results) => {
                let count = results.len();
                self.services.download.place_results = results;
                self.services.download.place_selected = None;
                self.services.download.error = None;
                self.shell.set_status(self.shell.tf("Found {0} place(s)", &[&count]));
            }
            Err(error) => {
                self.services.download.place_results.clear();
                self.services.download.place_selected = None;
                self.services.download.error = Some(error.to_string());
            }
        }
    }

    /// Builds the download box around one place result and its radius.
    pub fn select_download_place(&mut self, index: usize) {
        match self.services.download.place_bounds(index) {
            Ok(bounds) => {
                self.services.download.place_selected = Some(index);
                self.services.download.set_bounds(bounds);
                self.services.download.needs_fit = true;
                self.services.download.error = None;
                self.shell.set_status(self.shell.tf("Place selected: {0}", &[&self.services.download.place_results[index].short_name()]));
            }
            Err(error) => self.services.download.error = Some(error),
        }
    }

    /// The toolbar's down-arrow quick action: fetch the current view straight
    /// from the OSM API. The buttons open [`open_download_dialog`] instead; this
    /// stays as the programmatic equivalent of "download this view". A
    /// successful download frames the downloaded area.
    #[cfg(test)]
    pub fn download_in_view(&mut self) {
        let Some(bounds) = self.view_bounds() else {
            self.shell.set_status(self.shell.t("The map view is not known yet; open a file first"));
            return;
        };
        let bounds = bounds.padded(0.01);
        let size = DownloadSize::of(bounds);
        if size.is_too_large() {
            let area = format!("{:.4}", size.area_deg2);
            let maximum = format!("{MAX_DOWNLOAD_AREA_DEG2:.2}");
            self.shell.set_status(self.shell.tf(
                "The view is {0} square degrees; the OSM API allows at most {1}. \
                 Zoom in or use the download dialog.",
                &[&area, &maximum],
            ));
            return;
        }
        self.apply_download(bounds, false, false, true);
    }

    /// Opens the download modal on its coordinates tab, prefilled with the
    /// single selected primitive (JOSM `DownloadPrimitiveAction`).
    pub fn open_download_primitive_dialog(&mut self) {
        self.open_download_dialog();
        self.services.download.tab = DownloadTab::Coordinates;
        self.services.download.object_id = match self.shell.selection.items() {
            [primitive] => format!("{} {}", primitive.kind(), primitive.id()),
            _ => String::new(),
        };
        self.services.download.error = None;
        self.shell.set_status(self.shell.t("Download primitive: enter a node, way or relation id, or select one first"));
    }

    /// Opens the Download along way dialog (JOSM `DownloadAlongAction`).
    pub fn open_download_along_dialog(&mut self) {
        if self.shell.selection.is_empty() {
            self.shell.set_status(self.shell.t("Select a way or node to download along first"));
            return;
        }
        if self.services.download_along.distance.trim().is_empty() {
            self.services.download_along.distance = "100".to_owned();
        }
        self.services.download_along.error = None;
        self.services.download_along.open = true;
        self.shell.set_status(self.shell.t("Download along the selected ways: set the distance around them"));
    }

    /// Downloads the area around the selection, buffered by the dialog's
    /// distance in metres, and merges it as one undo step.
    pub fn download_along_ways(&mut self) {
        let distance: f64 = match self.services.download_along.distance.trim().parse::<f64>() {
            Ok(value) if value.is_finite() && value >= 0.0 => value,
            _ => {
                self.services.download_along.error =
                    Some("The distance must be zero or more metres".to_owned());
                return;
            }
        };
        let selected = self.shell.selection.items().to_vec();
        let Some((min_lat, min_lon, max_lat, max_lon)) =
            crate::osm::selection_bounds(&self.editor.data, &selected)
        else {
            self.services.download_along.error =
                Some("The selection has no coordinates to download along".to_owned());
            return;
        };
        let lat_pad = distance / 111_320.0;
        let cos = ((min_lat + max_lat) / 2.0).to_radians().cos().abs().max(1e-6);
        let lon_pad = distance / (111_320.0 * cos);
        let bounds = Bounds::new(
            ((min_lat - lat_pad).max(-85.0), (min_lon - lon_pad).max(-180.0)),
            ((max_lat + lat_pad).min(85.0), (max_lon + lon_pad).min(180.0)),
        );
        let size = DownloadSize::of(bounds);
        if size.is_too_large() {
            self.services.download_along.error = Some(format!(
                "The area is {:.4} square degrees; the OSM API allows {MAX_DOWNLOAD_AREA_DEG2}. \
                 Use a smaller distance.",
                size.area_deg2
            ));
            return;
        }
        self.services.download_along.open = false;
        self.services.download_along.error = None;
        self.services.download.open = false;
        match self.api.download(bounds) {
            Ok(data) => {
                let count = data.nodes.len() + data.ways.len() + data.relations.len();
                match self.editor.merge_download(&data) {
                    Ok(report) => {
                        self.invalidate_caches();
                        self.record_downloaded_area(bounds);
                        self.shell.set_status(self.shell.tf("Downloaded {0} primitive(s) along the selection: \
                             {1} added, {2} updated", &[&count, &report.added, &report.updated]));
                        self.frame_bounds(bounds);
                    }
                    Err(error) => self.shell.set_status(error.to_string()),
                }
            }
            Err(error) => self.download_failed(error, false),
        }
    }

    /// Re-downloads every primitive in the active layer's area and merges it
    /// (JOSM File → Update data). The viewport stays where it is.
    pub fn update_data(&mut self) {
        let Some(bounds) = self.data_bounds() else {
            self.shell.set_status(self.shell.t("There is no loaded data to update"));
            return;
        };
        self.shell.set_status(self.shell.t("Updating the loaded data from OSM"));
        self.apply_download(bounds.padded(0.01), false, false, false);
    }

    /// Re-downloads the selected primitives from the server (JOSM
    /// `UpdateSelectionAction`, Ctrl+Alt+U).
    pub fn update_selection(&mut self) {
        let selected = self.shell.selection.items().to_vec();
        if selected.is_empty() {
            self.shell.set_status(self.shell.t("Select the objects to update first"));
            return;
        }
        self.update_primitives(&selected, "selection");
    }

    /// Re-downloads every locally modified saved primitive (JOSM
    /// `UpdateModifiedAction`, Ctrl+Alt+M).
    pub fn update_modified(&mut self) {
        let modified = self.modified_primitives();
        if modified.is_empty() {
            self.shell.set_status(self.shell.t("There are no modified saved objects to update"));
            return;
        }
        self.update_primitives(&modified, "modified objects");
    }

    /// Whether update-modified has anything to fetch.
    pub fn can_update_modified(&self) -> bool {
        !self.modified_primitives().is_empty()
    }

    fn modified_primitives(&self) -> Vec<PrimitiveRef> {
        let data = &self.editor.data;
        data.nodes
            .values()
            .filter(|node| !node.deleted && node.modified && node.id > 0)
            .map(|node| PrimitiveRef::Node(node.id))
            .chain(
                data.ways
                    .values()
                    .filter(|way| !way.deleted && way.modified && way.id > 0)
                    .map(|way| PrimitiveRef::Way(way.id)),
            )
            .chain(
                data.relations
                    .values()
                    .filter(|relation| !relation.deleted && relation.modified && relation.id > 0)
                    .map(|relation| PrimitiveRef::Relation(relation.id)),
            )
            .collect()
    }

    /// Fetches each saved primitive and merges the result as one undo step.
    fn update_primitives(&mut self, primitives: &[PrimitiveRef], label: &str) {
        let targets: Vec<PrimitiveRef> = primitives
            .iter()
            .copied()
            .filter(|primitive| primitive.id() > 0)
            .collect();
        if targets.is_empty() {
            self.shell.set_status(self.shell.tf("No saved {0} to update", &[&label]));
            return;
        }
        let mut downloaded = DataSet::default();
        let mut missing: Vec<PrimitiveRef> = Vec::new();
        for primitive in &targets {
            match self.api.primitive(kind_of(*primitive), primitive.id()) {
                Ok(fetched) => {
                    if fetched.nodes.is_empty()
                        && fetched.ways.is_empty()
                        && fetched.relations.is_empty()
                    {
                        missing.push(*primitive);
                    } else {
                        absorb(&mut downloaded, &fetched);
                    }
                }
                Err(error) => {
                    self.shell.set_status(self.shell.tf("Update failed for {0}: {1}", &[&primitive.label(), &error]));
                    return;
                }
            }
        }
        if downloaded.nodes.is_empty()
            && downloaded.ways.is_empty()
            && downloaded.relations.is_empty()
        {
            self.shell.set_status(self.shell.tf("The server no longer has {0}", &[&missing
                    .iter()
                    .map(|primitive| primitive.label())
                    .collect::<Vec<_>>()
                    .join(", ")]));
            return;
        }
        match self.editor.merge_download(&downloaded) {
            Ok(report) => {
                self.invalidate_caches();
                if let Some(bounds) = Self::downloaded_bounds(&downloaded) {
                    self.record_downloaded_area(bounds);
                }
                let missing_note = if missing.is_empty() {
                    String::new()
                } else {
                    self.shell.tf(
                        "; {0} no longer on the server",
                        &[&missing.len()],
                    )
                };
                self.shell.set_status(self.shell.tf(
                    "Updated {0} {1}(s): {2} added, {3} updated, {4} with local edits kept{5}",
                    &[
                        &targets.len(),
                        &label,
                        &report.added,
                        &report.updated,
                        &report.kept_local.len(),
                        &missing_note,
                    ],
                ));
            }
            Err(error) => self.shell.set_status(self.shell.tf("Update failed: {0}", &[&error])),
        }
    }

    /// Downloads the parent ways and relations of the selection (JOSM
    /// `DownloadReferrersAction`, Ctrl+Alt+D).
    pub fn download_referrers(&mut self) {
        let selected: Vec<PrimitiveRef> = self
            .shell
            .selection
            .items()
            .iter()
            .copied()
            .filter(|primitive| primitive.id() > 0)
            .collect();
        if selected.is_empty() {
            self.shell.set_status(self.shell.t("Select saved objects to download their parent ways and relations"));
            return;
        }
        let mut downloaded = DataSet::default();
        for primitive in &selected {
            match self.api.referrers(kind_of(*primitive), primitive.id()) {
                Ok(data) => absorb(&mut downloaded, &data),
                Err(error) => {
                    self.shell.set_status(self.shell.tf("Downloading referrers of {0} failed: {1}", &[&primitive.label(), &error]));
                    return;
                }
            }
        }
        if downloaded.nodes.is_empty()
            && downloaded.ways.is_empty()
            && downloaded.relations.is_empty()
        {
            self.shell.set_status(self.shell.t("The server returned no parent ways or relations"));
            return;
        }
        let count = downloaded.nodes.len() + downloaded.ways.len() + downloaded.relations.len();
        match self.editor.merge_download(&downloaded) {
            Ok(report) => {
                self.invalidate_caches();
                if let Some(bounds) = Self::downloaded_bounds(&downloaded) {
                    self.record_downloaded_area(bounds);
                }
                self.shell.set_status(self.shell.tf("Downloaded {0} parent object(s): {1} added, {2} updated, {3} with local edits kept", &[&count, &report.added, &report.updated, &report.kept_local.len()]));
            }
            Err(error) => self.shell.set_status(self.shell.tf("Download failed: {0}", &[&error])),
        }
    }

    /// Downloads one primitive by id from the coordinates tab.
    pub fn download_object(&mut self) {
        let (kind, id) = match self.services.download.object_primitive() {
            Ok(primitive) => primitive,
            Err(error) => {
                self.services.download.error = Some(error);
                return;
            }
        };
        let new_layer = self.services.download.new_layer;
        match self.api.primitive(kind, id) {
            Ok(data)
                if data.nodes.is_empty() && data.ways.is_empty() && data.relations.is_empty() =>
            {
                self.services.download.error =
                    Some(format!("The server has no {} {id}", kind.as_str()));
            }
            Ok(data) => {
                let bounds = Self::downloaded_bounds(&data);
                if self.apply_downloaded(data, new_layer, true) {
                    if let Some(bounds) = bounds {
                        self.record_downloaded_area(bounds);
                        self.frame_bounds(bounds);
                    }
                }
            }
            Err(error) => self.download_failed(error, true),
        }
    }

    /// Downloads an area for a remote-control `load_and_zoom` request. The
    /// result is merged into the active layer as one undoable download; the
    /// caller does the selection and framing.
    pub(crate) fn remote_download(&mut self, bounds: Bounds) -> bool {
        match self.api.download(bounds) {
            Ok(data) => {
                let applied = self.apply_downloaded(data, false, false);
                if applied {
                    self.record_downloaded_area(bounds);
                }
                applied
            }
            Err(error) => {
                self.download_failed(error, false);
                false
            }
        }
    }

    /// Downloads the objects of a remote-control `load_object` request into
    /// one merged data set, so they arrive as a single undoable step.
    pub(crate) fn remote_load_objects(
        &mut self,
        objects: &[crate::remote_control::RemoteObject],
        relation_members: bool,
    ) -> bool {
        use crate::remote_control::RemoteObject;
        let mut combined = DataSet::default();
        let mut failed = Vec::new();
        for object in objects {
            let (kind, id) = match *object {
                RemoteObject::Node(id) => (PrimitiveKind::Node, id),
                RemoteObject::Way(id) => (PrimitiveKind::Way, id),
                RemoteObject::Relation(id) => (PrimitiveKind::Relation, id),
            };
            match self.api.primitive(kind, id) {
                Ok(data) => {
                    for (_, node) in data.nodes.into_iter() {
                        combined.insert_node(node);
                    }
                    for (_, way) in data.ways.into_iter() {
                        combined.insert_way(way);
                    }
                    for (_, relation) in data.relations.into_iter() {
                        combined.insert_relation(relation);
                    }
                }
                Err(error) => failed.push(format!("{object}: {error}")),
            }
        }
        if relation_members {
            // `/relation/{id}/full` already returns relation members and their
            // nodes, so there is nothing extra to fetch here.
        }
        if combined.nodes.is_empty() && combined.ways.is_empty() && combined.relations.is_empty() {
            if let Some(error) = failed.first() {
                self.shell.set_status(self.shell.tf("Remote control: download failed: {0}", &[&error]));
            }
            return false;
        }
        let bounds = Self::downloaded_bounds(&combined);
        let applied = self.apply_downloaded(combined, false, false);
        if applied {
            if let Some(bounds) = bounds {
                self.record_downloaded_area(bounds);
            }
            if failed.is_empty() {
                self.shell.set_status(self.shell.tf("Remote control: downloaded {0} object(s)", &[&objects.len()]));
            } else {
                self.shell.set_status(self.shell.tf("Remote control: downloaded {0} object(s), {1} failed", &[&objects.len(), &failed.len()]));
            }
        }
        applied
    }

    /// Fetches an OSM XML/PBF file from an `http(s)` URL for `/import` and
    /// adds it as a new data layer. Local files and other schemes are rejected
    /// before the request by `remote_control::parse_remote_request`.
    pub(crate) fn remote_import_url(&mut self, url: &str) -> Result<usize, String> {
        let bytes = rosm_core::api::http_get_bytes_limited(url, MAX_IMPORT_BYTES)
            .map_err(|error| format!("could not fetch {url}: {error}"))?;
        let imported = decode_import_bytes(&bytes)
            .map_err(|error| format!("could not read {url}: {error}"))?;
        let name = url
            .split(['/', '?', '#'])
            .next_back()
            .filter(|name| !name.is_empty())
            .unwrap_or("remote import")
            .to_owned();
        match imported {
            ImportedData::Osm(data) => {
                let count = data.nodes.len() + data.ways.len() + data.relations.len();
                if count == 0 {
                    return Err("the URL contained no OSM primitives".to_owned());
                }
                let extent = data.bounds;
                let index = self.add_data_layer_from_data(name, data);
                self.data_layers.items[index].extent =
                    crate::data_layers::DownloadExtent::from_bounds(extent);
                Ok(count)
            }
            ImportedData::Gpx(gpx) => {
                let count = gpx.point_count();
                if count == 0 {
                    return Err("the URL contained no GPX points".to_owned());
                }
                self.layers.items.push(crate::layers::Layer::Gpx(
                    crate::layers::GpxLayer::from_gpx(name, gpx),
                ));
                Ok(count)
            }
        }
    }

    /// Merges one downloaded area into the active layer, or opens it as a new
    /// layer. A dialog download reports failures inside the dialog; a direct
    /// download reports them in the status bar.
    fn apply_download(
        &mut self,
        bounds: Bounds,
        from_dialog: bool,
        new_layer: bool,
        frame_view: bool,
    ) {
        match self.api.download(bounds) {
            Ok(data) => {
                if self.apply_downloaded(data, new_layer, from_dialog) {
                    // After a new layer was created the active layer is the
                    // new one, so this records the extent where it belongs.
                    self.record_downloaded_area(bounds);
                    if frame_view {
                        self.frame_bounds(bounds);
                    }
                }
            }
            Err(error) => self.download_failed(error, from_dialog),
        }
    }

    /// Merges a download; returns whether it was applied (a failed merge keeps
    /// the data untouched).
    fn apply_downloaded(&mut self, data: DataSet, new_layer: bool, from_dialog: bool) -> bool {
        let count = data.nodes.len() + data.ways.len() + data.relations.len();
        if new_layer {
            self.add_data_layer_from_data("OSM download".to_owned(), data);
            self.services.download.open = false;
            self.services.download.error = None;
            self.shell.set_status(self.shell.tf("Downloaded {0} primitive(s) into a new layer", &[&count]));
            return true;
        }
        match self.editor.merge_download(&data) {
            Ok(report) => {
                self.invalidate_caches();
                self.services.download.open = false;
                self.services.download.error = None;
                self.shell.set_status(self.shell.tf("Downloaded {0} primitive(s): {1} added, {2} updated, {3} with local edits kept", &[&count, &report.added, &report.updated, &report.kept_local.len()]));
                true
            }
            Err(error) => {
                if from_dialog {
                    self.services.download.error = Some(error.to_string());
                } else {
                    self.shell.set_status(self.shell.tf("Download failed: {0}", &[&error]));
                }
                false
            }
        }
    }

    /// The coordinate extent of a downloaded primitive set, for framing the
    /// map after a download that was not requested as a bounding box.
    fn downloaded_bounds(data: &DataSet) -> Option<Bounds> {
        let mut min_lat = f64::INFINITY;
        let mut min_lon = f64::INFINITY;
        let mut max_lat = f64::NEG_INFINITY;
        let mut max_lon = f64::NEG_INFINITY;
        for node in data.nodes.values().filter(|node| !node.deleted) {
            min_lat = min_lat.min(node.lat);
            min_lon = min_lon.min(node.lon);
            max_lat = max_lat.max(node.lat);
            max_lon = max_lon.max(node.lon);
        }
        (min_lat <= max_lat && min_lon <= max_lon)
            .then(|| Bounds::new((min_lat, min_lon), (max_lat, max_lon)))
    }

    /// Shows a download failure: the OSM bbox guidance for an area refusal or
    /// an over-limit body, the error itself otherwise.
    fn download_failed(&mut self, error: ApiError, from_dialog: bool) {
        let message = error.download_message();
        if from_dialog {
            self.services.download.error = Some(message);
        } else {
            self.shell.set_status(self.shell.tf("Download failed: {0}", &[&message]));
        }
    }

    /// How many primitives the next upload would send.
    pub fn pending_upload_count(&self) -> usize {
        let data = &self.editor.data;
        data.nodes
            .values()
            .filter(|node| node.modified || node.deleted)
            .count()
            + data
                .ways
                .values()
                .filter(|way| way.modified || way.deleted)
                .count()
            + data
                .relations
                .values()
                .filter(|relation| relation.modified || relation.deleted)
                .count()
    }

    /// Whether the upload button should be clickable: only a data set with
    /// pending changes can be uploaded.
    pub fn can_upload(&self) -> bool {
        self.pending_upload_count() > 0
    }

    /// Fills the existing-changeset choices from the changeset manager: its
    /// loaded changeset and its last search results, open ones only, the
    /// user's own when the user name is known. The last chosen target stays.
    pub fn refresh_upload_targets(&mut self) {
        let me = self.shell_user();
        let mut seen = std::collections::HashSet::new();
        let mut open = Vec::new();
        for changeset in self
            .services
            .changesets
            .info
            .iter()
            .chain(self.services.changesets.results.iter())
        {
            if !changeset.open || !seen.insert(changeset.id) {
                continue;
            }
            if !me.is_empty()
                && changeset
                    .user
                    .as_deref()
                    .is_some_and(|user| user != me)
            {
                continue;
            }
            open.push(changeset.clone());
        }
        open.sort_by(|a, b| b.id.cmp(&a.id));
        self.services.upload.open_changesets = open;
    }

    /// The changeset the upload goes into: `None` creates a new one, `Some`
    /// uses an existing open changeset.
    pub fn upload_target_changeset(&self) -> Result<Option<i64>, String> {
        if !self.services.upload.target.is_existing() {
            return Ok(None);
        }
        let text = self.services.upload.existing_id.trim();
        match text.parse::<i64>() {
            Ok(id) if id > 0 => Ok(Some(id)),
            _ => Err("The existing changeset id must be a positive number".to_owned()),
        }
    }

    /// Opens the upload dialog for the whole layer. A missing token is shown
    /// in the dialog, not raised as a panic.
    pub fn open_upload_dialog(&mut self) {
        self.services.upload.selection_only = false;
        self.refresh_upload_targets();
        if self.services.upload.chunk_size.trim().is_empty() {
            self.services.upload.chunk_size = "1000".to_owned();
        }
        self.services.upload.error = if self.api.has_token() {
            None
        } else {
            Some(
                "No OSM token configured: set ROSM_OSM_TOKEN or ROSM_OSM_TOKEN_FILE"
                    .to_owned(),
            )
        };
        self.services.upload.open = true;
        let pending = self.pending_upload_count();
        self.shell.set_status(self.shell.tf("Upload: {0} change(s) to send", &[&pending]));
    }

    /// Opens the upload dialog with "Upload selection only" checked, the
    /// JOSM File → Upload selection workflow.
    pub fn open_upload_selection_dialog(&mut self) {
        self.open_upload_dialog();
        self.services.upload.selection_only = true;
        let count = self.selection_upload_count();
        self.shell.set_status(self.shell.tf("Upload selection: {0} primitive(s) selected", &[&count]));
    }

    /// Pending changes inside the current selection, counted through the
    /// upload subset so parents and referenced nodes are included.
    pub fn selection_upload_count(&self) -> usize {
        let subset = upload_subset(&self.editor.data, self.shell.selection.items());
        subset
            .nodes
            .values()
            .filter(|node| node.modified || node.deleted || node.id < 0)
            .count()
            + subset
                .ways
                .values()
                .filter(|way| way.modified || way.deleted || way.id < 0)
                .count()
            + subset
                .relations
                .values()
                .filter(|relation| relation.modified || relation.deleted || relation.id < 0)
                .count()
    }

    /// The data set the upload dialog sends: the whole layer, or the selected
    /// primitives with their members.
    pub fn upload_data_set(&self) -> DataSet {
        if self.services.upload.selection_only {
            upload_subset(&self.editor.data, self.shell.selection.items())
        } else {
            self.editor.data.deep_clone()
        }
    }

    /// The per-object summary the upload dialog shows.
    pub fn upload_summary(&self) -> UploadSummary {
        if self.services.upload.selection_only {
            let subset = upload_subset(&self.editor.data, self.shell.selection.items());
            UploadSummary::count(&subset)
        } else {
            UploadSummary::count(&self.editor.data)
        }
    }

    /// Downloads the members of the edited relation that are not fully in the
    /// data set yet (missing or incomplete, nested relation members included),
    /// then merges them as one undoable download. JOSM's "Download members".
    pub fn download_relation_members(&mut self) {
        self.download_relation_members_inner(None, false);
    }

    /// Downloads the ticked rows of the relation editor's member table,
    /// JOSM's "Download selected incomplete members".
    pub fn download_selected_relation_members(&mut self) {
        let selected = self.shell.relation_editor.selected.clone();
        self.download_relation_members_inner(Some(&selected), false);
    }

    /// Re-fetches the whole relation and every member even when they are
    /// already complete, JOSM's "Download relation" refresh.
    pub fn refresh_relation_members(&mut self) {
        self.download_relation_members_inner(None, true);
    }

    fn download_relation_members_inner(&mut self, selected: Option<&[usize]>, force: bool) {
        let Some(id) = self.shell.relation_editor.target else {
            self.shell.set_status(self.shell.t("Open a relation first"));
            return;
        };
        let Some(relation) = self.editor.data.relation(id).cloned() else {
            self.shell.set_status(self.shell.t("The relation is not in the data"));
            return;
        };
        if id <= 0 {
            self.shell
                .set_status(self.shell.t("The relation has no server id yet; save it before downloading members"));
            return;
        }
        let indices: Vec<usize> = match selected {
            Some(indices) => indices
                .iter()
                .copied()
                .filter(|index| *index < relation.members.len())
                .collect(),
            None => (0..relation.members.len()).collect(),
        };
        let needs: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|index| {
                force
                    || crate::relations::member_state(
                        &self.editor.data,
                        member_primitive(&relation.members[*index]),
                    ) != crate::relations::MemberState::Present
            })
            .collect();
        if needs.is_empty() {
            let message = if selected.is_some() {
                "The selected members are already downloaded"
            } else {
                "Every member of the relation is already downloaded"
            };
            self.shell.set_status(self.shell.t(message));
            return;
        }
        self.shell.set_status(self.shell.tf(
            "Downloading {0} member(s) of relation {1}…",
            &[&needs.len(), &id],
        ));
        // One request for the whole relation: `/relation/{id}/full` returns the
        // relation and every member it can resolve, nested relations included.
        let fetched = if selected.is_none() {
            match self.api.primitive(PrimitiveKind::Relation, id) {
                Ok(fetched) => fetched,
                Err(error) => {
                    self.download_relation_members_failed(id, &error);
                    return;
                }
            }
        } else {
            let mut fetched = DataSet::default();
            for index in &needs {
                let member = &relation.members[*index];
                let primitive = member_primitive(member);
                if primitive.id() < 0 {
                    continue;
                }
                match self.api.primitive(kind_of(primitive), primitive.id()) {
                    Ok(data) => absorb(&mut fetched, &data),
                    Err(error) => {
                        self.download_relation_members_failed(id, &error);
                        return;
                    }
                }
            }
            fetched
        };
        if fetched.nodes.is_empty() && fetched.ways.is_empty() && fetched.relations.is_empty() {
            self.shell.set_status(self.shell.tf(
                "The server returned no members for relation {0}",
                &[&id],
            ));
            return;
        }
        match self.editor.merge_download(&fetched) {
            Ok(report) => {
                self.invalidate_caches();
                if let Some(bounds) = Self::downloaded_bounds(&fetched) {
                    self.record_downloaded_area(bounds);
                }
                if let Some(relation) = self.editor.data.relation(id) {
                    self.shell.relation_editor.sync(relation);
                }
                // Keep the edited relation in the selection so the editor and
                // the map stay pointed at it.
                if self.shell.selection.contains(PrimitiveRef::Relation(id)) {
                    self.shell.selection.set(PrimitiveRef::Relation(id));
                }
                self.reload_tags();
                let still_missing: Vec<String> = self
                    .editor
                    .data
                    .relation(id)
                    .map(|relation| {
                        indices
                            .iter()
                            .filter_map(|index| relation.members.get(*index))
                            .map(member_primitive)
                            .filter(|primitive| {
                                crate::relations::member_state(&self.editor.data, *primitive)
                                    != crate::relations::MemberState::Present
                            })
                            .map(|primitive| primitive.label())
                            .collect()
                    })
                    .unwrap_or_default();
                let suffix = if still_missing.is_empty() {
                    String::new()
                } else {
                    format!(
                        "; {} could not be fetched: {}",
                        still_missing.len(),
                        still_missing.join(", ")
                    )
                };
                self.shell.set_status(self.shell.tf("Downloaded relation {0} members: {1} added, {2} updated{3}", &[&id, &report.added, &report.updated, &suffix]));
            }
            Err(error) => self.shell.set_status(error.to_string()),
        }
    }

    /// Reports a failed member download, naming the offline case.
    fn download_relation_members_failed(&mut self, id: i64, error: &ApiError) {
        let message = if matches!(error, ApiError::Http(_)) {
            self.shell.tf(
                "Offline: relation {0} members cannot be downloaded without a network connection ({1})",
                &[&id, &error],
            )
        } else {
            self.shell.tf(
                "Downloading relation {0} members failed: {1}",
                &[&id, &error],
            )
        };
        self.shell.set_status(message);
    }

    /// Selects every downloaded member of the edited relation.
    pub fn select_relation_members(&mut self) {
        let Some(id) = self.shell.relation_editor.target else {
            return;
        };
        self.select_members_of(id);
    }

    /// Selects every downloaded member of relation `id` in the map.
    pub fn select_members_of(&mut self, id: i64) {
        let Some(relation) = self.editor.data.relation(id) else {
            return;
        };
        let refs: Vec<PrimitiveRef> = relation
            .members
            .iter()
            .map(member_primitive)
            .filter(|primitive| crate::osm::is_live(&self.editor.data, *primitive))
            .collect();
        let count = refs.len();
        self.shell.selection.set_many(refs);
        self.reload_tags();
        self.shell.set_status(self.shell.tf("Selected {0} member(s) of relation {1}", &[&count, &id]));
    }

    /// The changeset tags for the upload dialog.
    pub fn changeset_tags(&self) -> Result<Vec<(String, String)>, String> {
        let comment = self.services.upload.comment.trim();
        if comment.is_empty() {
            return Err("Enter a changeset comment first".to_owned());
        }
        let mut tags = vec![("comment".to_owned(), comment.to_owned())];
        let source = self.services.upload.source.trim();
        if !source.is_empty() {
            tags.push(("source".to_owned(), source.to_owned()));
        }
        tags.push((
            "created_by".to_owned(),
            format!("ROSM {}", crate::build_info::VERSION),
        ));
        Ok(tags)
    }

    /// Uploads the pending changes with the chosen strategy. Blocked while
    /// upload conflicts are still unresolved: the merge window has to settle
    /// them first, otherwise the server would reject the same diff again.
    pub fn upload_changes(&mut self) {
        let unresolved = self.services.conflicts.unresolved();
        if unresolved > 0 {
            self.services.conflicts.open = true;
            self.services.upload.error = Some(format!(
                "Resolve the {unresolved} remaining upload conflict(s) first"
            ));
            return;
        }
        self.upload_changes_unchecked();
    }

    /// The upload itself, without the conflict gate (the conflict retry uses
    /// it once every item is resolved).
    fn upload_changes_unchecked(&mut self) {
        if !self.api.has_token() {
            self.services.upload.error = Some(
                "No OSM token configured: set ROSM_OSM_TOKEN or ROSM_OSM_TOKEN_FILE"
                    .to_owned(),
            );
            return;
        }
        let target = match self.upload_target_changeset() {
            Ok(target) => target,
            Err(error) => {
                self.services.upload.error = Some(error);
                return;
            }
        };
        let tags = if target.is_some() {
            Vec::new()
        } else {
            match self.changeset_tags() {
                Ok(tags) => tags,
                Err(error) => {
                    self.services.upload.error = Some(error);
                    return;
                }
            }
        };
        let data = self.upload_data_set();
        let pending = if self.services.upload.selection_only {
            self.selection_upload_count()
        } else {
            self.pending_upload_count()
        };
        if pending == 0 {
            let message = if self.services.upload.selection_only {
                "The selection has no pending changes to upload"
            } else {
                "There is nothing to upload"
            };
            self.services.upload.error = Some(message.to_owned());
            return;
        }
        let strategy = self.services.upload.strategy;
        if strategy == UploadStrategy::SingleRequest {
            match target {
                Some(id) => {
                    let change = rosm_core::api::build_osm_change_in(&data, Some(id));
                    match self.api.upload_diff(id, &change) {
                        Ok(diff) => self.finish_upload(id, &diff),
                        Err(error) => self.upload_failed(error),
                    }
                }
                None => match self.api.upload(&data, &tags) {
                    Ok(result) => self.finish_upload(result.changeset, &result.diff),
                    Err(error) => self.upload_failed(error),
                },
            }
            return;
        }
        let chunk = if strategy == UploadStrategy::IndividualObjects {
            1
        } else {
            match self.services.upload.chunk_size.trim().parse::<usize>() {
                Ok(size) if size > 0 => size,
                _ => {
                    self.services.upload.error =
                        Some("The chunk size must be a positive number".to_owned());
                    return;
                }
            }
        };
        let mut parts = upload_parts(&data, chunk);
        if parts.is_empty() {
            self.services.upload.error = Some("There is nothing to upload".to_owned());
            return;
        }
        let mut uploaded = 0;
        let mut changesets = Vec::new();
        for index in 0..parts.len() {
            let part = parts[index].clone();
            let outcome = match target {
                Some(id) => {
                    let change = rosm_core::api::build_osm_change_in(&part, Some(id));
                    self.api
                        .upload_diff(id, &change)
                        .map(|diff| (id, diff))
                }
                None => self
                    .api
                    .upload(&part, &tags)
                    .map(|result| (result.changeset, result.diff)),
            };
            match outcome {
                Ok((changeset, diff)) => {
                    match self.editor.apply_upload(&diff) {
                        Ok(count) => uploaded += count,
                        Err(error) => {
                            self.services.upload.error = Some(format!(
                                "Uploaded changeset {changeset}, but applying it failed: {error}"
                            ));
                            return;
                        }
                    }
                    // A created node/way gets a server id: rewrite the id in
                    // the not-yet-sent parts so their references stay valid.
                    remap_pending(&mut parts[index + 1..], &diff.entries);
                    changesets.push(changeset);
                }
                Err(error) => {
                    self.upload_failed(error);
                    return;
                }
            }
        }
        self.invalidate_caches();
        self.dirty = false;
        self.services.upload.open = false;
        self.services.upload.error = None;
        if let Some(last) = changesets.last() {
            self.services.changesets.id_input = last.to_string();
            if let Some(id) = target {
                self.shell.set_status(self.shell.tf(
                    "Uploaded {0} primitive(s) into changeset {1}",
                    &[&uploaded, &id],
                ));
            } else {
                self.shell.set_status(self.shell.tf("Uploaded {0} primitive(s) in {1} changeset(s); last {2}", &[&uploaded, &changesets.len(), &last]));
            }
        }
    }

    fn finish_upload(&mut self, changeset: i64, diff: &rosm_core::api::gui::DiffResult) {
        match self.editor.apply_upload(diff) {
            Ok(count) => {
                self.invalidate_caches();
                self.dirty = false;
                self.services.upload.open = false;
                self.services.upload.error = None;
                self.services.changesets.id_input = changeset.to_string();
                self.shell.set_status(self.shell.tf("Uploaded {0} primitive(s) in changeset {1}", &[&count, &changeset]));
            }
            Err(error) => {
                self.services.upload.error =
                    Some(format!("Uploaded changeset {changeset}, but applying it failed: {error}"));
            }
        }
    }

    fn upload_failed(&mut self, error: ApiError) {
        match error {
            ApiError::Conflict(conflict) => self.open_conflict_dialog(conflict),
            error => self.services.upload.error = Some(error.to_string()),
        }
    }

    // ------------------------------------------------------------------
    // Notes
    // ------------------------------------------------------------------

    /// Opens the notes window and turns the notes layer on.
    pub fn open_notes_dialog(&mut self) {
        self.services.notes.open = true;
        self.services.notes.visible = true;
        self.services.notes.me = Some(self.shell_user());
        self.shell.set_status(self.shell.t("Notes: download them for the current view"));
    }

    /// The OSM user name the note filters call "me": the settings user, or
    /// `ROSM_OSM_USER` when the settings have none.
    fn shell_user(&self) -> String {
        let user = self.services.settings.auth_user.trim();
        if !user.is_empty() {
            return user.to_owned();
        }
        std::env::var("ROSM_OSM_USER").unwrap_or_default()
    }

    /// Downloads the notes of the current view (or of the loaded data).
    pub fn download_notes(&mut self) {
        self.download_notes_in(None);
    }

    /// Downloads the notes of `bounds` (or of the current view when `None`)
    /// into the notes layer, paging a full area and keeping the download box
    /// as the layer's own bounds.
    pub fn download_notes_in(&mut self, bounds: Option<Bounds>) {
        let Some(bounds) = bounds
            .or_else(|| self.view_bounds())
            .or_else(|| self.data_bounds())
        else {
            self.services.notes.error = Some("The map view is not known yet".to_owned());
            return;
        };
        let bounds = bounds.padded(0.001);
        let query = rosm_core::api::NotesQuery::new(
            self.services.notes.limit.max(1),
            self.services.notes.closed_days,
        );
        match self.api.notes_paged(bounds, query, 1) {
            Ok(download) => {
                let count = download.notes.len();
                self.services.notes.notes = download.notes;
                self.services.notes.bounds = Some(bounds);
                self.services.notes.truncated = download.truncated;
                self.services.notes.error = None;
                self.services.notes.visible = true;
                self.services.notes.me = Some(self.shell_user());
                if download.truncated {
                    self.services.notes.error = Some(format!(
                        "Downloaded {count} note(s), the limit: the area may hold more. \
                         Zoom in or raise the limit."
                    ));
                }
                self.shell.set_status(self.shell.tf("Downloaded {0} note(s)", &[&count]));
            }
            Err(error) => self.services.notes.error = Some(error.notes_message()),
        }
    }

    /// Starts the map mode that downloads the notes of a drawn box.
    pub fn start_notes_box(&mut self) {
        // The notes box owns the map drags: a half-drawn way must not keep a
        // green preview under it (its nodes and ways stay in the data).
        self.draft.cancel();
        self.services.notes.drawing_box = true;
        self.services.notes.open = true;
        self.shell
            .set_status(self.shell.t("Drag a box on the map to download its notes"));
    }

    /// Finishes the drawn notes box: converts the screen rectangle to bounds
    /// and downloads them.
    pub fn finish_notes_box(&mut self, rect: egui::Rect, screen: egui::Rect) {
        self.services.notes.drawing_box = false;
        if screen.width() < 2.0 || screen.height() < 2.0 {
            return;
        }
        let (min_lat, min_lon) =
            self.map
                .lat_lon_at(rect, egui::pos2(screen.min.x, screen.max.y));
        let (max_lat, max_lon) =
            self.map
                .lat_lon_at(rect, egui::pos2(screen.max.x, screen.min.y));
        let bounds = Bounds::new((min_lat, min_lon), (max_lat, max_lon));
        if !bounds.is_empty() {
            self.download_notes_in(Some(bounds));
        }
    }

    /// Selects a note and centres the map on it.
    pub fn select_note(&mut self, id: i64) {
        let Some(note) = self
            .services
            .notes
            .notes
            .iter()
            .find(|note| note.id == id)
            .cloned()
        else {
            return;
        };
        self.services.notes.selected = Some(id);
        self.map.center_lat = note.lat;
        self.map.center_lon = note.lon;
        self.shell.set_status(self.shell.tf("Note {0}: {1}", &[&id, &note.last_text()]));
    }

    /// Selects a note, centres the map on it and opens its detail window.
    pub fn open_note_detail(&mut self, id: i64) {
        if !self.services.notes.notes.iter().any(|note| note.id == id) {
            return;
        }
        self.select_note(id);
        self.services.notes.detail_open = true;
    }

    /// Sets the dock's status/author filter.
    pub fn set_note_filter(&mut self, filter: NoteFilter) {
        self.services.notes.mode = filter;
        if matches!(filter, NoteFilter::Mine | NoteFilter::CommentedByMe) {
            self.services.notes.me = Some(self.shell_user());
        }
    }

    /// The note under a map click, if the notes layer is visible and the
    /// click is within a marker's radius.
    pub fn note_at_screen(&self, rect: egui::Rect, pos: egui::Pos2) -> Option<i64> {
        if !self.services.notes.visible {
            return None;
        }
        self.services
            .notes
            .visible_notes()
            .into_iter()
            .filter_map(|note| {
                let at = self.map.screen_pos(rect, note.lat, note.lon);
                let distance = at.distance(pos);
                (distance <= 12.0).then_some((note.id, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| id)
    }

    /// Replaces (or adds) one note from a server answer and selects it.
    fn update_note(&mut self, note: Note) {
        match self
            .services
            .notes
            .notes
            .iter_mut()
            .find(|existing| existing.id == note.id)
        {
            Some(existing) => *existing = note.clone(),
            None => self.services.notes.notes.push(note.clone()),
        }
        self.services.notes.selected = Some(note.id);
        self.services.notes.error = None;
    }

    /// The Add note map mode's click: remembers the clicked position, shows
    /// the Notes window and asks for the text there.
    pub fn start_note_at(&mut self, lat: f64, lon: f64) {
        self.services.notes.open = true;
        self.services.notes.visible = true;
        self.services.notes.error = None;
        self.services.notes.new_position = Some((lat, lon));
        self.map.center_lat = lat;
        self.map.center_lon = lon;
        let position = format!("{lat:.5}, {lon:.5}");
        self.shell.set_status(self.shell.tf(
            "New note at {0}: type the note and press Create note",
            &[&position],
        ));
    }

    /// Creates a note at the position picked in the Add note mode, or at the
    /// map centre when the mode was not used.
    pub fn create_note_at_center(&mut self) {
        let text = self.services.notes.new_text.trim().to_owned();
        if text.is_empty() {
            self.services.notes.error = Some("Enter the note text first".to_owned());
            return;
        }
        let (lat, lon) = self
            .services
            .notes
            .new_position
            .unwrap_or((self.map.center_lat, self.map.center_lon));
        match self.api.create_note(lat, lon, &text) {
            Ok(note) => {
                let id = note.id;
                self.services.notes.new_text.clear();
                self.services.notes.new_position = None;
                self.update_note(note);
                self.shell.set_status(self.shell.tf("Created note {0}", &[&id]));
            }
            Err(error) => self.services.notes.error = Some(error.to_string()),
        }
    }

    /// Adds the composed comment to the selected note.
    pub fn comment_selected_note(&mut self) {
        let Some(id) = self.services.notes.selected else {
            self.services.notes.error = Some("Select a note first".to_owned());
            return;
        };
        let text = self.services.notes.comment_text.trim().to_owned();
        if text.is_empty() {
            self.services.notes.error = Some("Enter the comment text first".to_owned());
            return;
        }
        match self.api.comment_note(id, &text) {
            Ok(note) => {
                self.services.notes.comment_text.clear();
                self.update_note(note);
                self.shell.set_status(self.shell.tf("Commented on note {0}", &[&id]));
            }
            Err(error) => self.services.notes.error = Some(error.to_string()),
        }
    }

    /// Closes the selected note, with the composed text as the reason.
    pub fn close_selected_note(&mut self) {
        let Some(id) = self.services.notes.selected else {
            self.services.notes.error = Some("Select a note first".to_owned());
            return;
        };
        let text = self.services.notes.comment_text.trim().to_owned();
        match self.api.close_note(id, &text) {
            Ok(note) => {
                self.services.notes.comment_text.clear();
                self.update_note(note);
                self.shell.set_status(self.shell.tf("Closed note {0}", &[&id]));
            }
            Err(error) => self.services.notes.error = Some(error.to_string()),
        }
    }

    /// Reopens the selected note, with the composed text as the reason.
    pub fn reopen_selected_note(&mut self) {
        let Some(id) = self.services.notes.selected else {
            self.services.notes.error = Some("Select a note first".to_owned());
            return;
        };
        let text = self.services.notes.comment_text.trim().to_owned();
        match self.api.reopen_note(id, &text) {
            Ok(note) => {
                self.services.notes.comment_text.clear();
                self.update_note(note);
                self.shell.set_status(self.shell.tf("Reopened note {0}", &[&id]));
            }
            Err(error) => self.services.notes.error = Some(error.to_string()),
        }
    }

    /// Refreshes the selected note from the server, including comments other
    /// users added since the download.
    pub fn reload_selected_note(&mut self) {
        let Some(id) = self.services.notes.selected else {
            self.services.notes.error = Some("Select a note first".to_owned());
            return;
        };
        match self.api.note(id) {
            Ok(note) => {
                self.update_note(note);
                self.shell.set_status(self.shell.tf("Reloaded note {0}", &[&id]));
            }
            Err(error) => self.services.notes.error = Some(error.to_string()),
        }
    }

    /// The open note that is selected, for the action buttons.
    #[cfg(test)]
    pub fn selected_note(&self) -> Option<&Note> {
        self.services
            .notes
            .notes
            .iter()
            .find(|note| Some(note.id) == self.services.notes.selected)
    }

    // ------------------------------------------------------------------
    // Changeset manager
    // ------------------------------------------------------------------

    /// Opens the read-only changeset manager.
    pub fn open_changeset_manager(&mut self) {
        self.services.changesets.open = true;
        self.services.changesets.error = None;
        if self.services.changesets.id_input.is_empty()
            && let Some(changeset) = self.services.conflicts.changeset
        {
            self.services.changesets.id_input = changeset.to_string();
        }
        self.shell.set_status(self.shell.t("Changeset manager: load a changeset by id"));
    }

    /// Fetches the changeset's metadata and its uploaded contents.
    pub fn load_changeset(&mut self) {
        let id = match self.services.changesets.id() {
            Ok(id) => id,
            Err(error) => {
                self.services.changesets.error = Some(error);
                return;
            }
        };
        match self.api.changeset(id) {
            Ok(info) => {
                self.services.changesets.info = Some(info);
                self.services.changesets.error = None;
            }
            Err(error) => {
                self.services.changesets.info = None;
                self.services.changesets.contents = None;
                self.services.changesets.error = Some(error.to_string());
                return;
            }
        }
        match self.api.changeset_download(id) {
            Ok(contents) => self.services.changesets.contents = Some(contents),
            Err(error) => {
                self.services.changesets.contents = None;
                self.services.changesets.error = Some(error.to_string());
            }
        }
    }

    /// Adds the composed comment to the loaded changeset and refreshes its
    /// metadata (the API counts comments).
    pub fn comment_changeset(&mut self) {
        let id = match self.services.changesets.id() {
            Ok(id) => id,
            Err(error) => {
                self.services.changesets.error = Some(error);
                return;
            }
        };
        let text = self.services.changesets.comment.trim().to_owned();
        match self.api.comment_changeset(id, &text) {
            Ok(()) => {
                self.services.changesets.comment.clear();
                self.services.changesets.error = None;
                self.shell.set_status(self.shell.tf("Commented on changeset {0}", &[&id]));
                if let Ok(info) = self.api.changeset(id) {
                    self.services.changesets.info = Some(info);
                }
            }
            Err(error) => self.services.changesets.error = Some(error.to_string()),
        }
    }

    /// Searches changesets by user/uid, open state, date range and area
    /// (`GET /changesets`).
    pub fn find_changesets(&mut self) {
        let bounds = if self.services.changesets.search_in_view {
            match self.view_bounds().or_else(|| self.data_bounds()) {
                Some(bounds) => Some(bounds),
                None => {
                    self.services.changesets.error =
                        Some("The map view is not known yet".to_owned());
                    return;
                }
            }
        } else {
            None
        };
        let uid = self.services.changesets.search_uid.trim();
        let uid = if uid.is_empty() {
            None
        } else {
            match uid.parse::<i64>() {
                Ok(uid) if uid > 0 => Some(uid),
                _ => {
                    self.services.changesets.error =
                        Some("The user id must be a positive number".to_owned());
                    return;
                }
            }
        };
        let query = rosm_core::api::ChangesetQuery {
            user: self.services.changesets.search_user.clone(),
            uid,
            bounds,
            open_only: self.services.changesets.search_open_only,
            closed_only: self.services.changesets.search_closed_only,
            date_from: self.services.changesets.search_date_from.clone(),
            date_to: self.services.changesets.search_date_to.clone(),
        };
        match self.api.search_changesets_query(&query) {
            Ok(mut results) => {
                rosm_core::api::sort_changesets_newest_first(&mut results);
                let count = results.len();
                self.services.changesets.results = results;
                self.services.changesets.page = 0;
                self.services.changesets.error = None;
                self.shell.set_status(self.shell.tf("Found {0} changeset(s)", &[&count]));
            }
            Err(error) => {
                self.services.changesets.results.clear();
                self.services.changesets.page = 0;
                self.services.changesets.error = Some(error.to_string());
            }
        }
    }

    /// Searches the changesets of the authenticated user ("mine"): the
    /// settings user name, or `ROSM_OSM_USER` when the settings have none.
    pub fn find_my_changesets(&mut self) {
        let me = self.shell_user();
        if me.trim().is_empty() {
            self.services.changesets.error = Some(
                "Set the OSM user name in Settings -> Server or ROSM_OSM_USER to search your changesets"
                    .to_owned(),
            );
            return;
        }
        self.services.changesets.search_user = me;
        self.find_changesets();
    }

    /// Loads the changeset named in the URL panel, e.g.
    /// `https://www.openstreetmap.org/changeset/123456`.
    pub fn load_changeset_from_url(&mut self) {
        let text = self.services.changesets.search_url.trim().to_owned();
        match parse_changeset_url(&text) {
            Some(id) => {
                self.services.changesets.id_input = id.to_string();
                self.services.changesets.error = None;
                self.load_changeset();
            }
            None => {
                self.services.changesets.error =
                    Some(format!("{text:?} is not an OSM changeset URL"));
            }
        }
    }

    /// Writes the edited tag list of the loaded changeset and reloads it.
    fn update_loaded_changeset(&mut self, tags: Vec<(String, String)>) {
        let id = match self.services.changesets.id() {
            Ok(id) => id,
            Err(error) => {
                self.services.changesets.error = Some(error);
                return;
            }
        };
        match self.api.update_changeset(id, &tags) {
            Ok(()) => {
                self.services.changesets.error = None;
                self.shell.set_status(self.shell.tf("Updated changeset {0}", &[&id]));
                if let Ok(info) = self.api.changeset(id) {
                    self.services.changesets.info = Some(info);
                }
            }
            Err(error) => self.services.changesets.error = Some(error.to_string()),
        }
    }

    /// Sets (or, with an empty value, removes) one tag of the loaded
    /// changeset.
    pub fn save_changeset_tag(&mut self) {
        let key = self.services.changesets.tag_key.trim().to_owned();
        if key.is_empty() {
            self.services.changesets.error = Some("Enter a tag key first".to_owned());
            return;
        }
        let value = self.services.changesets.tag_value.trim().to_owned();
        let mut tags = self
            .services
            .changesets
            .info
            .as_ref()
            .map(|info| info.tags.clone())
            .unwrap_or_default();
        tags.retain(|(existing, _)| existing != &key);
        if !value.is_empty() {
            tags.push((key, value));
        }
        self.update_loaded_changeset(tags);
        self.services.changesets.tag_key.clear();
        self.services.changesets.tag_value.clear();
    }

    /// Removes one tag of the loaded changeset.
    pub fn remove_changeset_tag(&mut self, key: &str) {
        let mut tags = self
            .services
            .changesets
            .info
            .as_ref()
            .map(|info| info.tags.clone())
            .unwrap_or_default();
        tags.retain(|(existing, _)| existing != key);
        self.update_loaded_changeset(tags);
    }

    /// Merges the loaded changeset's contents into the edited data as one
    /// undoable step, so its primitives can be selected and inspected.
    pub fn merge_changeset_contents(&mut self) {
        let Some(contents) = self.services.changesets.contents.clone() else {
            self.services.changesets.error =
                Some("Load a changeset before merging its contents".to_owned());
            return;
        };
        match self.editor.merge_download(&contents) {
            Ok(report) => {
                self.invalidate_caches();
                if let Some(bounds) = Self::downloaded_bounds(&contents) {
                    self.record_downloaded_area(bounds);
                }
                self.services.changesets.error = None;
                self.shell.set_status(self.shell.tf("Merged changeset contents: {0} added, {1} updated, {2} kept", &[&report.added, &report.updated, &report.kept_local.len()]));
            }
            Err(error) => self.services.changesets.error = Some(error.to_string()),
        }
    }

    /// Opens the loaded changeset's osm.org page in the system browser.
    pub fn open_changeset_in_browser(&mut self) {
        let id = match self.services.changesets.id() {
            Ok(id) => id,
            Err(error) => {
                self.services.changesets.error = Some(error);
                return;
            }
        };
        let base = self.browse_base_url();
        match crate::links::changeset_url_at(&base, id) {
            Some(url) => match crate::links::open_url(&url) {
                Ok(()) => self.shell.set_status(self.shell.tf(
                    "Opened changeset {0} in the browser",
                    &[&id],
                )),
                Err(error) => self.services.changesets.error = Some(error),
            },
            None => {
                self.services.changesets.error =
                    Some("The changeset id must be positive".to_owned())
            }
        }
    }

    /// Adds the changeset's objects as a new data layer, downloading them
    /// first when the manager has not loaded the contents yet.
    pub fn download_changeset_into_layer(&mut self) {
        let id = match self.services.changesets.id() {
            Ok(id) => id,
            Err(error) => {
                self.services.changesets.error = Some(error);
                return;
            }
        };
        let contents = match self.services.changesets.contents.clone() {
            Some(contents) => contents,
            None => match self.api.changeset_download(id) {
                Ok(contents) => {
                    self.services.changesets.contents = Some(contents.clone());
                    contents
                }
                Err(error) => {
                    self.services.changesets.error = Some(error.to_string());
                    return;
                }
            },
        };
        let count = contents.nodes.len() + contents.ways.len() + contents.relations.len();
        if count == 0 {
            self.services.changesets.error =
                Some("The changeset contains no primitives".to_owned());
            return;
        }
        let bounds = Self::downloaded_bounds(&contents);
        self.add_data_layer_from_data(format!("Changeset {id}"), contents);
        if let Some(bounds) = bounds {
            self.record_downloaded_area(bounds);
            self.frame_bounds(bounds);
        }
        self.services.changesets.error = None;
        self.shell.set_status(self.shell.tf(
            "Downloaded changeset {0} into a new layer ({1} primitive(s))",
            &[&id, &count],
        ));
    }

    /// Asks for confirmation before closing the loaded changeset; the prompt
    /// shows how many primitives it holds.
    pub fn request_close_changeset(&mut self) {
        match &self.services.changesets.info {
            Some(info) if info.open => self.services.changesets.confirm_close = true,
            Some(_) => {
                self.services.changesets.error =
                    Some("This changeset is already closed".to_owned())
            }
            None => {
                self.services.changesets.error = Some("Load a changeset first".to_owned())
            }
        }
    }

    /// Closes the loaded changeset after the confirmation.
    pub fn confirm_close_changeset(&mut self) {
        if !self.services.changesets.confirm_close {
            return;
        }
        self.services.changesets.confirm_close = false;
        self.close_loaded_changeset();
    }

    /// Opens JOSM's Close changeset dialog, prefilled with the last uploaded
    /// changeset or the changeset kept open by a conflict.
    pub fn open_close_changeset_dialog(&mut self) {
        self.services.close_changeset.open = true;
        self.services.close_changeset.error = None;
        if self.services.close_changeset.id_input.is_empty() {
            self.services.close_changeset.id_input = if !self.services.changesets.id_input.is_empty() {
                self.services.changesets.id_input.clone()
            } else {
                self.services
                    .conflicts
                    .changeset
                    .map(|id| id.to_string())
                    .unwrap_or_default()
            };
        }
        self.shell.set_status(self.shell.t("Close changeset: load an id or find open changesets"));
    }

    /// Loads the changeset shown by the Close changeset dialog.
    pub fn load_close_changeset(&mut self) {
        let id = match self.services.close_changeset.id() {
            Ok(id) => id,
            Err(error) => {
                self.services.close_changeset.error = Some(error);
                return;
            }
        };
        match self.api.changeset(id) {
            Ok(info) => {
                self.services.close_changeset.info = Some(info);
                self.services.close_changeset.error = None;
            }
            Err(error) => {
                self.services.close_changeset.info = None;
                self.services.close_changeset.error = Some(error.to_string());
            }
        }
    }

    /// Finds the open changesets of the user named in the dialog.
    pub fn find_open_changesets(&mut self) {
        let user = self.services.close_changeset.user.trim().to_owned();
        if user.is_empty() {
            self.services.close_changeset.error = Some("Enter a user name first".to_owned());
            return;
        }
        match self.api.search_changesets(&user, None, true) {
            Ok(results) => {
                self.services.close_changeset.error = None;
                self.services.close_changeset.info = None;
                self.services.close_changeset.results = results;
            }
            Err(error) => {
                self.services.close_changeset.results.clear();
                self.services.close_changeset.error = Some(error.to_string());
            }
        }
    }

    /// Closes the changeset named by the Close changeset dialog.
    pub fn close_dialog_changeset(&mut self) {
        let id = match self.services.close_changeset.id() {
            Ok(id) => id,
            Err(error) => {
                self.services.close_changeset.error = Some(error);
                return;
            }
        };
        match self.api.close_changeset(id) {
            Ok(()) => {
                self.services.close_changeset.error = None;
                if let Some(info) = &mut self.services.close_changeset.info
                    && info.id == id
                {
                    info.open = false;
                }
                self.services
                    .close_changeset
                    .results
                    .retain(|changeset| changeset.id != id);
                if self
                    .services
                    .changesets
                    .info
                    .as_ref()
                    .is_some_and(|info| info.id == id)
                {
                    self.services.changesets.info = None;
                }
                self.shell.set_status(self.shell.tf("Closed changeset {0}", &[&id]));
            }
            Err(error) => self.services.close_changeset.error = Some(error.to_string()),
        }
    }

    /// Closes the loaded changeset (`POST /changeset/{id}/close`).
    pub fn close_loaded_changeset(&mut self) {
        let id = match self.services.changesets.id() {
            Ok(id) => id,
            Err(error) => {
                self.services.changesets.error = Some(error);
                return;
            }
        };
        match self.api.close_changeset(id) {
            Ok(()) => {
                self.services.changesets.error = None;
                self.shell.set_status(self.shell.tf("Closed changeset {0}", &[&id]));
                if let Ok(info) = self.api.changeset(id) {
                    self.services.changesets.info = Some(info);
                }
            }
            Err(error) => self.services.changesets.error = Some(error.to_string()),
        }
    }

    // ------------------------------------------------------------------
    // Geocoding
    // ------------------------------------------------------------------

    /// Opens the place search window.
    pub fn open_geocode_dialog(&mut self) {
        self.services.geocode.open = true;
        self.services.geocode.error = None;
    }

    /// Searches places with Nominatim and lists the results.
    pub fn search_places(&mut self) {
        let query = self.services.geocode.query.clone();
        let endpoint = std::env::var("ROSM_NOMINATIM_URL").ok();
        let found = match endpoint.as_deref() {
            Some(endpoint) => self.api.geocode_at(endpoint, &query),
            None => self.api.geocode(&query),
        };
        match found {
            Ok(results) => {
                let count = results.len();
                self.services.geocode.results = results;
                self.services.geocode.error = None;
                self.shell.set_status(self.shell.tf("Found {0} place(s)", &[&count]));
            }
            Err(error) => {
                self.services.geocode.results.clear();
                self.services.geocode.error = Some(error.to_string());
            }
        }
    }

    /// Centres the map on one geocoding result.
    pub fn go_to_place(&mut self, index: usize) {
        let Some(result) = self.services.geocode.results.get(index).cloned() else {
            return;
        };
        self.map.center_lat = result.lat;
        self.map.center_lon = result.lon;
        if self.map.zoom < 14.0 {
            self.map.zoom = 14.0;
        }
        self.shell.set_status(self.shell.tf("Centred on {0}", &[&result.short_name()]));
    }

    // ------------------------------------------------------------------
    // Settings and OAuth
    // ------------------------------------------------------------------

    /// Applies the chosen API server to the client and resets anything bound
    /// to the old server. Switching servers drops the old bearer/refresh token
    /// and custom OAuth application so neither can be sent to an unrelated
    /// host. Returns the canonical API URL.
    pub fn apply_api_url(&mut self, raw: &str) -> Result<String, String> {
        let canonical = rosm_core::api::canonical_api_url(raw);
        if !rosm_core::api::is_http_url(&canonical) {
            return Err(format!("Invalid OSM API URL: {raw:?}"));
        }
        let old = rosm_core::api::canonical_api_url(&self.services.settings.api_url);
        self.services.settings.api_url = canonical.clone();
        let current = rosm_core::api::api_root_from_base_url(&self.api.config().base_url);
        if canonical != old || canonical != current {
            let mut config = self.api.config().clone();
            if canonical != current {
                config.token = None;
                let settings = &mut self.services.settings;
                settings.refresh_token.clear();
                settings.code.clear();
                settings.code_verifier.clear();
                settings.authorize_link = None;
                settings.redirect = None;
                settings.state.clear();
                settings.oauth_use_defaults = true;
                settings.client_id.clear();
                settings.client_secret.clear();
                settings.authorize_url.clear();
                settings.token_url.clear();
                settings.scope = rosm_core::api::DEFAULT_SCOPES.to_owned();
                settings.redirect_uri = rosm_core::api::DEFAULT_REDIRECT_URI.to_owned();
                settings.error = None;
                settings.message = None;
            }
            config.base_url = rosm_core::api::api_client_base_url(&canonical);
            self.api.set_config(config);
        }
        Ok(canonical)
    }

    /// Builds the OAuth2 authorization URL from the effective settings for
    /// the chosen API server and keeps it for display. Fresh PKCE `state` and
    /// `code_verifier` values are generated; the verifier's S256 challenge is
    /// sent to the browser and the verifier is kept in memory for the token
    /// exchange.
    pub fn oauth_authorize_url(&mut self) -> Result<String, String> {
        let state = fresh_oauth_value();
        let code_verifier = fresh_oauth_value();
        let challenge = rosm_core::api::pkce_code_challenge(&code_verifier);
        let oauth = self.services.settings.effective_oauth();
        let url = rosm_core::api::gui::oauth_authorize_url_with_pkce(
            &oauth.authorize_url,
            &oauth.client_id,
            &oauth.redirect_uri,
            &oauth.scope,
            &state,
            Some(&challenge),
        )
        .map_err(|error| error.to_string())?;
        let settings = &mut self.services.settings;
        settings.state = state;
        settings.code_verifier = code_verifier;
        settings.authorize_link = Some(url.clone());
        Ok(url)
    }

    /// Opens the authorization page in the system browser (best effort) and
    /// listens on the redirect URI for the code, so the exchange can happen
    /// without pasting anything. The URL stays in the dialog for copying.
    pub fn start_oauth_authorization(&mut self) {
        let url = match self.oauth_authorize_url() {
            Ok(url) => url,
            Err(error) => {
                // The Server tab's OAuth fields sit in a scroll area, so the
                // inline error can be out of sight. Mirror it where the owner
                // always sees it: the status bar and the Preferences footer.
                self.services.settings.error = Some(error.clone());
                self.shell.preferences.error = Some(error.clone());
                self.shell.set_status(error);
                return;
            }
        };
        // A new attempt replaces the old listener.
        self.services.settings.redirect = None;
        let redirect_uri = self.services.settings.effective_oauth().redirect_uri;
        let mut listener_error = None;
        match RedirectListener::start(&redirect_uri) {
            Ok(listener) => self.services.settings.redirect = Some(listener),
            Err(error) => listener_error = Some(error),
        }
        match crate::links::open_url(&url) {
            Ok(()) => {
                self.services.settings.error = listener_error.map(|error| {
                    format!("Could not listen for the redirect ({error}); paste the code below")
                });
                let message = "Authorize the application in the browser; the code is captured automatically when the redirect arrives (or paste it below).";
                self.services.settings.message = Some(message.to_owned());
                self.shell.preferences.message = Some(message.to_owned());
                match &self.services.settings.error {
                    Some(error) => {
                        self.shell.preferences.error = Some(error.clone());
                        self.shell.set_status(error.clone());
                    }
                    None => self.shell.set_status(message),
                }
            }
            Err(error) => {
                let error = format!("{error}; open the URL below manually");
                self.services.settings.error = Some(error.clone());
                self.shell.preferences.error = Some(error.clone());
                self.shell.set_status(error);
            }
        }
    }

    /// Polls the redirect listener; when the browser arrives with a code it is
    /// exchanged for a token. Called once per frame from the shell.
    pub fn poll_oauth_redirect(&mut self) {
        // The listener belongs to the account window or to Preferences ->
        // Server. It must survive while the Server tab is open, otherwise the
        // authorization page's redirect is never captured.
        let visible = self.services.settings.open
            || (self.shell.preferences.open
                && self.shell.preferences.tab
                    == crate::ui::preferences::PreferencesTab::Server);
        if !visible {
            self.services.settings.redirect = None;
            return;
        }
        let Some(result) = self
            .services
            .settings
            .redirect
            .as_ref()
            .and_then(RedirectListener::try_recv)
        else {
            return;
        };
        self.services.settings.redirect = None;
        match result {
            Ok(redirect) => {
                if let Some(error) = redirect.error {
                    self.services.settings.error =
                        Some(format!("The authorization was denied: {error}"));
                    return;
                }
                if let Some(state) = redirect.state {
                    if state != self.services.settings.state {
                        self.services.settings.error =
                            Some("The OAuth redirect has an unexpected state; ignored".to_owned());
                        return;
                    }
                }
                match redirect.code {
                    Some(code) => {
                        self.services.settings.code = code;
                        self.exchange_oauth_code();
                    }
                    None => {
                        self.services.settings.error =
                            Some("The OAuth redirect carried no code".to_owned());
                    }
                }
            }
            Err(error) => self.services.settings.error = Some(error),
        }
    }

    /// Stores a token endpoint answer in the API client and the dialog, and
    /// saves the OAuth settings so the token survives a restart.
    fn store_oauth_token(&mut self, token: OAuthToken, what: &str) {
        let mut config = self.api.config().clone();
        config.token = Some(token.access_token);
        self.api.set_config(config);
        let settings = &mut self.services.settings;
        if let Some(refresh) = token.refresh_token {
            settings.refresh_token = refresh;
        }
        settings.code.clear();
        settings.code_verifier.clear();
        settings.error = None;
        settings.message = Some(match token.expires_in {
            Some(seconds) => format!("{what}, valid for {seconds} s"),
            None => what.to_owned(),
        });
        self.shell.set_status(what.to_owned());
        if let Err(error) = self.persist_settings() {
            self.services.settings.error =
                Some(format!("{what}, but it could not be saved: {error}"));
        }
    }

    /// Trades the pasted or redirect-captured authorization code for an
    /// access token using the effective OAuth settings for the chosen API
    /// server (and the PKCE verifier from [`Self::oauth_authorize_url`]).
    pub fn exchange_oauth_code(&mut self) {
        let oauth = self.services.settings.effective_oauth();
        let code = self.services.settings.code.clone();
        let code_verifier = self.services.settings.code_verifier.clone();
        let secret = oauth.client_secret.as_deref().unwrap_or("");
        match self.api.exchange_oauth_code_with_verifier(
            &oauth.token_url,
            &oauth.client_id,
            secret,
            &code,
            &oauth.redirect_uri,
            &code_verifier,
        ) {
            Ok(token) => self.store_oauth_token(token, "OAuth token obtained"),
            Err(error) => self.services.settings.error = Some(error.to_string()),
        }
    }

    /// Refreshes the OAuth access token with the saved refresh token and
    /// stores it in the API client.
    pub fn refresh_oauth_token(&mut self) {
        let oauth = self.services.settings.effective_oauth();
        let refresh_token = self.services.settings.refresh_token.clone();
        let secret = oauth.client_secret.as_deref().unwrap_or("");
        match self
            .api
            .refresh_oauth_token(&oauth.token_url, &oauth.client_id, secret, &refresh_token)
        {
            Ok(token) => self.store_oauth_token(token, "OAuth token refreshed"),
            Err(error) => self.services.settings.error = Some(error.to_string()),
        }
    }

    // ------------------------------------------------------------------
    // Persisted OAuth settings
    // ------------------------------------------------------------------

    /// Loads the settings from `path` and applies them.
    pub fn load_settings_from(&mut self, path: &std::path::Path) -> Result<(), String> {
        let saved = SavedSettings::load(path)?;
        self.apply_saved_settings(&saved);
        self.settings_path = Some(path.to_path_buf());
        Ok(())
    }

    /// Applies one settings snapshot to the running app: the Server dialog
    /// fields, the API client, map style, layers, plugins, dock layout and
    /// every UI preference the config file carries. Called at startup and
    /// when Preferences → Cancel restores the snapshot taken at open.
    pub fn apply_saved_settings(&mut self, saved: &SavedSettings) {
        saved.apply_to_dialog(&mut self.services.settings);
        if saved.api_url.trim().is_empty() {
            // Keep the server chosen by the environment or the built-in
            // default; the field shows what the client will really use.
            self.services.settings.api_url =
                rosm_core::api::api_root_from_base_url(&self.api.config().base_url);
        } else {
            let canonical = rosm_core::api::canonical_api_url(&saved.api_url);
            self.services.settings.api_url = canonical.clone();
            if rosm_core::api::api_root_from_base_url(&self.api.config().base_url) != canonical {
                let mut config = self.api.config().clone();
                config.base_url = rosm_core::api::api_client_base_url(&canonical);
                self.api.set_config(config);
            }
        }
        self.backup.enabled = saved.autosave_enabled;
        self.backup.interval_secs = saved.autosave_interval_secs.max(10);
        self.backup.restore_policy =
            crate::autosave::RestorePolicy::from_key(&saved.session_restore);
        if !saved.access_token.is_empty() {
            let mut config = self.api.config().clone();
            config.token = Some(saved.access_token.clone());
            self.api.set_config(config);
        }
        if !saved.enabled_styles.is_empty() {
            self.map.style.restore_enabled(&saved.enabled_styles);
        } else if !saved.style.is_empty()
            && let Err(error) = self.map.style.select(&saved.style)
        {
            // A style file may have been moved; keep the default style.
            eprintln!("warning: could not restore map style {}: {error}", saved.style);
        }
        self.map
            .style
            .restore_settings(&saved.style_setting_map());
        self.map.set_projection(
            crate::map::Projection::from_id(&saved.projection)
                .unwrap_or(crate::map::Projection::Mercator),
        );
        self.map.area_fill_opacity = saved.area_fill_opacity.clamp(0.0, 1.0);
        self.filters.restore(&saved.filters);
        self.filters.open = false;
        self.shell.recent_files = saved
            .recent_files
            .iter()
            .map(std::path::PathBuf::from)
            .take(crate::ui::Shell::RECENT_LIMIT)
            .collect();
        self.services.download.last_bounds = parse_download_area(&saved.last_download_area);
        self.validator.disabled_tests = saved
            .disabled_validator_tests
            .iter()
            .cloned()
            .collect();
        self.validator.severity_overrides = saved
            .validator_severity
            .iter()
            .filter_map(|line| {
                let (test, severity) = line.split_once('=')?;
                Some((
                    test.to_owned(),
                    crate::validator::severity_from_key(severity)?,
                ))
            })
            .collect();
        self.validator.disabled_checker_styles = saved
            .disabled_checker_styles
            .iter()
            .cloned()
            .collect();
        self.validator.ignored = saved.ignored_validator_errors.iter().cloned().collect();
        self.preset_fill_default = saved.preset_fill_default;
        self.preset_sort_menu = saved.preset_sort_menu;
        self.preset_search_in_tags = saved.preset_search_in_tags;
        self.preset_only_applicable = saved.preset_only_applicable;
        self.plugin_trust = rosm_core::plugin::trust::TrustStore::from_pairs(
            saved
                .plugin_trust
                .iter()
                .map(|(path, hash)| (path.as_str(), hash.as_str())),
        );
        if let Some(dir) = self.plugin_dir.clone() {
            // Re-apply the allow-list to the modules already on disk before
            // the saved enable choices decide what starts.
            self.load_wasm_plugins_from(&dir);
        }
        // The per-plugin setting tables belong to the guests just loaded;
        // only the guest itself can read them back.
        self.plugins.restore_plugin_settings(&saved.plugin_settings);
        self.plugins.apply_saved(&saved.plugins);
        self.shell.shortcuts.restore(&saved.shortcut_overrides);
        self.shell
            .toolbar
            .restore(&saved.toolbar_order, &saved.toolbar_hidden);
        self.shell.menu.restore(
            &saved.menu_order,
            &saved.menu_entries,
            &saved.menu_hidden,
        );
        // The shortcuts above decide whether a plugin map mode may bind.
        self.refresh_plugin_modes();
        self.windows.restore(&saved.window_geometry);
        self.layers.imagery_cache_tiles = saved.imagery_cache_tiles.max(16);
        self.layers.tile_info_visible = saved.imagery_tile_info;
        self.layers.tile_bounds_visible = saved.imagery_tile_bounds;
        self.layers.disabled_imagery = saved.disabled_imagery.iter().cloned().collect();
        self.layers.enabled_imagery = saved.enabled_imagery.iter().cloned().collect();
        self.layers.imagery_bookmarks = saved
            .imagery_offsets
            .iter()
            .filter_map(|(provider, offset)| {
                crate::layers::ImageryOffset::from_setting(offset)
                    .map(|offset| (provider.clone(), offset))
            })
            .collect();
        self.layers.default_imagery = (!saved.imagery_default.is_empty())
            .then(|| saved.imagery_default.clone());
        if let Some(index) = self.layers.add_default_imagery() {
            crate::layer_dock::place_new_layer(
                self,
                crate::layer_dock::LayerRef::Extra(index),
            );
        }
        if let Some(color) = crate::ui::preferences::parse_hex_color(&saved.map_background)
            && !crate::settings::is_legacy_default_background(&saved.map_background)
        {
            self.map.background = color;
        }
        if let Some(color) = crate::ui::preferences::parse_hex_color(&saved.selection_color) {
            self.map.selection_color = color;
        }
        if let Some(color) = crate::ui::preferences::parse_hex_color(&saved.playhead_color) {
            self.map.playhead_color = color;
        }
        self.media.preferred_player =
            (!saved.audio_player.is_empty()).then(|| saved.audio_player.clone());
        self.media.default_sync_offset = saved.audio_sync_offset;
        self.shell.grid.visible = saved.grid_visible;
        self.shell.grid.set_spacing(saved.grid_spacing);
        let origin_ok = |lat: f64, lon: f64| {
            lat.is_finite()
                && lon.is_finite()
                && (-90.0..=90.0).contains(&lat)
                && (-180.0..=180.0).contains(&lon)
        };
        if origin_ok(saved.grid_origin_lat, saved.grid_origin_lon) {
            self.shell.grid.origin_lat = saved.grid_origin_lat;
            self.shell.grid.origin_lon = saved.grid_origin_lon;
        } else {
            eprintln!(
                "warning: ignoring an invalid grid origin ({}, {})",
                saved.grid_origin_lat, saved.grid_origin_lon
            );
            self.shell.grid.origin_lat = 0.0;
            self.shell.grid.origin_lon = 0.0;
        }
        self.shell.grid.engineering = saved.grid_engineering;
        self.shell.grid.set_spacing_m(saved.grid_spacing_m);
        self.shell.grid.set_rotation(saved.grid_rotation);
        if let Some(color) = crate::ui::preferences::parse_hex_color(&saved.grid_color) {
            self.shell.grid.color = color;
        }
        self.shell.ui_scale = saved.ui_scale.clamp(0.7, 2.0);
        self.shell.font_size = saved.font_size.clamp(9.0, 24.0);
        self.map_cursor.preference =
            crate::cursor::MapCursorMode::from_key(&saved.map_cursor);
        self.shell.preferences.language = saved.language.clone();
        self.shell.language = crate::i18n::Language::from_setting(&saved.language);
        self.shell.preferences.direction = saved.text_direction.clone();
        self.shell.preferences.ui_scale = format!("{}", self.shell.ui_scale);
        self.remote_control.port = saved.remote_control_port;
        self.remote_control.port_input = saved.remote_control_port.to_string();
        self.remote_control.auto_start = saved.remote_control_enabled;
        self.remote_control
            .set_allowed_permission_keys(saved.remote_control_allow.iter());
        if self.remote_control.enabled != saved.remote_control_enabled {
            self.remote_control.apply_enabled(saved.remote_control_enabled);
        }
        self.services.upload.strategy = UploadStrategy::from_key(&saved.upload_strategy)
            .unwrap_or(UploadStrategy::SingleRequest);
        self.services.upload.chunk_size = saved.upload_chunk_size.max(1).to_string();
        self.shell.theme = crate::ui::ThemeMode::from_key(&saved.theme);
        self.shell.layers_section_open = saved.left_dock_open;
        self.shell.right_dock_open = saved.right_dock_open;
        self.shell.dialogs_hidden = saved.dialogs_hidden;
        self.shell.tags_section_open = saved.tags_section_open;
        self.shell.relations_section_open = saved.relations_section_open;
        self.shell.changesets_section_open = saved.changesets_section_open;
        self.shell.notes_section_open = saved.notes_section_open;
        self.shell.validator_section_open = saved.validator_section_open;
        self.shell.data_browser_open = saved.data_browser_open;
        self.shell.data_browser_section_open = saved.data_browser_open;
        self.map.show_nodes = saved.show_nodes;
        self.map.show_ways = saved.show_ways;
        self.map.show_downloaded_boundaries = saved.downloaded_boundaries;
        self.shell.viewport_follow = saved.viewport_follow;
        self.shell.performance = crate::adaptive::Settings {
            hud: saved.frame_hud,
            adaptive: saved.adaptive_detail,
            drop_ms: saved.adaptive_drop_ms,
            drop_frames: saved.adaptive_drop_frames,
            recover_ms: saved.adaptive_recover_ms,
            recover_frames: saved.adaptive_recover_frames,
        }
        .sanitized();
        if !self.shell.performance.adaptive {
            self.perf.set_level(crate::adaptive::Level::Full);
        }
        self.map.set_adaptive_level(self.perf.level());
        self.tag_suggestions.enabled = saved.tag_autocomplete;
        self.tag_suggestions.recent = saved
            .recent_tags
            .iter()
            .filter_map(|tag| {
                let (key, value) = tag.split_once('=')?;
                (!key.trim().is_empty() && !value.is_empty())
                    .then(|| (key.to_owned(), value.to_owned()))
            })
            .take(crate::tags::TagSuggestions::MAX_RECENT)
            .collect();
    }

    /// Loads the settings from the default location when there are any; a
    /// missing file is not an error. Called by the desktop shell, not by
    /// tests, so the test runs never touch the real user configuration.
    pub fn load_default_settings(&mut self) -> Result<(), String> {
        for path in crate::mappaint::discover_styles() {
            self.map.style.add_file_entry(path);
        }
        // The on-disk tile cache is a user cache: only an interactive run
        // installs it, so tests and screenshots never write to it.
        if self.persist_ui_settings
            && self.layers.tile_cache.is_none()
            && let Some(dir) = crate::tile_cache::TileCache::default_dir()
        {
            self.layers.init_tile_cache(dir);
        }
        // The imagery catalogue is a cache: read it in the background when
        // present, otherwise fetch it in the background (interactive runs
        // only, never a screenshot or a test).
        if self.persist_ui_settings
            && let Some(path) = crate::imagery_catalogue::default_cache_path()
        {
            if path.is_file() {
                self.layers.imagery_catalogue.start_cache_load(&path);
            } else {
                self.layers.imagery_catalogue.cache_path = Some(path);
                self.layers.imagery_catalogue.start_fetch();
            }
        }
        let Some(path) = SavedSettings::default_path() else {
            self.shell.language = crate::i18n::Language::from_setting(&self.shell.preferences.language);
            return Ok(());
        };
        if path.exists() {
            return self.load_settings_from(&path);
        }
        // One-time migration from the pre-TOML `~/.config/rosm/settings`.
        if let Some(legacy) = SavedSettings::legacy_path()
            && legacy.exists()
        {
            self.load_settings_from(&legacy)?;
            self.settings_path = Some(path.clone());
            if let Err(error) = self.persist_settings() {
                eprintln!("warning: could not migrate the settings to {}: {error}", path.display());
            }
            return Ok(());
        }
        self.settings_path = Some(path);
        self.shell.language = crate::i18n::Language::from_setting(&self.shell.preferences.language);
        Ok(())
    }

    /// Persists the UI state after a theme, dock or layer toggle. Errors are
    /// warnings: a read-only home directory must not break editing.
    pub fn remember_ui_settings(&mut self) {
        if !self.persist_ui_settings {
            return;
        }
        if let Err(error) = self.persist_settings() {
            eprintln!("warning: could not save the settings: {error}");
        }
    }

    /// Saves the OAuth fields and the current access token to `path` (0600 on
    /// Unix) and remembers it for later token updates.
    pub fn save_settings_to(&mut self, path: &std::path::Path) -> Result<(), String> {
        let saved = self.saved_settings();
        saved.save(path)?;
        self.settings_path = Some(path.to_path_buf());
        Ok(())
    }

    /// The current app state as one settings snapshot, the inverse of
    /// [`Self::apply_saved_settings`].
    pub fn saved_settings(&self) -> SavedSettings {
        let mut saved = SavedSettings::from_dialog(
            &self.services.settings,
            self.api.config().token.as_deref(),
        );
        saved.style = self.map.style.source_id.clone();
        saved.enabled_styles = self.map.style.enabled_ids();
        saved.projection = self.map.projection.id().to_owned();
        saved.area_fill_opacity = self.map.area_fill_opacity;
        saved.set_style_setting_map(self.map.style.setting_overrides());
        saved.filters = self.filters.encoded();
        saved.recent_files = self
            .shell
            .recent_files
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        saved.last_download_area = self
            .services
            .download
            .last_bounds
            .map(download_area_text)
            .unwrap_or_default();
        saved.disabled_validator_tests = self
            .validator
            .disabled_tests
            .iter()
            .cloned()
            .collect();
        saved.validator_severity = self
            .validator
            .severity_overrides
            .iter()
            .map(|(test, severity)| {
                format!("{test}={}", crate::validator::severity_key(*severity))
            })
            .collect();
        saved.disabled_checker_styles = self
            .validator
            .disabled_checker_styles
            .iter()
            .cloned()
            .collect();
        saved.ignored_validator_errors = self.validator.ignored.iter().cloned().collect();
        saved.plugins = self.plugins.preferences();
        saved.plugin_settings = self.plugins.plugin_settings();
        saved.plugin_trust = self
            .plugin_trust
            .pairs()
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>();
        saved.shortcut_overrides = self.shell.shortcuts.overrides();
        saved.toolbar_order = self.shell.toolbar.order_keys();
        saved.toolbar_hidden = self.shell.toolbar.hidden_keys();
        saved.menu_order = self.shell.menu.order_keys();
        saved.menu_entries = self.shell.menu.entries_keys();
        saved.menu_hidden = self.shell.menu.hidden_keys();
        saved.window_geometry = self.windows.encode();
        saved.imagery_default = self.layers.default_imagery.clone().unwrap_or_default();
        saved.imagery_cache_tiles = self.layers.imagery_cache_tiles;
        saved.imagery_tile_info = self.layers.tile_info_visible;
        saved.imagery_tile_bounds = self.layers.tile_bounds_visible;
        saved.disabled_imagery = self.layers.disabled_imagery.iter().cloned().collect();
        saved.enabled_imagery = self.layers.enabled_imagery.iter().cloned().collect();
        saved.imagery_offsets = self
            .layers
            .imagery_bookmarks
            .iter()
            .map(|(provider, offset)| (provider.clone(), offset.to_setting()))
            .collect();
        saved.map_background = if self.map.background == crate::map::MAP_BACKGROUND {
            // The default must not be persisted, or a later default change is
            // overridden by the stale saved value.
            String::new()
        } else {
            crate::ui::preferences::color_hex(self.map.background)
        };
        saved.selection_color = crate::ui::preferences::color_hex(self.map.selection_color);
        saved.playhead_color = crate::ui::preferences::color_hex(self.map.playhead_color);
        saved.audio_player = self.media.preferred_player.clone().unwrap_or_default();
        saved.audio_sync_offset = self.media.default_sync_offset;
        saved.grid_visible = self.shell.grid.visible;
        saved.grid_spacing = self.shell.grid.spacing_deg;
        saved.grid_color = crate::ui::preferences::color_hex(self.shell.grid.color);
        saved.grid_origin_lat = self.shell.grid.origin_lat;
        saved.grid_origin_lon = self.shell.grid.origin_lon;
        saved.grid_engineering = self.shell.grid.engineering;
        saved.grid_spacing_m = self.shell.grid.spacing_m;
        saved.grid_rotation = self.shell.grid.rotation_deg;
        saved.ui_scale = self.shell.ui_scale;
        saved.font_size = self.shell.font_size;
        saved.map_cursor = self
            .map_cursor
            .preference
            .map(|mode| mode.key().to_owned())
            .unwrap_or_default();
        saved.language = self.shell.preferences.language.clone();
        saved.text_direction = self.shell.preferences.direction.clone();
        saved.remote_control_enabled = self.remote_control.auto_start;
        saved.remote_control_port = self
            .remote_control
            .port_input
            .trim()
            .parse()
            .unwrap_or(self.remote_control.port);
        saved.remote_control_allow = self.remote_control.allowed_permission_keys();
        saved.upload_strategy = self.services.upload.strategy.key().to_owned();
        saved.upload_chunk_size = self
            .services
            .upload
            .chunk_size
            .trim()
            .parse()
            .unwrap_or(1000)
            .max(1);
        saved.theme = self.shell.theme.key().to_owned();
        saved.left_dock_open = self.shell.layers_section_open;
        saved.right_dock_open = self.shell.right_dock_open;
        saved.dialogs_hidden = self.shell.dialogs_hidden;
        saved.tags_section_open = self.shell.tags_section_open;
        saved.relations_section_open = self.shell.relations_section_open;
        saved.changesets_section_open = self.shell.changesets_section_open;
        saved.notes_section_open = self.shell.notes_section_open;
        saved.validator_section_open = self.shell.validator_section_open;
        saved.data_browser_open = self.shell.data_browser_open;
        saved.show_nodes = self.map.show_nodes;
        saved.show_ways = self.map.show_ways;
        saved.downloaded_boundaries = self.map.show_downloaded_boundaries;
        saved.viewport_follow = self.shell.viewport_follow;
        let performance = self.shell.performance.sanitized();
        saved.frame_hud = performance.hud;
        saved.adaptive_detail = performance.adaptive;
        saved.adaptive_drop_ms = performance.drop_ms;
        saved.adaptive_drop_frames = performance.drop_frames;
        saved.adaptive_recover_ms = performance.recover_ms;
        saved.adaptive_recover_frames = performance.recover_frames;
        saved.tag_autocomplete = self.tag_suggestions.enabled;
        saved.recent_tags = self
            .tag_suggestions
            .recent
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        saved.autosave_enabled = self.backup.enabled;
        saved.autosave_interval_secs = self.backup.interval_secs.max(10);
        saved.session_restore = self.backup.restore_policy.key().to_owned();
        saved.preset_fill_default = self.preset_fill_default;
        saved.preset_sort_menu = self.preset_sort_menu;
        saved.preset_search_in_tags = self.preset_search_in_tags;
        saved.preset_only_applicable = self.preset_only_applicable;
        saved
    }

    /// Saves to the path the settings came from; a no-op when nothing is
    /// configured. Errors are returned for the caller to show.
    pub fn persist_settings(&mut self) -> Result<(), String> {
        if !self.persist_ui_settings {
            return Ok(());
        }
        let Some(path) = self.settings_path.clone() else {
            return Ok(());
        };
        self.save_settings_to(&path)
    }

    /// Applies the Advanced tab's raw configuration text: validates it, writes
    /// it to the config file and reloads every setting from it.
    pub fn apply_config_text(&mut self, text: &str) -> Result<(), String> {
        let path = self
            .settings_path
            .clone()
            .or_else(SavedSettings::default_path)
            .ok_or_else(|| "There is no configuration directory to save to".to_owned())?;
        SavedSettings::parse(text)?;
        SavedSettings::save_text(&path, text)?;
        self.load_settings_from(&path)?;
        Ok(())
    }

    /// The Settings window's Save button: persists to the known path, or to
    /// the default one when the app has none yet.
    pub fn save_oauth_settings(&mut self) {
        let path = self
            .settings_path
            .clone()
            .or_else(SavedSettings::default_path);
        let Some(path) = path else {
            self.services.settings.error =
                Some("There is no configuration directory to save to".to_owned());
            return;
        };
        match self.save_settings_to(&path) {
            Ok(()) => {
                self.services.settings.error = None;
                self.services.settings.message =
                    Some(format!("OAuth settings saved to {}", path.display()));
            }
            Err(error) => self.services.settings.error = Some(error),
        }
    }

    // ------------------------------------------------------------------
    // Conflict resolution
    // ------------------------------------------------------------------

    /// Fills the conflict window from a 409: every conflicting primitive is
    /// fetched from the server so the three versions (mine, server, merged)
    /// can be shown.
    pub fn open_conflict_dialog(&mut self, conflict: UploadConflict) {
        self.services.upload.open = false;
        let mut items = Vec::new();
        let mut fetch_error = None;
        for (kind, id) in conflict.primitives() {
            let primitive = primitive_ref(kind, id);
            let error_version = conflict
                .errors
                .iter()
                .find(|error| error.primitive() == Some((kind, id)))
                .and_then(|error| error.server_version);
            let mut server_unknown = false;
            let (server, server_version) = match self.api.primitive(kind, id) {
                Ok(data) => {
                    let version = primitive_version(&data, primitive)
                        .or(error_version)
                        .unwrap_or(0);
                    let live = crate::osm::is_live(&data, primitive);
                    (live.then_some(data), version)
                }
                Err(error) => {
                    fetch_error = Some(error.to_string());
                    server_unknown = true;
                    (None, error_version.unwrap_or(0))
                }
            };
            let mut item = ConflictItem::new(
                primitive,
                server,
                server_version,
                self.local_version(primitive),
            );
            item.server_unknown = server_unknown;
            items.push(item.with_local(&self.editor.data));
        }
        if items.is_empty() {
            self.services.upload.error = Some(
                "The upload was rejected as a conflict but named no primitive".to_owned(),
            );
            return;
        }
        self.services.conflicts = ConflictDialog {
            open: true,
            changeset: conflict.changeset,
            items,
            error: fetch_error,
            ..ConflictDialog::default()
        };
        self.shell.set_status(self.shell.t(
            "Upload conflict: merge or choose a version for each primitive",
        ));
    }

    fn local_version(&self, primitive: PrimitiveRef) -> u32 {
        match primitive {
            PrimitiveRef::Node(id) => self.editor.data.node(id).map(|node| node.meta.version),
            PrimitiveRef::Way(id) => self.editor.data.way(id).map(|way| way.meta.version),
            PrimitiveRef::Relation(id) => {
                self.editor.data.relation(id).map(|relation| relation.meta.version)
            }
        }
        .unwrap_or(0)
    }

    pub fn set_conflict_choice(&mut self, index: usize, choice: ConflictChoice) {
        if let Some(item) = self.services.conflicts.items.get_mut(index) {
            item.set_default_choice(choice);
        }
    }

    pub fn choose_all_conflicts(&mut self, choice: ConflictChoice) {
        for item in &mut self.services.conflicts.items {
            item.set_default_choice(choice);
        }
    }

    /// Overrides one tag of one conflict: keep the local or the server value.
    pub fn set_conflict_tag_choice(
        &mut self,
        index: usize,
        key: &str,
        choice: ConflictChoice,
    ) {
        if let Some(item) = self.services.conflicts.items.get_mut(index) {
            item.set_tag_choice(key, choice);
        }
    }

    /// Overrides the geometry (position, nodes or members) of one conflict.
    pub fn set_conflict_geometry_choice(&mut self, index: usize, choice: ConflictChoice) {
        if let Some(item) = self.services.conflicts.items.get_mut(index) {
            item.set_geometry_choice(choice);
        }
    }

    /// The tag rows of one conflict: key, local value, server value. A row
    /// where both values differ can be resolved per key.
    #[cfg(test)]
    pub fn conflict_tag_rows(
        &self,
        index: usize,
    ) -> Vec<(String, Option<String>, Option<String>)> {
        self.conflict_tag_table(index)
            .into_iter()
            .map(|row| (row.key, row.mine, row.theirs))
            .collect()
    }

    /// The tag rows with their diff classification, for the merge window's
    /// highlighting.
    pub fn conflict_tag_table(&self, index: usize) -> Vec<ConflictTagRow> {
        self.services
            .conflicts
            .items
            .get(index)
            .map(ConflictItem::tag_rows)
            .unwrap_or_default()
    }

    /// The merged value of one tag under the current choices.
    pub fn conflict_merged_tag(&self, index: usize, key: &str) -> Option<String> {
        self.services
            .conflicts
            .items
            .get(index)
            .and_then(|item| item.merged_tag(key))
    }

    /// The geometry summary of one conflict: what mine and the server have
    /// (position, node count or member count).
    pub fn conflict_geometry(&self, index: usize) -> Option<(String, String)> {
        let item = self.services.conflicts.items.get(index)?;
        let server = item.server.as_ref()?;
        let mine = item.mine.as_ref();
        let (mine, theirs) = match item.primitive {
            PrimitiveRef::Node(id) => (
                mine.and_then(|data| data.node(id))
                    .map(|node| format!("{:.7}, {:.7}", node.lat, node.lon)),
                server
                    .node(id)
                    .map(|node| format!("{:.7}, {:.7}", node.lat, node.lon)),
            ),
            PrimitiveRef::Way(id) => (
                mine.and_then(|data| data.way(id))
                    .map(|way| format!("{} nodes", way.nodes.len())),
                server.way(id).map(|way| format!("{} nodes", way.nodes.len())),
            ),
            PrimitiveRef::Relation(id) => (
                mine.and_then(|data| data.relation(id))
                    .map(|relation| format!("{} members", relation.members.len())),
                server
                    .relation(id)
                    .map(|relation| format!("{} members", relation.members.len())),
            ),
        };
        Some((mine.unwrap_or_default(), theirs.unwrap_or_default()))
    }

    /// The membership of a way or relation conflict: my list, the server's and
    /// the merged one.
    pub fn conflict_membership(&self, index: usize) -> Option<MembershipSummary> {
        self.services
            .conflicts
            .items
            .get(index)
            .and_then(ConflictItem::membership)
    }

    /// The member rows of one relation conflict: index, my member, the
    /// server's. Empty for other primitives or when the server deleted it.
    pub fn conflict_members(
        &self,
        index: usize,
    ) -> Vec<(usize, Option<String>, Option<String>)> {
        let Some(item) = self.services.conflicts.items.get(index) else {
            return Vec::new();
        };
        let PrimitiveRef::Relation(id) = item.primitive else {
            return Vec::new();
        };
        let Some(server) = item.server.as_ref() else {
            return Vec::new();
        };
        let mine = item.mine.as_ref().and_then(|data| data.relation(id)).map(|relation| &relation.members);
        let theirs = server.relation(id).map(|relation| &relation.members);
        let count = mine.map_or(0, Vec::len).max(theirs.map_or(0, Vec::len));
        let label = |member: &rosm_core::model::Member| {
            let reference = member_primitive(member);
            crate::ui::presets::preset_display_name(
                &self.editor.data,
                &self.presets,
                reference,
                self.shell.language,
            )
            .unwrap_or_else(|| member_label(member))
        };
        (0..count)
            .map(|member| {
                (
                    member,
                    mine.and_then(|members| members.get(member)).map(&label),
                    theirs
                        .and_then(|members| members.get(member))
                        .map(&label),
                )
            })
            .collect()
    }

    /// Overrides one relation member (and its role) of one conflict.
    pub fn set_conflict_member_choice(
        &mut self,
        index: usize,
        member: usize,
        choice: ConflictChoice,
    ) {
        if let Some(item) = self.services.conflicts.items.get_mut(index) {
            item.set_member_choice(member, choice);
        }
    }

    /// Shows the next conflict, honouring the unresolved-only filter.
    pub fn next_conflict(&mut self) {
        let visible = self.services.conflicts.visible_indices();
        if visible.is_empty() {
            return;
        }
        let position = visible
            .iter()
            .position(|index| *index == self.services.conflicts.current)
            .map_or(0, |position| (position + 1) % visible.len());
        self.services.conflicts.current = visible[position];
    }

    /// Shows the previous conflict, honouring the unresolved-only filter.
    pub fn previous_conflict(&mut self) {
        let visible = self.services.conflicts.visible_indices();
        if visible.is_empty() {
            return;
        }
        let position = visible
            .iter()
            .position(|index| *index == self.services.conflicts.current)
            .map_or(0, |position| (position + visible.len() - 1) % visible.len());
        self.services.conflicts.current = visible[position];
    }

    /// Applies one decision through the normal edit commands (one undo step)
    /// and marks the conflict resolved.
    pub fn apply_conflict_choice(
        &mut self,
        index: usize,
        choice: ConflictChoice,
    ) -> Result<(), String> {
        self.apply_conflict_item(index, choice)?;
        Ok(())
    }

    /// Applies one decision to every unresolved conflict with the same case
    /// (same conflict kind, primitive type and differing tag keys).
    pub fn apply_to_all_identical(&mut self, index: usize, choice: ConflictChoice) {
        let Some(signature) = self
            .services
            .conflicts
            .items
            .get(index)
            .map(ConflictItem::case_signature)
        else {
            return;
        };
        let matching: Vec<usize> = self
            .services
            .conflicts
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.resolved && item.case_signature() == signature)
            .map(|(index, _)| index)
            .collect();
        for index in matching {
            if let Err(error) = self.apply_conflict_item(index, choice) {
                self.services.conflicts.error = Some(format!(
                    "{}: {error}",
                    self.services.conflicts.items[index].primitive.label()
                ));
                return;
            }
        }
        self.services.conflicts.error = None;
    }

    fn apply_conflict_item(
        &mut self,
        index: usize,
        choice: ConflictChoice,
    ) -> Result<(), String> {
        let Some(mut item) = self.services.conflicts.items.get(index).cloned() else {
            return Err(format!("conflict {index} does not exist"));
        };
        if item.resolved {
            return Ok(());
        }
        // The coarse action governs every field without an override; overrides
        // stay in force so "merged with these per-field choices" applies too.
        item.choice = Some(choice);
        let result = if item.follows(choice) {
            match choice {
                ConflictChoice::KeepMine => {
                    if item.server_version == 0 {
                        Err("the server version is unknown".to_owned())
                    } else {
                        self.editor
                            .adopt_server_version(item.primitive.into(), item.server_version)
                            .map_err(|error| error.to_string())
                    }
                }
                ConflictChoice::KeepTheirs => self
                    .editor
                    .replace_with_server(
                        item.primitive.into(),
                        item.server.as_ref().unwrap_or(&DataSet::default()),
                    )
                    .map_err(|error| error.to_string()),
                ConflictChoice::UseMerged => {
                    let resolved = item.merged_data()?.unwrap_or_default();
                    self.editor
                        .resolve_primitive(item.primitive.into(), &resolved)
                        .map_err(|error| error.to_string())
                }
            }
        } else {
            let resolved = item.merged_data()?.unwrap_or_default();
            self.editor
                .resolve_primitive(item.primitive.into(), &resolved)
                .map_err(|error| error.to_string())
        };
        result?;
        if let Some(slot) = self.services.conflicts.items.get_mut(index) {
            slot.choice = Some(choice);
            slot.resolved = true;
        }
        self.services.conflicts.resolved_order.push(index);
        self.invalidate_caches();
        self.reload_tags();
        Ok(())
    }

    /// Undo hook: an undone conflict resolution puts its conflict back into
    /// the unresolved state. Called by the app after an undo whose command was
    /// a resolution.
    pub fn conflict_undo_hook(&mut self) {
        let Some(index) = self.services.conflicts.resolved_order.pop() else {
            return;
        };
        if let Some(item) = self.services.conflicts.items.get_mut(index) {
            item.resolved = false;
        }
        self.services.conflicts.error = None;
    }

    /// Applies every chosen resolution through the undo stack and retries the
    /// upload in the same changeset. A primitive with per-field overrides is
    /// resolved as one merged command; an unmodified keep mine/theirs keeps
    /// the simpler adopt/replace commands.
    pub fn resolve_conflicts(&mut self) {
        let count = self.services.conflicts.items.len();
        for index in 0..count {
            let item = self.services.conflicts.items[index].clone();
            if item.resolved {
                continue;
            }
            let Some(choice) = item.choice else {
                self.services.conflicts.error = Some(format!(
                    "Choose keep mine, keep theirs or use merged for {}",
                    item.primitive.label()
                ));
                return;
            };
            if let Err(error) = self.apply_conflict_item(index, choice) {
                self.services.conflicts.error =
                    Some(format!("{}: {error}", item.primitive.label()));
                return;
            }
        }
        self.retry_conflict_upload();
    }

    /// Sends the resolved data again; a second 409 reopens the merge window
    /// with the fresh server state.
    fn retry_conflict_upload(&mut self) {
        let changeset = self.services.conflicts.changeset;
        // An upload into the user's existing changeset leaves it open.
        let existing_target = changeset.is_some_and(|changeset| {
            self.services.upload.target.is_existing()
                && self.services.upload.existing_id.trim().parse::<i64>().ok()
                    == Some(changeset)
        });
        if self.pending_upload_count() == 0 {
            if let Some(changeset) = changeset
                && !existing_target
            {
                let _ = self.api.close_changeset(changeset);
            }
            self.services.conflicts = ConflictDialog::default();
            self.shell
                .set_status(self.shell.t("Conflicts resolved: nothing left to upload"));
            return;
        }
        match changeset {
            Some(changeset) => {
                let change =
                    rosm_core::api::build_osm_change_in(&self.editor.data, Some(changeset));
                match self.api.upload_diff(changeset, &change) {
                    Ok(diff) => {
                        if !existing_target {
                            let _ = self.api.close_changeset(changeset);
                        }
                        self.finish_upload(changeset, &diff);
                        self.services.conflicts = ConflictDialog::default();
                    }
                    Err(ApiError::Conflict(conflict)) => self.open_conflict_dialog(conflict),
                    Err(error) => self.services.conflicts.error = Some(error.to_string()),
                }
            }
            None => self.upload_changes_unchecked(),
        }
    }
}


fn member_primitive(member: &rosm_core::model::Member) -> PrimitiveRef {
    match member.kind.as_str() {
        "node" => PrimitiveRef::Node(member.id),
        "way" => PrimitiveRef::Way(member.id),
        _ => PrimitiveRef::Relation(member.id),
    }
}

fn primitive_ref(kind: PrimitiveKind, id: i64) -> PrimitiveRef {    match kind {
        PrimitiveKind::Node => PrimitiveRef::Node(id),
        PrimitiveKind::Way => PrimitiveRef::Way(id),
        PrimitiveKind::Relation => PrimitiveRef::Relation(id),
    }
}

fn primitive_version(data: &DataSet, primitive: PrimitiveRef) -> Option<u32> {
    match primitive {
        PrimitiveRef::Node(id) => data.node(id).map(|node| node.meta.version),
        PrimitiveRef::Way(id) => data.way(id).map(|way| way.meta.version),
        PrimitiveRef::Relation(id) => data.relation(id).map(|relation| relation.meta.version),
    }
}

/// What a remote-control `/import` body carried.
enum ImportedData {
    Osm(DataSet),
    Gpx(rosm_core::gpx::Gpx),
}

/// Decodes a fetched remote-control import body: an optional gzip/bzip2
/// wrapper (magic bytes, not the URL's extension), then OSM XML, GPX or PBF by
/// content. Used by `/import`.
fn decode_import_bytes(bytes: &[u8]) -> Result<ImportedData, String> {
    let bytes = rosm_core::formats::decompress(bytes)?;
    match rosm_core::formats::payload(&bytes) {
        Some(rosm_core::formats::Payload::Gpx) => {
            let text = String::from_utf8(bytes)
                .map_err(|error| format!("the GPX data is not UTF-8: {error}"))?;
            Ok(ImportedData::Gpx(rosm_core::gpx::parse(&text)))
        }
        Some(rosm_core::formats::Payload::Pbf) => {
            rosm_core::pbf::read_bytes(&bytes).map(ImportedData::Osm)
        }
        Some(rosm_core::formats::Payload::OsmXml) | None => {
            Ok(ImportedData::Osm(rosm_core::xml::parse_bytes(&bytes)))
        }
    }
}

fn kind_of(primitive: PrimitiveRef) -> PrimitiveKind {
    match primitive {
        PrimitiveRef::Node(_) => PrimitiveKind::Node,
        PrimitiveRef::Way(_) => PrimitiveKind::Way,
        PrimitiveRef::Relation(_) => PrimitiveKind::Relation,
    }
}

/// Copies every primitive of one downloaded set into another. The update
/// actions fetch one primitive at a time but merge the whole result once.
fn absorb(target: &mut DataSet, source: &DataSet) {
    for node in source.nodes.values() {
        target.insert_node(node.clone());
    }
    for way in source.ways.values() {
        target.insert_way(way.clone());
    }
    for relation in source.relations.values() {
        target.insert_relation(relation.clone());
    }
}

/// A random-enough OAuth `state`/PKCE verifier: the time, the process and an
/// in-process counter (no RNG dependency is needed for a one-shot desktop
/// flow). The result is 56 lowercase hex characters, inside RFC 7636's
/// 43..128 unreserved-character range.
fn fresh_oauth_value() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:032x}{:08x}{count:016x}", std::process::id())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use rosm_core::api::gui::{ApiConfig, OsmApi};
    use rosm_core::api::{HttpRequest, HttpResponse, Transport};

    use super::*;

    struct MockTransport {
        requests: RefCell<Vec<HttpRequest>>,
        responses: RefCell<Vec<HttpResponse>>,
    }

    struct Shared(Rc<MockTransport>);

    impl Transport for Shared {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, ApiError> {
            self.0.requests.borrow_mut().push(request.clone());
            if self.0.responses.borrow().is_empty() {
                return Err(ApiError::Http("no canned response".to_owned()));
            }
            Ok(self.0.responses.borrow_mut().remove(0))
        }
    }

    fn app_with(responses: Vec<HttpResponse>) -> (RosmApp, Rc<MockTransport>) {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='52.9' lon='8.4'/></osm>",
        ));
        let transport = Rc::new(MockTransport {
            requests: RefCell::new(Vec::new()),
            responses: RefCell::new(responses),
        });
        app.api = OsmApi::offline(
            ApiConfig::new("https://example.test/api/0.6", Some("token".to_owned())),
            Box::new(Shared(transport.clone())),
        );
        (app, transport)
    }

    #[test]
    fn download_primitive_prefills_the_single_selection() {
        let (mut app, _transport) = app_with(Vec::new());
        app.select_primitive(crate::osm::PrimitiveRef::Node(1));
        app.open_download_primitive_dialog();
        assert!(app.services.download.open);
        assert_eq!(app.services.download.tab, DownloadTab::Coordinates);
        assert_eq!(app.services.download.object_id, "node 1");

        app.shell.selection.set_many([
            crate::osm::PrimitiveRef::Node(1),
            crate::osm::PrimitiveRef::Node(2),
        ]);
        app.open_download_primitive_dialog();
        assert_eq!(app.services.download.object_id, "");
    }

    #[test]
    fn update_data_downloads_the_loaded_area_and_merges_it() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='1' lat='52.9' lon='8.4'/></osm>",
        )]);
        app.update_data();
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].url.contains("map?bbox="), "{}", requests[0].url);
        assert!(
            app.shell.status.contains("Downloaded"),
            "{}",
            app.shell.status
        );

        let mut empty = RosmApp::new(DataSet::default());
        empty.update_data();
        assert!(empty.shell.status.contains("no loaded data"));
    }

    #[test]
    fn update_selection_refetches_the_selected_primitive_once() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='1' version='2' lat='53.0' lon='9.0'/></osm>",
        )]);
        app.select_primitive(PrimitiveRef::Node(1));
        let undo_before = app.editor.undo_len();
        app.update_selection();
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].url.ends_with("/node/1"), "{}", requests[0].url);
        assert_eq!(app.data().node(1).unwrap().lat, 53.0);
        assert_eq!(app.data().node(1).unwrap().meta.version, 2);
        assert_eq!(app.editor.undo_len(), undo_before + 1);
        assert!(app.shell.status.contains("Updated 1 selection"), "{}", app.shell.status);
        app.undo();
        assert_eq!(app.data().node(1).unwrap().lat, 52.9);

        app.clear_selection();
        app.update_selection();
        assert!(app.shell.status.contains("Select the objects"));
    }

    #[test]
    fn update_modified_keeps_local_edits_and_needs_a_modified_saved_object() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='1' version='2' lat='53.0' lon='9.0'/></osm>",
        )]);
        app.update_modified();
        assert!(transport.requests.borrow().is_empty());
        assert!(app.shell.status.contains("no modified saved objects"));

        app.editor.data.nodes.get_mut(&1).unwrap().modified = true;
        assert!(app.can_update_modified());
        app.update_modified();
        assert_eq!(transport.requests.borrow().len(), 1);
        assert!(transport.requests.borrow()[0].url.ends_with("/node/1"));
        assert_eq!(
            app.data().node(1).unwrap().lat,
            52.9,
            "the local edit is kept like the download merge"
        );
        assert!(app.shell.status.contains("local edits kept"), "{}", app.shell.status);
    }

    #[test]
    fn download_referrers_fetches_the_parent_objects() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'>
               <way id='8'><nd ref='1'/></way>
               <relation id='9'><member type='way' ref='8' role=''/></relation>
             </osm>",
        )]);
        app.select_primitive(PrimitiveRef::Node(1));
        app.download_referrers();
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].url.ends_with("/node/1/referrers"), "{}", requests[0].url);
        assert!(app.data().way(8).is_some());
        assert!(app.data().relation(9).is_some());
        assert!(app.shell.status.contains("Downloaded 2 parent"), "{}", app.shell.status);

        app.clear_selection();
        app.download_referrers();
        assert!(app.shell.status.contains("Select saved objects"));
    }

    #[test]
    fn download_bounds_parse_and_normalize() {
        let mut dialog = DownloadDialog {
            min_lat: "52.9".to_owned(),
            min_lon: "8.4".to_owned(),
            max_lat: "52.8".to_owned(),
            max_lon: "8.2".to_owned(),
            ..DownloadDialog::default()
        };
        let bounds = dialog.bounds().unwrap();
        assert_eq!(bounds.min_lat, 52.8);
        assert_eq!(bounds.max_lon, 8.4);
        dialog.min_lat = "north".to_owned();
        assert!(dialog.bounds().unwrap_err().contains("min latitude"));
    }

    fn bbox(min_lat: f64, min_lon: f64, max_lat: f64, max_lon: f64) -> Bounds {
        Bounds::new((min_lat, min_lon), (max_lat, max_lon))
    }

    #[test]
    fn download_size_reports_degrees_and_the_api_limit() {
        let size = DownloadSize::of(bbox(52.0, 8.0, 52.1, 8.2));
        assert!((size.width_deg - 0.2).abs() < 1e-9);
        assert!((size.height_deg - 0.1).abs() < 1e-9);
        assert!((size.area_deg2 - 0.02).abs() < 1e-9);
        assert!(!size.is_too_large());
        assert_eq!(size.warning(), None);
        assert!(size.summary().contains("0.0200 square degrees"), "{}", size.summary());

        let large = DownloadSize::of(bbox(52.0, 8.0, 52.6, 8.6));
        assert!((large.area_deg2 - 0.36).abs() < 1e-9);
        assert!(large.is_too_large());
        let warning = large.warning().expect("the limit is reported");
        assert!(warning.contains("0.25"), "{warning}");
        assert!(warning.contains("50,000 nodes"), "{warning}");
    }

    #[test]
    fn the_download_box_can_be_moved_and_resized() {
        let bounds = bbox(52.0, 8.0, 52.1, 8.2);
        let moved = move_bounds(bounds, 0.1, -0.05);
        assert!((moved.min_lat - 52.1).abs() < 1e-9);
        assert!((moved.max_lon - 8.15).abs() < 1e-9);
        assert!((moved.max_lat - moved.min_lat - 0.1).abs() < 1e-9);

        let resized = resize_bounds(bounds, BBoxCorner::NorthEast, 52.3, 8.5);
        assert!((resized.max_lat - 52.3).abs() < 1e-9);
        assert!((resized.max_lon - 8.5).abs() < 1e-9);
        assert_eq!(resized.min_lat, bounds.min_lat);
        assert_eq!(resized.min_lon, bounds.min_lon);

        // A corner dragged past the opposite one keeps a tiny positive span.
        let collapsed = resize_bounds(bounds, BBoxCorner::SouthWest, 53.0, 9.0);
        assert!(collapsed.min_lat < collapsed.max_lat);
        assert!(collapsed.min_lon < collapsed.max_lon);
    }

    #[test]
    fn the_download_box_drag_modes_hit_handles_the_inside_and_the_outside() {
        let map = MapView::default();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0));
        // A box around the map centre at the default view.
        let (lat, lon) = map.lat_lon_at(rect, rect.center());
        let bounds = bbox(lat - 1.0, lon - 1.0, lat + 1.0, lon + 1.0);
        let box_rect = bbox_screen_rect(&map, rect, bounds);
        let plain = DragModifiers::default();
        assert_eq!(
            bbox_drag_mode(&map, rect, bounds, box_rect.left_top(), 10.0, plain),
            BBoxDragMode::Resize(BBoxCorner::NorthWest)
        );
        // A plain drag inside the box moves it; anywhere outside starts a new
        // selection and removes the old box.
        assert_eq!(
            bbox_drag_mode(&map, rect, bounds, box_rect.center(), 10.0, plain),
            BBoxDragMode::Move
        );
        assert_eq!(
            bbox_drag_mode(&map, rect, bounds, rect.min + egui::vec2(2.0, 2.0), 10.0, plain),
            BBoxDragMode::NewSelection
        );
        // Alt always pans; Shift draws a new box anywhere.
        assert_eq!(
            bbox_drag_mode(
                &map,
                rect,
                bounds,
                box_rect.center(),
                10.0,
                DragModifiers { shift: false, alt: true, secondary: false }
            ),
            BBoxDragMode::Pan
        );
        assert_eq!(
            bbox_drag_mode(
                &map,
                rect,
                bounds,
                rect.min + egui::vec2(2.0, 2.0),
                10.0,
                DragModifiers { shift: true, alt: false, secondary: false }
            ),
            BBoxDragMode::NewSelection
        );
        let drawn = drag_bounds(52.0, 8.0, 51.0, 9.0);
        assert_eq!(drawn.min_lat, 51.0);
        assert_eq!(drawn.max_lon, 9.0);
        assert_eq!(drag_bounds(52.0, 8.0, 51.0, 9.0), drawn);
    }

    #[test]
    fn right_drag_pans_the_download_map_anywhere() {
        let map = MapView::default();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0));
        let (lat, lon) = map.lat_lon_at(rect, rect.center());
        let bounds = bbox(lat - 1.0, lon - 1.0, lat + 1.0, lon + 1.0);
        let box_rect = bbox_screen_rect(&map, rect, bounds);
        let right = DragModifiers {
            shift: false,
            alt: false,
            secondary: true,
        };
        // Over the box, on a corner and outside it: a right drag always pans.
        for pos in [
            box_rect.center(),
            box_rect.left_top(),
            rect.min + egui::vec2(2.0, 2.0),
        ] {
            assert_eq!(
                bbox_drag_mode(&map, rect, bounds, pos, 10.0, right),
                BBoxDragMode::Pan,
                "{pos:?}"
            );
        }
        // The other modifiers do not take the pan away from the right button.
        for modifiers in [
            DragModifiers {
                shift: true,
                alt: false,
                secondary: true,
            },
            DragModifiers {
                shift: false,
                alt: true,
                secondary: true,
            },
        ] {
            assert_eq!(
                bbox_drag_mode(&map, rect, bounds, box_rect.center(), 10.0, modifiers),
                BBoxDragMode::Pan
            );
        }
    }

    #[test]
    fn a_too_large_download_asks_for_confirmation_first() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='2' lat='10.0' lon='20.0'/></osm>",
        )]);
        app.services.download.open = true;
        app.services
            .download
            .set_bounds(bbox(52.0, 8.0, 52.6, 8.6));

        app.download_from_osm();
        assert!(
            transport.requests.borrow().is_empty(),
            "the first Download refuses to send such a large box"
        );
        assert!(app.services.download.open);
        assert!(app.services.download.confirm_large);
        assert!(
            app.services
                .download
                .error
                .as_deref()
                .unwrap()
                .contains("0.25"),
            "{:?}",
            app.services.download.error
        );

        // The second Download is the confirmation.
        app.download_from_osm();
        assert_eq!(transport.requests.borrow().len(), 1);
        assert!(!app.services.download.open);
    }

    #[test]
    fn changing_the_download_box_clears_the_confirmation() {
        let mut dialog = DownloadDialog::default();
        dialog.set_bounds(bbox(52.0, 8.0, 52.6, 8.6));
        dialog.confirm_large = true;
        dialog.set_bounds(bbox(52.0, 8.0, 52.1, 8.1));
        assert!(!dialog.confirm_large);
    }

    #[test]
    fn opening_the_download_dialog_preselects_the_view_and_fits_the_map() {
        let (mut app, _) = app_with(vec![]);
        app.set_view(52.9, 8.4, 12.0);
        app.last_map_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        ));
        app.open_download_dialog();
        assert!(app.services.download.open);
        assert!(app.services.download.needs_fit);
        assert!(
            app.services.download.background.is_some(),
            "the overview map has an OSM tile layer"
        );
        let bounds = app.services.download.bounds().unwrap();
        assert!(bounds.min_lat < 52.9 && bounds.max_lat > 52.9);
        assert!(bounds.min_lon < 8.4 && bounds.max_lon > 8.4);
    }

    #[test]
    fn download_merges_the_server_data() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='1' lat='52.95' lon='8.45'/>\
             <node id='2' lat='52.96' lon='8.46'/></osm>",
        )]);
        app.open_download_dialog();
        app.download_from_osm();
        assert!(!app.services.download.open);
        assert_eq!(app.data().node(1).unwrap().lat, 52.95);
        assert!(app.data().node(2).is_some());
        assert!(app.editor.can_undo());
        assert_eq!(transport.requests.borrow().len(), 1);
    }

    #[test]
    fn download_in_view_frames_the_viewed_area() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='1' lat='52.95' lon='8.45'/>\
             <node id='2' lat='10.0' lon='20.0'/></osm>",
        )]);
        app.set_view(52.9, 8.4, 12.0);
        app.last_map_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        ));
        let view = (app.map.center_lat, app.map.center_lon, app.map.zoom);

        app.download_in_view();

        assert_eq!(transport.requests.borrow().len(), 1);
        assert!(
            transport.requests.borrow()[0].url.contains("bbox="),
            "{}",
            transport.requests.borrow()[0].url
        );
        assert!(app.data().node(2).is_some(), "the server data was merged");
        assert!(
            app.shell.status.contains("Downloaded"),
            "{}",
            app.shell.status
        );
        // The downloaded box is the padded view, so the fit keeps it centred
        // and applies its margin to the zoom instead of freezing the view.
        assert!((app.map.center_lat - view.0).abs() < 1e-3);
        assert!((app.map.center_lon - view.1).abs() < 1e-3);
        assert!(
            (app.map.zoom - view.2).abs() > 1e-9,
            "a successful download frames the downloaded area"
        );
        assert!(!app.services.download.open, "no dialog for the quick action");
    }

    #[test]
    fn a_dialog_download_frames_the_requested_area() {
        let (mut app, _) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='2' lat='10.0' lon='20.0'/></osm>",
        )]);
        app.set_view(52.9, 8.4, 12.0);
        app.last_map_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        ));
        let old_zoom = app.map.zoom;
        app.open_download_dialog();
        app.services
            .download
            .set_bounds(bbox(10.0, 20.0, 10.2, 20.2));
        app.download_from_osm();
        assert!(!app.services.download.open);
        assert!(
            (app.map.center_lat - 10.1).abs() < 1e-3,
            "{}",
            app.map.center_lat
        );
        assert!(
            (app.map.center_lon - 20.1).abs() < 1e-3,
            "{}",
            app.map.center_lon
        );
        assert!(
            (app.map.zoom - old_zoom).abs() > 1e-9,
            "the map zooms to the downloaded box"
        );
    }

    #[test]
    fn a_second_download_extends_the_layer_extent_instead_of_replacing_it() {
        let (mut app, _) = app_with(vec![
            HttpResponse::ok(
                "<osm version='0.6'><node id='2' lat='10.05' lon='20.05'/></osm>",
            ),
            HttpResponse::ok(
                "<osm version='0.6'><node id='3' lat='30.05' lon='40.05'/></osm>",
            ),
        ]);
        app.set_view(52.9, 8.4, 12.0);
        app.last_map_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        ));
        app.open_download_dialog();
        app.services
            .download
            .set_bounds(bbox(10.0, 20.0, 10.1, 20.1));
        app.download_from_osm();
        app.services
            .download
            .set_bounds(bbox(30.0, 40.0, 30.1, 40.1));
        app.download_from_osm();
        let extent = &app.data_layers.items[app.data_layers.active].extent;
        assert_eq!(extent.areas().len(), 2, "both downloads are kept");
        assert!(extent.contains(10.05, 20.05));
        assert!(extent.contains(30.05, 40.05));
        assert!(
            !extent.contains(20.0, 30.0),
            "the gap between the two areas was never downloaded"
        );
        let last = app.services.download.last_bounds.expect("last area");
        assert!((last.min_lat - 30.0).abs() < 1e-9 && (last.max_lat - 30.1).abs() < 1e-9);
    }

    #[test]
    fn a_layer_with_data_preselects_the_view_over_the_last_area() {
        let (mut app, _) = app_with(Vec::new());
        app.set_view(52.9, 8.4, 12.0);
        app.last_map_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        ));
        app.services.download.last_bounds = Some(bbox(10.0, 20.0, 10.2, 20.2));
        app.open_download_dialog();
        let bounds = app.services.download.bounds().unwrap();
        let view = app.view_bounds().expect("the view is known");
        assert!((bounds.min_lat - view.min_lat).abs() < 1e-6);
        assert!((bounds.min_lon - view.min_lon).abs() < 1e-6);
        assert!((bounds.max_lat - view.max_lat).abs() < 1e-6);
        assert!((bounds.max_lon - view.max_lon).abs() < 1e-6);
    }

    #[test]
    fn an_empty_layer_reopens_the_download_dialog_on_the_last_area() {
        let mut app = RosmApp::new(DataSet::default());
        app.set_view(52.9, 8.4, 12.0);
        app.services.download.last_bounds = Some(bbox(10.0, 20.0, 10.2, 20.2));
        app.open_download_dialog();
        let bounds = app.services.download.bounds().unwrap();
        assert!((bounds.min_lat - 10.0).abs() < 1e-6);
        assert!((bounds.min_lon - 20.0).abs() < 1e-6);
        assert!((bounds.max_lat - 10.2).abs() < 1e-6);
        assert!((bounds.max_lon - 20.2).abs() < 1e-6);
    }

    #[test]
    fn an_empty_layer_without_a_last_area_falls_back_to_the_padded_view() {
        let mut app = RosmApp::new(DataSet::default());
        app.set_view(52.9, 8.4, 12.0);
        app.last_map_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        ));
        app.open_download_dialog();
        let bounds = app.services.download.bounds().unwrap();
        let expected = app.view_bounds().expect("the view is known").padded(0.01);
        assert!((bounds.min_lat - expected.min_lat).abs() < 1e-6);
        assert!((bounds.min_lon - expected.min_lon).abs() < 1e-6);
        assert!((bounds.max_lat - expected.max_lat).abs() < 1e-6);
        assert!((bounds.max_lon - expected.max_lon).abs() < 1e-6);
    }

    #[test]
    fn the_last_download_area_survives_a_settings_round_trip() {
        let (mut app, _) = app_with(Vec::new());
        app.services.download.last_bounds = Some(bbox(10.0, 20.0, 10.2, 20.2));
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-last-download-{}-{}.toml",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        app.save_settings_to(&path).unwrap();
        let (mut loaded, _) = app_with(Vec::new());
        loaded.load_settings_from(&path).unwrap();
        let bounds = loaded.services.download.last_bounds.expect("restored area");
        assert!((bounds.min_lat - 10.0).abs() < 1e-9);
        assert!((bounds.min_lon - 20.0).abs() < 1e-9);
        assert!((bounds.max_lat - 10.2).abs() < 1e-9);
        assert!((bounds.max_lon - 20.2).abs() < 1e-9);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn download_in_view_needs_a_known_view() {
        let (mut app, transport) = app_with(vec![]);
        app.download_in_view();
        assert!(transport.requests.borrow().is_empty());
        assert!(
            app.shell.status.contains("view is not known"),
            "{}",
            app.shell.status
        );
    }

    #[test]
    fn download_to_new_layer_creates_it_and_frames_the_download() {
        let (mut app, _) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='2' lat='10.0' lon='20.0'/></osm>",
        )]);
        app.set_view(52.9, 8.4, 12.0);
        app.last_map_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        ));
        let view = (app.map.center_lat, app.map.center_lon, app.map.zoom);
        app.open_download_dialog();
        let requested = app.services.download.bounds().unwrap();
        app.services.download.new_layer = true;
        app.download_from_osm();

        assert_eq!(app.data_layer_count(), 2, "the download opened a new layer");
        assert!(app.data().node(2).is_some());
        assert!(
            app.data().node(1).is_none(),
            "the new layer holds only the download"
        );
        let extent = &app.data_layers.items[app.data_layers.active].extent;
        assert!(
            !extent.is_empty(),
            "the new layer records the downloaded extent for the hatch"
        );
        assert!(extent.contains(
            (requested.min_lat + requested.max_lat) / 2.0,
            (requested.min_lon + requested.max_lon) / 2.0
        ));
        assert!((app.map.center_lat - view.0).abs() < 1e-3);
        assert!((app.map.center_lon - view.1).abs() < 1e-3);
        assert!(
            (app.map.zoom - view.2).abs() > 1e-9,
            "a successful download frames the downloaded area"
        );
        assert!(!app.services.download.open);
    }

    #[test]
    fn a_remote_load_and_zoom_downloads_merges_selects_and_frames() {
        use crate::remote_control::{RemoteCommand, RemoteObject};
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='2' lat='10.1' lon='20.1'/></osm>",
        )]);
        app.set_view(52.9, 8.4, 12.0);
        app.last_map_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 600.0),
        ));
        app.apply_remote_command(RemoteCommand::LoadAndZoom {
            min_lat: 10.0,
            min_lon: 20.0,
            max_lat: 10.2,
            max_lon: 20.2,
            select: vec![RemoteObject::Node(2)],
        });
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].url.contains("map?bbox="), "{}", requests[0].url);
        assert!(app.data().node(2).is_some(), "the download was merged");
        assert_eq!(
            app.shell.selection.items(),
            &[crate::osm::PrimitiveRef::Node(2)]
        );
        assert!(
            app.shell.status.contains("Remote control"),
            "{}",
            app.shell.status
        );
    }

    #[test]
    fn a_remote_load_object_fetches_and_selects_the_object() {
        use crate::remote_control::{RemoteCommand, RemoteObject};
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='2' lat='10.1' lon='20.1'/></osm>",
        )]);
        app.apply_remote_command(RemoteCommand::LoadObject {
            objects: vec![RemoteObject::Node(2)],
            relation_members: false,
        });
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].url.ends_with("/node/2"), "{}", requests[0].url);
        assert!(app.data().node(2).is_some());
        assert_eq!(
            app.shell.selection.items(),
            &[crate::osm::PrimitiveRef::Node(2)]
        );
    }

    #[test]
    fn download_to_the_active_layer_keeps_one_layer() {
        let (mut app, _) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='2' lat='10.0' lon='20.0'/></osm>",
        )]);
        app.open_download_dialog();
        app.services.download.new_layer = false;
        app.download_from_osm();
        assert_eq!(app.data_layer_count(), 1);
        assert!(app.data().node(1).is_some());
        assert!(app.data().node(2).is_some());
    }

    #[test]
    fn a_server_area_refusal_shows_the_osm_bbox_guidance() {
        let (mut app, _) = app_with(vec![HttpResponse::status(
            400,
            "The maximum bbox size is 0.25, but your bbox is 0.4",
        )]);
        app.open_download_dialog();
        app.download_from_osm();
        let error = app.services.download.error.as_deref().unwrap();
        assert!(error.contains("0.25"), "{error}");
        assert!(error.contains("50,000 nodes"), "{error}");
        assert!(!error.contains("HTTP 400"), "{error}");
    }

    #[test]
    fn the_places_tab_builds_a_radius_box_and_parses_object_ids() {
        let mut dialog = DownloadDialog {
            place_results: vec![rosm_core::api::GeocodeResult {
                display_name: "Berlin, Germany".to_owned(),
                lat: 52.52,
                lon: 13.405,
                kind: Some("city".to_owned()),
            }],
            place_radius_km: "1.0".to_owned(),
            ..DownloadDialog::default()
        };
        let bounds = dialog.place_bounds(0).unwrap();
        assert!((bounds.max_lat - bounds.min_lat - 2.0 / 111.32).abs() < 1e-9);
        assert!((bounds.min_lon - 13.405).abs() < 0.02);
        dialog.place_radius_km = "0".to_owned();
        assert!(dialog.place_bounds(0).is_err());

        for (text, kind, id) in [
            ("node 12", PrimitiveKind::Node, 12),
            ("way 3", PrimitiveKind::Way, 3),
            ("relation 4", PrimitiveKind::Relation, 4),
            ("n7", PrimitiveKind::Node, 7),
            ("w8", PrimitiveKind::Way, 8),
            ("r9", PrimitiveKind::Relation, 9),
            ("10", PrimitiveKind::Node, 10),
        ] {
            let dialog = DownloadDialog {
                object_id: text.to_owned(),
                ..DownloadDialog::default()
            };
            assert_eq!(dialog.object_primitive().unwrap(), (kind, id), "{text}");
        }
        let dialog = DownloadDialog {
            object_id: "way zero".to_owned(),
            ..DownloadDialog::default()
        };
        assert!(dialog.object_primitive().is_err());
    }

    #[test]
    fn download_object_fetches_the_primitive_by_id() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='5' version='2' lat='52.9' lon='8.4'/></osm>",
        )]);
        app.open_download_dialog();
        app.services.download.object_id = "node 5".to_owned();
        app.download_object();
        assert_eq!(transport.requests.borrow().len(), 1);
        assert!(transport.requests.borrow()[0].url.ends_with("/node/5"));
        assert!(app.data().node(5).is_some());
        assert!(!app.services.download.open);
    }

    #[test]
    fn upload_is_enabled_only_while_there_are_changes() {
        let (mut app, _) = app_with(vec![]);
        assert!(!app.can_upload());
        app.move_node_to(1, 52.91, 8.41);
        assert!(app.can_upload());
        app.undo();
        assert!(!app.can_upload(), "undo removes the pending change");
    }

    #[test]
    fn a_failed_download_keeps_the_dialog_open_with_the_error() {
        let (mut app, _) = app_with(vec![HttpResponse::status(500, "boom")]);
        app.open_download_dialog();
        app.download_from_osm();
        assert!(app.services.download.open);
        assert!(
            app.services
                .download
                .error
                .as_deref()
                .unwrap()
                .contains("500")
        );
    }

    #[test]
    fn download_along_a_way_buffers_the_bounds_and_downloads() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='1' lat='52.9' lon='8.4'/></osm>",
        )]);
        app.editor.data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='52.9' lon='8.4'/>
               <node id='2' lat='52.9' lon='8.41'/>
               <way id='10'><nd ref='1'/><nd ref='2'/></way>
             </osm>",
        ).into();
        app.shell.selection.set(PrimitiveRef::Way(10));
        app.open_download_along_dialog();
        assert!(app.services.download_along.open);
        app.services.download_along.distance = "100".to_owned();
        app.download_along_ways();
        assert_eq!(app.services.download_along.error, None);
        assert!(!app.services.download_along.open);
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].url.contains("bbox="), "{}", requests[0].url);
        assert!(
            app.shell.status.contains("along the selection"),
            "{}",
            app.shell.status
        );
    }

    #[test]
    fn download_along_a_way_rejects_an_area_over_the_api_limit() {
        let (mut app, transport) = app_with(Vec::new());
        app.shell.selection.set(PrimitiveRef::Node(1));
        app.open_download_along_dialog();
        app.services.download_along.distance = "900000".to_owned();
        app.download_along_ways();
        assert!(
            app.services
                .download_along
                .error
                .as_deref()
                .unwrap()
                .contains("allows")
        );
        assert!(transport.requests.borrow().is_empty());
    }

    #[test]
    fn the_missing_token_is_a_dialog_message_not_a_panic() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        app.api = OsmApi::offline(ApiConfig::new("", None), Box::new(Shared(Rc::new(
            MockTransport {
                requests: RefCell::new(Vec::new()),
                responses: RefCell::new(Vec::new()),
            },
        ))));
        app.open_upload_dialog();
        assert!(app.services.upload.open);
        assert!(
            app.services
                .upload
                .error
                .as_deref()
                .unwrap()
                .contains("ROSM_OSM_TOKEN")
        );
        app.upload_changes();
        assert!(!app.api.has_token());
    }

    #[test]
    fn the_close_changeset_dialog_closes_the_named_changeset() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok("")]);
        app.open_close_changeset_dialog();
        app.services.close_changeset.id_input = "77".to_owned();
        app.services.close_changeset.results = vec![rosm_core::api::Changeset {
            id: 77,
            open: true,
            ..Default::default()
        }];
        app.close_dialog_changeset();
        assert_eq!(app.services.close_changeset.error, None);
        assert!(app.services.close_changeset.results.is_empty());
        assert_eq!(transport.requests.borrow().len(), 1);
        assert!(
            transport.requests.borrow()[0]
                .url
                .ends_with("/changeset/77/close")
        );
    }

    #[test]
    fn an_upload_subset_carries_the_selected_way_and_its_nodes() {
        let data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <node id='2' lat='2' lon='2'/>
               <node id='3' lat='3' lon='3'/>
               <way id='10'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way>
               <way id='11'><nd ref='2'/><nd ref='3'/></way>
               <relation id='20'><member type='way' ref='11' role=''/></relation>
             </osm>",
        );
        let subset = upload_subset(&data, &[PrimitiveRef::Way(10)]);
        assert!(subset.way(10).is_some());
        assert!(subset.node(1).is_some() && subset.node(2).is_some());
        assert!(subset.node(3).is_none(), "unrelated node");
        assert!(subset.way(11).is_none(), "unrelated way");
        let subset = upload_subset(&data, &[PrimitiveRef::Relation(20)]);
        assert!(subset.relation(20).is_some());
        assert!(subset.way(11).is_some());
        assert!(subset.node(2).is_some() && subset.node(3).is_some());
    }

    #[test]
    fn upload_selection_only_sends_just_the_selected_change() {
        let (mut app, transport) = app_with(vec![
            HttpResponse::ok("42"),
            HttpResponse::ok("<diffResult><node old_id='1' new_id='1' new_version='2'/></diffResult>"),
            HttpResponse::ok(""),
        ]);
        app.editor
            .data
            .insert_node(rosm_core::model::Node::new(2, 1.0, 1.0));
        app.move_node_to(1, 2.0, 2.0);
        app.move_node_to(2, 3.0, 3.0);
        assert_eq!(app.pending_upload_count(), 2);
        app.shell.selection.set_many(vec![PrimitiveRef::Node(1)]);
        assert_eq!(app.selection_upload_count(), 1);
        app.services.upload.selection_only = true;
        app.services.upload.comment = "Selection".to_owned();
        app.upload_changes();
        assert_eq!(app.services.upload.error, None);
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 3);
        let body = requests[1].body.as_deref().unwrap_or("");
        assert!(body.contains("<node id='1'"), "{body}");
        assert!(!body.contains("<node id='2'"), "{body}");
    }

    #[test]
    fn downloading_missing_relation_members_uses_one_full_request() {
        let (mut app, transport) = app_with(vec![
            HttpResponse::ok(
                "<osm version='0.6'>
                   <node id='98' lat='1' lon='1'/>
                   <relation id='21'><member type='node' ref='98' role=''/></relation>
                   <node id='99' lat='2' lon='2'/>
                 </osm>",
            ),
            // The second download leaves node 99 missing: it is reported.
            HttpResponse::ok(
                "<osm version='0.6'>
                   <node id='98' lat='1' lon='1'/>
                 </osm>",
            ),
        ]);
        app.editor.data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='0' lon='0'/>
               <relation id='20'>
                 <member type='node' ref='1' role=''/>
                 <member type='node' ref='99' role='label'/>
                 <member type='relation' ref='21' role='sub'/>
               </relation>
             </osm>",
        ).into();
        app.shell.relation_editor.open(
            20,
            app.editor.data.relation(20).expect("the relation"),
        );
        app.shell.selection.set(PrimitiveRef::Relation(20));
        app.download_relation_members();
        assert!(app.editor.data.relation(21).is_some());
        assert!(app.editor.data.node(98).is_some());
        assert!(app.editor.data.node(99).is_some());
        assert_eq!(
            app.shell.selection.single(),
            Some(PrimitiveRef::Relation(20)),
            "the relation stays selected"
        );
        {
            let requests = transport.requests.borrow();
            assert_eq!(requests.len(), 1, "one request fetches all the members");
            assert!(
                requests[0].url.ends_with("/relation/20/full"),
                "{}",
                requests[0].url
            );
        }
        assert!(app.shell.status.contains("Downloaded relation 20 members"));

        // A member the server cannot resolve is named in the status.
        app.editor
            .add_relation_member_refs(
                20,
                &[rosm_core::model::Member {
                    kind: "node".to_owned(),
                    id: 77,
                    role: String::new(),
                }],
                None,
            )
            .unwrap();
        app.download_relation_members();
        assert!(
            app.shell.status.contains("could not be fetched: Node 77"),
            "{}",
            app.shell.status
        );
        assert_eq!(transport.requests.borrow().len(), 2);
    }

    /// A transport that always fails like a machine without a network.
    struct OfflineTransport;

    impl Transport for OfflineTransport {
        fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, ApiError> {
            Err(ApiError::Http("no route to host".to_owned()))
        }
    }

    #[test]
    fn downloading_relation_members_counts_present_but_incomplete_ways() {
        // Node 2 is absent, so way 10 is present but incomplete: the old
        // presence-only check said "every member is downloaded" and never
        // fetched it.
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <node id='2' lat='2' lon='2'/>
               <way id='10'><nd ref='1'/><nd ref='2'/></way>
             </osm>",
        )]);
        app.editor.data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <way id='10'><nd ref='1'/><nd ref='2'/></way>
               <relation id='20'><member type='way' ref='10' role=''/></relation>
             </osm>",
        ).into();
        app.shell.relation_editor.open(
            20,
            app.editor.data.relation(20).expect("the relation"),
        );
        app.download_relation_members();
        assert_eq!(transport.requests.borrow().len(), 1);
        assert!(transport.requests.borrow()[0].url.ends_with("/relation/20/full"));
        assert!(app.editor.data.node(2).is_some());
    }

    #[test]
    fn download_selected_relation_members_fetches_only_the_ticked_rows() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='99' lat='2' lon='2'/></osm>",
        )]);
        app.editor.data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <relation id='20'>
                 <member type='node' ref='1' role=''/>
                 <member type='node' ref='99' role='label'/>
               </relation>
             </osm>",
        ).into();
        app.shell.relation_editor.open(
            20,
            app.editor.data.relation(20).expect("the relation"),
        );
        app.shell.relation_editor.selected = vec![1];
        app.download_selected_relation_members();
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].url.ends_with("/node/99"), "{}", requests[0].url);
        drop(requests);
        assert!(app.editor.data.node(99).is_some());
    }

    #[test]
    fn downloading_relation_members_reports_offline() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <relation id='20'><member type='node' ref='99' role=''/></relation>
             </osm>",
        ));
        app.api = OsmApi::offline(
            ApiConfig::new("https://example.test/api/0.6", Some("token".to_owned())),
            Box::new(OfflineTransport),
        );
        app.shell.relation_editor.open(
            20,
            app.editor.data.relation(20).expect("the relation"),
        );
        app.download_relation_members();
        assert!(
            app.shell.status.contains("Offline"),
            "{}",
            app.shell.status
        );
    }

    #[test]
    fn downloading_relation_members_needs_a_server_id() {
        let (mut app, transport) = app_with(Vec::new());
        app.editor.data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <relation id='-1'><member type='node' ref='99' role=''/></relation>
             </osm>",
        ).into();
        app.shell.relation_editor.open(
            -1,
            app.editor.data.relation(-1).expect("the relation"),
        );
        app.download_relation_members();
        assert!(app.shell.status.contains("no server id yet"), "{}", app.shell.status);
        assert!(transport.requests.borrow().is_empty());
    }

    #[test]
    fn selecting_relation_members_uses_only_downloaded_objects() {
        let (mut app, _) = app_with(Vec::new());
        app.editor.data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='0' lon='0'/>
               <way id='10'><nd ref='1'/></way>
               <relation id='20'>
                 <member type='node' ref='1' role=''/>
                 <member type='way' ref='10' role=''/>
                 <member type='node' ref='99' role=''/>
               </relation>
             </osm>",
        ).into();
        app.shell
            .relation_editor
            .open(20, app.editor.data.relation(20).expect("the relation"));
        app.select_relation_members();
        assert_eq!(app.shell.selection.len(), 2);
        assert!(app.shell.selection.contains(PrimitiveRef::Node(1)));
        assert!(app.shell.selection.contains(PrimitiveRef::Way(10)));
    }

    #[test]
    fn upload_summary_counts_created_modified_and_deleted_objects() {
        let data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <node id='2' lat='2' lon='2'/>
               <node id='3' lat='3' lon='3'/>
               <way id='10'><nd ref='1'/><nd ref='2'/></way>
               <relation id='20'><member type='way' ref='10' role=''/></relation>
             </osm>",
        );
        let mut data = data;
        data.nodes.get_mut(&1).unwrap().modified = true;
        data.nodes.get_mut(&2).unwrap().deleted = true;
        data.insert_node(rosm_core::model::Node::new(-1, 4.0, 4.0));
        data.ways.get_mut(&10).unwrap().modified = true;
        data.relations.get_mut(&20).unwrap().deleted = true;
        let summary = UploadSummary::count(&data);
        assert_eq!(summary.nodes.created, 1);
        assert_eq!(summary.nodes.modified, 1);
        assert_eq!(summary.nodes.deleted, 1);
        assert_eq!(summary.ways.modified, 1);
        assert_eq!(summary.relations.deleted, 1);
        assert_eq!(summary.total(), 5);
    }

    #[test]
    fn upload_parts_order_creates_and_deletes_safely() {
        let mut data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' lat='1' lon='1'/>
               <node id='2' lat='2' lon='2'/>
               <node id='3' lat='3' lon='3'/>
               <way id='10'><nd ref='1'/><nd ref='2'/></way>
               <way id='11'><nd ref='2'/><nd ref='3'/></way>
               <relation id='20'><member type='way' ref='10' role=''/></relation>
               <relation id='21'><member type='way' ref='11' role=''/></relation>
             </osm>",
        );
        data.nodes.get_mut(&1).unwrap().modified = true;
        data.nodes.get_mut(&2).unwrap().modified = true;
        data.nodes.get_mut(&3).unwrap().deleted = true;
        data.ways.get_mut(&10).unwrap().modified = true;
        data.ways.get_mut(&11).unwrap().deleted = true;
        data.relations.get_mut(&20).unwrap().modified = true;
        data.relations.get_mut(&21).unwrap().deleted = true;

        let parts = upload_parts(&data, 100);
        assert_eq!(parts.len(), 6);
        assert!(parts[0].node(1).is_some() && parts[0].node(2).is_some());
        assert!(parts[1].way(10).is_some());
        assert!(parts[2].relation(20).is_some());
        assert!(parts[3].relation(21).is_some());
        assert!(parts[4].way(11).is_some());
        assert!(parts[5].node(3).is_some());

        let chunked = upload_parts(&data, 1);
        assert_eq!(chunked.len(), 7, "one primitive per part");
        assert!(chunked[0].node(1).is_some());
        assert!(chunked[1].node(2).is_some());
    }

    #[test]
    fn remapping_rewrites_references_in_pending_upload_parts() {
        let mut data = DataSet::default();
        let mut node = rosm_core::model::Node::new(-1, 1.0, 1.0);
        node.modified = true;
        data.insert_node(node);
        let mut way = rosm_core::model::Way::new(-2);
        way.nodes = vec![-1, -1];
        way.modified = true;
        data.insert_way(way);
        let mut parts = upload_parts(&data, 1);
        assert_eq!(parts.len(), 2);
        let entries = [rosm_core::api::gui::DiffEntry {
            kind: rosm_core::api::gui::PrimitiveKind::Node,
            old_id: -1,
            new_id: 100,
            new_version: 1,
        }];
        remap_pending(&mut parts[1..], &entries);
        assert_eq!(
            parts[1].way(-2).unwrap().nodes,
            vec![100, 100],
            "the pending way now references the created node"
        );
    }

    #[test]
    fn chunked_upload_sends_separate_requests_and_applies_each_diff() {
        let (mut app, transport) = app_with(vec![
            HttpResponse::ok("42"),
            HttpResponse::ok(
                "<diffResult><node old_id='1' new_id='1' new_version='2'/>\
                 <node old_id='2' new_id='2' new_version='2'/></diffResult>",
            ),
            HttpResponse::ok(""),
            HttpResponse::ok("43"),
            HttpResponse::ok(
                "<diffResult><way old_id='10' new_id='10' new_version='2'/></diffResult>",
            ),
            HttpResponse::ok(""),
        ]);
        app.editor.data = rosm_core::xml::parse_str(
            "<osm version='0.6'>
               <node id='1' version='1' lat='1' lon='1'/>
               <node id='2' version='1' lat='2' lon='2'/>
               <way id='10' version='1'><nd ref='1'/><nd ref='2'/></way>
             </osm>",
        ).into();
        app.editor.data.nodes.get_mut(&1).unwrap().modified = true;
        app.editor.data.nodes.get_mut(&2).unwrap().modified = true;
        app.editor.data.ways.get_mut(&10).unwrap().modified = true;
        app.services.upload.strategy = UploadStrategy::Chunked;
        app.services.upload.chunk_size = "2".to_owned();
        app.services.upload.comment = "Chunked".to_owned();
        app.upload_changes();

        assert_eq!(app.services.upload.error, None);
        assert!(!app.services.upload.open);
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 6, "two changesets with three calls each");
        let first = requests[1].body.as_deref().unwrap_or("");
        assert!(first.contains("<node id='1'"), "{first}");
        assert!(!first.contains("<way"), "{first}");
        let second = requests[4].body.as_deref().unwrap_or("");
        assert!(second.contains("<way id='10'"), "{second}");
        assert!(!second.contains("<node"), "{second}");
        assert!(
            app.shell.status.contains("2 changeset(s)"),
            "{}",
            app.shell.status
        );
    }

    #[test]
    fn upload_applies_the_diff_and_clears_the_dirty_flag() {
        let (mut app, transport) = app_with(vec![
            HttpResponse::ok("42"),
            HttpResponse::ok(
                "<diffResult><node old_id='-1' new_id='100' new_version='1'/></diffResult>",
            ),
            HttpResponse::ok(""),
        ]);
        app.draw_node_at(52.5, 8.5);
        app.dirty = true;
        app.services.upload.comment = "Added a node".to_owned();
        app.upload_changes();
        assert_eq!(app.services.upload.error, None);
        assert!(!app.services.upload.open);
        assert!(!app.dirty);
        assert!(app.data().node(100).is_some());
        assert_eq!(transport.requests.borrow().len(), 3);
    }

    fn conflict_app(responses: Vec<HttpResponse>) -> (RosmApp, Rc<MockTransport>) {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' version='1' lat='1' lon='2'>\
             <tag k='name' v='mine'/></node></osm>",
        ));
        app.move_node_to(1, 1.5, 2.5);
        let transport = Rc::new(MockTransport {
            requests: RefCell::new(Vec::new()),
            responses: RefCell::new(responses),
        });
        app.api = OsmApi::offline(
            ApiConfig::new("https://example.test/api/0.6", Some("token".to_owned())),
            Box::new(Shared(transport.clone())),
        );
        app.services.upload.comment = "Edit".to_owned();
        (app, transport)
    }

    fn conflict_409() -> HttpResponse {
        HttpResponse::status(
            409,
            "<diffResult><node old_id='1' new_id='1' new_version='3'>\
               <error>Version mismatch: Provided 1, server had: 3 of Node 1</error>\
             </node></diffResult>",
        )
    }

    #[test]
    fn a_409_opens_the_conflict_window_with_both_versions() {
        let (mut app, _) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok(
                "<osm><node id='1' version='3' lat='9' lon='9'>\
                   <tag k='name' v='theirs'/></node></osm>",
            ),
        ]);
        app.upload_changes();
        assert!(app.services.conflicts.open);
        assert_eq!(app.services.conflicts.changeset, Some(42));
        assert_eq!(app.services.conflicts.items.len(), 1);
        let item = &app.services.conflicts.items[0];
        assert_eq!(item.server_version, 3);
        assert_eq!(item.my_version, 1);
        assert!(item.server_summary().contains("theirs"));
    }

    #[test]
    fn keep_mine_adopts_the_server_version_and_retries_the_upload() {
        let (mut app, transport) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok(
                "<osm><node id='1' version='3' lat='9' lon='9'>\
                   <tag k='name' v='theirs'/></node></osm>",
            ),
            HttpResponse::ok(
                "<diffResult><node old_id='1' new_id='1' new_version='4'/></diffResult>",
            ),
            HttpResponse::ok(""),
        ]);
        app.upload_changes();
        app.set_conflict_choice(0, ConflictChoice::KeepMine);
        app.resolve_conflicts();
        assert!(!app.services.conflicts.open);
        let node = app.data().node(1).unwrap();
        assert_eq!(node.meta.version, 4);
        assert_eq!(node.tags.get("name"), Some("mine"));
        assert_eq!(transport.requests.borrow().len(), 5);
        assert!(transport.requests.borrow()[3].url.ends_with("/changeset/42/upload"));
    }

    #[test]
    fn keep_theirs_replaces_the_primitive_and_closes_the_changeset() {
        let (mut app, transport) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok(
                "<osm><node id='1' version='3' lat='9' lon='9'>\
                   <tag k='name' v='theirs'/></node></osm>",
            ),
            HttpResponse::ok(""),
        ]);
        app.upload_changes();
        app.set_conflict_choice(0, ConflictChoice::KeepTheirs);
        app.resolve_conflicts();
        let node = app.data().node(1).unwrap();
        assert_eq!(node.meta.version, 3);
        assert_eq!(node.lat, 9.0);
        assert_eq!(node.tags.get("name"), Some("theirs"));
        // Nothing left to upload: the changeset is closed without a second upload.
        assert!(transport.requests.borrow()[3].url.ends_with("/changeset/42/close"));
    }

    #[test]
    fn a_merged_resolution_combines_tag_choices_into_one_command() {
        let (mut app, transport) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok(
                "<osm><node id='1' version='3' lat='9' lon='9'>\
                   <tag k='name' v='theirs'/><tag k='amenity' v='cafe'/></node></osm>",
            ),
            HttpResponse::ok(
                "<diffResult><node old_id='1' new_id='1' new_version='4'/></diffResult>",
            ),
            HttpResponse::ok(""),
        ]);
        app.upload_changes();
        let rows = app.conflict_tag_rows(0);
        assert!(rows.iter().any(|(key, mine, theirs)| {
            key == "name" && mine.as_deref() == Some("mine") && theirs.as_deref() == Some("theirs")
        }));
        app.set_conflict_choice(0, ConflictChoice::KeepMine);
        app.set_conflict_tag_choice(0, "name", ConflictChoice::KeepTheirs);
        app.resolve_conflicts();
        assert!(!app.services.conflicts.open);
        let node = app.data().node(1).unwrap();
        assert_eq!(node.tags.get("name"), Some("theirs"), "the chosen server tag");
        assert_eq!(node.tags.get("amenity"), Some("cafe"), "the union keeps server-only tags");
        assert_eq!(node.lat, 1.5, "geometry still follows the default, mine");
        assert_eq!(transport.requests.borrow().len(), 5);
    }

    #[test]
    fn a_geometry_override_takes_the_server_position_but_keeps_my_tags() {
        let (mut app, _) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok(
                "<osm><node id='1' version='3' lat='9' lon='9'>\
                   <tag k='name' v='theirs'/></node></osm>",
            ),
            HttpResponse::ok(
                "<diffResult><node old_id='1' new_id='1' new_version='4'/></diffResult>",
            ),
            HttpResponse::ok(""),
        ]);
        app.upload_changes();
        app.set_conflict_choice(0, ConflictChoice::KeepTheirs);
        app.set_conflict_tag_choice(0, "name", ConflictChoice::KeepMine);
        app.resolve_conflicts();
        let node = app.data().node(1).unwrap();
        assert_eq!(node.lat, 9.0);
        assert_eq!(node.tags.get("name"), Some("mine"));
    }

    #[test]
    fn relation_members_resolve_one_by_one() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='2'/><node id='2' lat='1' lon='3'/>\
               <node id='3' lat='1' lon='4'/>\
               <relation id='5' version='1'>\
                 <member type='node' ref='1' role='outer'/>\
                 <member type='node' ref='2' role='inner'/>\
                 <tag k='type' v='multipolygon'/>\
               </relation>\
             </osm>",
        ));
        app.editor
            .set_tag(
                rosm_core::editor::Primitive::Relation(5),
                "name",
                Some("mine"),
            )
            .unwrap();
        let transport = Rc::new(MockTransport {
            requests: RefCell::new(Vec::new()),
            responses: RefCell::new(vec![
                HttpResponse::ok("42"),
                HttpResponse::status(
                    409,
                    "<diffResult><relation old_id='5' new_id='5' new_version='3'>\
                       <error>Version mismatch: Provided 1, server had: 3 of Relation 5</error>\
                     </relation></diffResult>",
                ),
                HttpResponse::ok(
                    "<osm><relation id='5' version='3'>\
                       <member type='node' ref='1' role='outer'/>\
                       <member type='node' ref='3' role='inner'/>\
                       <member type='node' ref='2' role='outer'/>\
                       <tag k='type' v='multipolygon'/>\
                     </relation></osm>",
                ),
                HttpResponse::ok(
                    "<diffResult><relation old_id='5' new_id='5' new_version='4'/></diffResult>",
                ),
                HttpResponse::ok(""),
            ]),
        });
        app.api = OsmApi::offline(
            ApiConfig::new("https://example.test/api/0.6", Some("token".to_owned())),
            Box::new(Shared(transport.clone())),
        );
        app.services.upload.comment = "Edit".to_owned();
        app.upload_changes();
        assert!(app.services.conflicts.open);
        let members = app.conflict_members(0);
        assert_eq!(members.len(), 3, "two local members, three on the server");
        assert_eq!(members[0].1.as_deref(), Some("node 1 outer"));
        assert_eq!(members[1].1.as_deref(), Some("node 2 inner"));
        assert_eq!(members[1].2.as_deref(), Some("node 3 inner"));
        assert_eq!(members[2].1, None);
        assert_eq!(members[2].2.as_deref(), Some("node 2 outer"));

        app.set_conflict_choice(0, ConflictChoice::KeepMine);
        app.set_conflict_member_choice(0, 1, ConflictChoice::KeepTheirs);
        app.resolve_conflicts();
        assert!(!app.services.conflicts.open);
        let relation = app.data().relation(5).unwrap();
        let members: Vec<(&str, i64, &str)> = relation
            .members
            .iter()
            .map(|member| (member.kind.as_str(), member.id, member.role.as_str()))
            .collect();
        assert_eq!(
            members,
            [("node", 1, "outer"), ("node", 3, "inner")],
            "index 0 stays mine, index 1 takes the server member, index 2 is dropped"
        );
        assert_eq!(relation.meta.version, 4);
    }

    #[test]
    fn a_tag_conflict_defaults_to_the_merged_version_and_resolves_with_it() {
        let (mut app, transport) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok(
                "<osm><node id='1' version='3' lat='9' lon='9'>\
                   <tag k='name' v='theirs'/><tag k='amenity' v='cafe'/></node></osm>",
            ),
            HttpResponse::ok(
                "<diffResult><node old_id='1' new_id='1' new_version='4'/></diffResult>",
            ),
            HttpResponse::ok(""),
        ]);
        app.upload_changes();
        let item = &app.services.conflicts.items[0];
        assert_eq!(item.kind, crate::merge::ConflictKind::ModifyModify);
        // JOSM's defaults: my changed tag wins, the server-only tag is taken.
        let default = item.merged.as_ref().unwrap().node(1).unwrap();
        assert_eq!(default.tags.get("name"), Some("mine"));
        assert_eq!(default.tags.get("amenity"), Some("cafe"));
        assert_eq!(default.meta.version, 3);

        app.apply_conflict_choice(0, ConflictChoice::UseMerged)
            .unwrap();
        assert!(app.services.conflicts.items[0].resolved);
        app.resolve_conflicts();
        let node = app.data().node(1).unwrap();
        assert_eq!(node.tags.get("name"), Some("mine"));
        assert_eq!(node.tags.get("amenity"), Some("cafe"));
        assert_eq!(node.meta.version, 4);
        assert!(!app.services.conflicts.open);
        assert_eq!(transport.requests.borrow().len(), 5);
    }

    #[test]
    fn a_server_deletion_conflicts_as_delete_vs_modify() {
        let (mut app, transport) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::status(404, "gone"),
            HttpResponse::ok(
                "<diffResult><node old_id='1' new_id='1' new_version='4'/></diffResult>",
            ),
            HttpResponse::ok(""),
        ]);
        app.upload_changes();
        let item = &app.services.conflicts.items[0];
        assert_eq!(item.kind, crate::merge::ConflictKind::ServerDeleted);
        assert!(item.server.is_none());
        assert!(item.server_summary().contains("deleted"));

        // The merged default keeps my modification, at the server version.
        app.apply_conflict_choice(0, ConflictChoice::UseMerged)
            .unwrap();
        let node = app.data().node(1).unwrap();
        assert!(!node.deleted);
        assert_eq!(node.meta.version, 3);
        assert_eq!(node.lat, 1.5);
        app.resolve_conflicts();
        assert_eq!(app.data().node(1).unwrap().meta.version, 4);
        assert_eq!(transport.requests.borrow().len(), 5);
    }

    #[test]
    fn a_delete_vs_modify_conflict_accepts_the_server_deletion() {
        let (mut app, transport) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::status(404, "gone"),
            HttpResponse::ok(""),
        ]);
        app.upload_changes();
        app.apply_conflict_choice(0, ConflictChoice::KeepTheirs)
            .unwrap();
        assert!(app.data().node(1).is_none());
        app.resolve_conflicts();
        assert!(!app.services.conflicts.open);
        assert!(
            transport.requests.borrow()[3]
                .url
                .ends_with("/changeset/42/close"),
            "nothing left to upload: the changeset is closed"
        );
    }

    #[test]
    fn a_membership_conflict_merges_the_server_node_into_the_way() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' lat='1' lon='2'/><node id='2' lat='1' lon='3'/>\
               <way id='10' version='1'><nd ref='1'/><nd ref='2'/>\
                 <tag k='highway' v='path'/></way></osm>",
        ));
        app.editor
            .set_tag(rosm_core::editor::Primitive::Way(10), "name", Some("mine"))
            .unwrap();
        let transport = Rc::new(MockTransport {
            requests: RefCell::new(Vec::new()),
            responses: RefCell::new(vec![
                HttpResponse::ok("42"),
                HttpResponse::status(
                    409,
                    "<diffResult><way old_id='10' new_id='10' new_version='2'>\
                       <error>Version mismatch: Provided 1, server had: 2 of Way 10</error>\
                     </way></diffResult>",
                ),
                HttpResponse::ok(
                    "<osm><way id='10' version='2'>\
                       <nd ref='1'/><nd ref='2'/><nd ref='3'/>\
                       <tag k='highway' v='path'/></way>\
                     <node id='3' lat='5' lon='6'/></osm>",
                ),
                HttpResponse::ok(
                    "<diffResult><way old_id='10' new_id='10' new_version='3'/></diffResult>",
                ),
                HttpResponse::ok(""),
            ]),
        });
        app.api = OsmApi::offline(
            ApiConfig::new("https://example.test/api/0.6", Some("token".to_owned())),
            Box::new(Shared(transport.clone())),
        );
        app.services.upload.comment = "Edit".to_owned();
        app.upload_changes();
        assert!(app.services.conflicts.open);
        let membership = app.conflict_membership(0).unwrap();
        assert_eq!(membership.mine, ["node 1", "node 2"]);
        assert_eq!(membership.theirs, ["node 1", "node 2", "node 3"]);
        assert_eq!(membership.merged, ["node 1", "node 2", "node 3"]);
        assert_eq!(membership.added(), ["node 3"]);

        app.apply_conflict_choice(0, ConflictChoice::UseMerged)
            .unwrap();
        assert_eq!(app.data().way(10).unwrap().nodes, [1, 2, 3]);
        assert!(app.data().node(3).is_some(), "the server node is brought in");
        app.resolve_conflicts();
        assert!(!app.services.conflicts.open);
        assert_eq!(app.data().way(10).unwrap().meta.version, 3);
    }

    #[test]
    fn unresolved_conflicts_block_the_next_upload() {
        let (mut app, transport) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok("<osm><node id='1' version='3' lat='9' lon='9'/></osm>"),
        ]);
        app.upload_changes();
        let before = transport.requests.borrow().len();
        app.upload_changes();
        assert!(
            app.services
                .upload
                .error
                .as_deref()
                .unwrap()
                .contains("Resolve"),
            "{:?}",
            app.services.upload.error
        );
        assert_eq!(
            transport.requests.borrow().len(),
            before,
            "no request is sent while conflicts remain"
        );
    }

    #[test]
    fn a_second_conflict_round_reopens_the_merge_window() {
        let (mut app, _) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok(
                "<osm><node id='1' version='3' lat='9' lon='9'>\
                   <tag k='name' v='theirs'/></node></osm>",
            ),
            HttpResponse::status(
                409,
                "<diffResult><node old_id='1' new_id='1' new_version='4'>\
                   <error>Version mismatch: Provided 3, server had: 4 of Node 1</error>\
                 </node></diffResult>",
            ),
            HttpResponse::ok(
                "<osm><node id='1' version='4' lat='10' lon='10'>\
                   <tag k='name' v='newer'/></node></osm>",
            ),
        ]);
        app.upload_changes();
        app.apply_conflict_choice(0, ConflictChoice::KeepMine)
            .unwrap();
        app.resolve_conflicts();
        assert!(
            app.services.conflicts.open,
            "the second 409 reopens the merge window"
        );
        let item = &app.services.conflicts.items[0];
        assert_eq!(item.server_version, 4);
        assert_eq!(item.my_version, 3);
        assert!(!item.resolved);
        assert!(item.server_summary().contains("newer"));
    }

    #[test]
    fn undo_of_a_resolution_restores_the_conflict_state() {
        let (mut app, _) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok(
                "<osm><node id='1' version='3' lat='9' lon='9'>\
                   <tag k='name' v='theirs'/></node></osm>",
            ),
        ]);
        app.upload_changes();
        let before = app.data().node(1).unwrap().meta.version;
        app.apply_conflict_choice(0, ConflictChoice::KeepMine)
            .unwrap();
        assert!(app.services.conflicts.items[0].resolved);
        assert_eq!(app.data().node(1).unwrap().meta.version, 3);
        app.undo();
        assert!(!app.services.conflicts.items[0].resolved);
        assert!(app.services.conflicts.resolved_order.is_empty());
        assert_eq!(app.data().node(1).unwrap().meta.version, before);
    }

    #[test]
    fn applying_a_decision_to_all_identical_cases_resolves_them_together() {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'>\
               <node id='1' version='1' lat='1' lon='2'><tag k='name' v='base'/></node>\
               <node id='2' version='1' lat='3' lon='4'><tag k='name' v='base'/></node>\
             </osm>",
        ));
        for id in [1, 2] {
            app.editor
                .set_tag(rosm_core::editor::Primitive::Node(id), "name", Some("mine"))
                .unwrap();
        }
        let mut items = Vec::new();
        for id in [1, 2] {
            let mut server = DataSet::default();
            let mut node = app.data().node(id).unwrap().clone();
            node.meta.version = 3;
            node.tags.put("name", "theirs");
            server.insert_node(node);
            items.push(
                ConflictItem::new(PrimitiveRef::Node(id), Some(server), 3, 1)
                    .with_local(app.data()),
            );
        }
        app.services.conflicts.open = true;
        app.services.conflicts.items = items;
        assert_eq!(app.services.conflicts.unresolved(), 2);

        app.apply_to_all_identical(0, ConflictChoice::KeepMine);
        assert!(
            app.services.conflicts.items.iter().all(|item| item.resolved),
            "both identical cases take the decision"
        );
        assert_eq!(app.data().node(1).unwrap().meta.version, 3);
        assert_eq!(app.data().node(2).unwrap().meta.version, 3);

        app.services.conflicts.show_unresolved_only = true;
        assert!(app.services.conflicts.visible_indices().is_empty());
    }

    #[test]
    fn refreshing_the_oauth_token_updates_the_api_token() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            r#"{"access_token":"fresh","refresh_token":"next","expires_in":600}"#,
        )]);
        app.services.settings.oauth_use_defaults = false;
        app.services.settings.token_url = "https://www.openstreetmap.org/oauth2/token".to_owned();
        app.services.settings.client_id = "id".to_owned();
        app.services.settings.client_secret = "secret".to_owned();
        app.services.settings.refresh_token = "old-refresh".to_owned();
        app.refresh_oauth_token();
        assert_eq!(app.services.settings.error, None);
        assert_eq!(app.api.config().token.as_deref(), Some("fresh"));
        assert_eq!(app.services.settings.refresh_token, "next");
        assert!(
            app.services
                .settings
                .message
                .as_deref()
                .unwrap()
                .contains("600")
        );
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].url, "https://www.openstreetmap.org/oauth2/token");
        let body = requests[0].body.as_deref().unwrap();
        assert!(body.contains("grant_type=refresh_token"));
        assert!(body.contains("client_id=id"));
        assert!(body.contains("client_secret=secret"));
    }

    #[test]
    fn refreshing_with_the_builtin_production_client_omits_the_empty_secret() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            r#"{"access_token":"fresh","expires_in":600}"#,
        )]);
        app.services.settings.refresh_token = "old-refresh".to_owned();
        app.refresh_oauth_token();
        assert_eq!(app.services.settings.error, None);
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].url, "https://www.openstreetmap.org/oauth2/token");
        let body = requests[0].body.as_deref().unwrap();
        assert!(
            body.contains("client_id=edPII614Lm0_0zEpc_QzEltA9BUll93-Y-ugRQUoHMI")
        );
        assert!(!body.contains("client_secret="), "{body}");
        assert!(!body.contains("SWnmRD4"), "{body}");
    }

    #[test]
    fn a_failed_token_refresh_keeps_the_old_token_and_shows_the_error() {
        let (mut app, _) = app_with(vec![HttpResponse::status(400, "invalid_grant")]);
        app.services.settings.client_id = "id".to_owned();
        app.services.settings.refresh_token = "bad".to_owned();
        app.refresh_oauth_token();
        assert_eq!(app.api.config().token.as_deref(), Some("token"));
        assert!(
            app.services
                .settings
                .error
                .as_deref()
                .unwrap()
                .contains("400")
        );
    }

    #[test]
    fn the_default_authorization_url_uses_the_builtin_josm_application() {
        let (mut app, _) = app_with(Vec::new());
        // A fresh dialog has no visible credentials at all.
        assert!(app.services.settings.client_id.is_empty());
        assert!(app.services.settings.client_secret.is_empty());
        assert!(app.services.settings.oauth_use_defaults);
        let url = app.oauth_authorize_url().unwrap();
        assert!(
            url.starts_with(
                "https://www.openstreetmap.org/oauth2/authorize?response_type=code"
            ),
            "{url}"
        );
        assert!(url.contains("client_id=edPII614Lm0_0zEpc_QzEltA9BUll93-Y-ugRQUoHMI"));
        assert!(!url.contains("client_secret"));
        assert!(url.contains("scope=read_gpx+write_gpx+read_prefs+write_prefs+write_api+write_notes")
            || url.contains("scope=read_gpx%20write_gpx%20read_prefs%20write_prefs%20write_api%20write_notes"),
            "{url}");
        assert!(
            url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A8111%2Foauth_authorization")
        );
        assert!(url.contains(&format!("state={}", app.services.settings.state)));
        assert!(!app.services.settings.state.is_empty());
        assert!(app.services.settings.code_verifier.len() >= 43);
        let challenge =
            rosm_core::api::pkce_code_challenge(&app.services.settings.code_verifier);
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains(&format!("code_challenge={challenge}")));
        assert_eq!(app.services.settings.authorize_link.as_deref(), Some(url.as_str()));
    }

    #[test]
    fn the_authorization_url_uses_a_custom_override_when_enabled() {
        let (mut app, _) = app_with(Vec::new());
        app.services.settings.oauth_use_defaults = false;
        app.services.settings.seed_custom_oauth_fields();
        // Seeding fills endpoints/redirect/scope but never built-in credentials.
        assert!(app.services.settings.client_id.is_empty());
        assert!(app.services.settings.client_secret.is_empty());
        app.services.settings.client_id = "my id".to_owned();
        app.services.settings.scope = "read_prefs".to_owned();
        let url = app.oauth_authorize_url().unwrap();
        assert!(
            url.starts_with(
                "https://www.openstreetmap.org/oauth2/authorize?response_type=code"
            )
        );
        assert!(url.contains("client_id=my%20id"));
        assert!(url.contains("scope=read_prefs"));
        assert!(
            url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A8111%2Foauth_authorization")
        );
        assert!(url.contains(&format!("state={}", app.services.settings.state)));
        assert!(!app.services.settings.state.is_empty());
        assert_eq!(app.services.settings.authorize_link.as_deref(), Some(url.as_str()));
    }

    #[test]
    fn the_authorization_url_needs_a_client_id_on_a_custom_server() {
        let (mut app, _) = app_with(Vec::new());
        app.apply_api_url("https://example.test/api").unwrap();
        assert!(app.services.settings.effective_oauth().client_id.is_empty());
        let error = app.oauth_authorize_url().unwrap_err();
        assert!(error.contains("client id"), "{error}");
        // Even explicitly disabling defaults has no client id until entered.
        app.services.settings.oauth_use_defaults = false;
        assert!(app.oauth_authorize_url().is_err());
        app.services.settings.client_id = "custom".to_owned();
        assert!(app.oauth_authorize_url().is_ok());
    }

    #[test]
    fn authorizing_from_preferences_reports_a_missing_client_id() {
        // The OAuth fields sit in the Server tab's scroll area, so an inline
        // error can be out of sight: the click must also reach the status bar
        // and the Preferences footer.
        let (mut app, _) = app_with(Vec::new());
        app.shell.preferences.open = true;
        app.shell.preferences.tab = crate::ui::preferences::PreferencesTab::Server;
        app.apply_api_url("https://example.test/api").unwrap();
        app.start_oauth_authorization();
        let error = app.services.settings.error.clone().unwrap_or_default();
        assert!(error.contains("client id"), "{error}");
        assert!(app.shell.status.contains("client id"), "{}", app.shell.status);
        assert!(app.shell.preferences.error.is_some());
    }

    #[test]
    fn the_oauth_redirect_listener_survives_while_the_server_tab_is_open() {
        let (mut app, _) = app_with(Vec::new());
        let uri = "http://127.0.0.1:0/oauth_authorization";
        // Closed windows drop the listener so the port is not held forever.
        app.services.settings.redirect = Some(crate::settings::RedirectListener::start(uri).unwrap());
        app.services.settings.open = false;
        app.shell.preferences.open = false;
        app.poll_oauth_redirect();
        assert!(app.services.settings.redirect.is_none());
        // Preferences -> Server keeps it alive for the browser redirect.
        app.services.settings.redirect = Some(crate::settings::RedirectListener::start(uri).unwrap());
        app.shell.preferences.open = true;
        app.shell.preferences.tab = crate::ui::preferences::PreferencesTab::Server;
        app.poll_oauth_redirect();
        assert!(app.services.settings.redirect.is_some());
    }

    #[test]
    fn exchanging_the_code_stores_the_access_and_refresh_tokens() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            r#"{"access_token":"from-code","refresh_token":"rotated","expires_in":900}"#,
        )]);
        app.services.settings.code = "the-code".to_owned();
        app.exchange_oauth_code();
        assert_eq!(app.services.settings.error, None);
        assert_eq!(app.api.config().token.as_deref(), Some("from-code"));
        assert_eq!(app.services.settings.refresh_token, "rotated");
        assert!(app.services.settings.code.is_empty());
        assert!(app.services.settings.message.as_deref().unwrap().contains("900"));
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].url, "https://www.openstreetmap.org/oauth2/token");
        let body = requests[0].body.as_deref().unwrap();
        assert!(body.contains("grant_type=authorization_code"));
        assert!(body.contains("code=the-code"));
        assert!(
            body.contains("client_id=edPII614Lm0_0zEpc_QzEltA9BUll93-Y-ugRQUoHMI")
        );
        assert!(!body.contains("client_secret="), "{body}");
    }

    #[test]
    fn the_normal_flow_exchanges_a_pkce_code_with_the_dev_defaults() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            r#"{"access_token":"dev-token","refresh_token":"dev-refresh","expires_in":3600}"#,
        )]);
        app.apply_api_url("https://master.apis.dev.openstreetmap.org/api/0.6/")
            .unwrap();
        assert_eq!(
            app.api.config().base_url,
            "https://master.apis.dev.openstreetmap.org/api/0.6"
        );
        let url = app.oauth_authorize_url().unwrap();
        assert!(
            url.starts_with("https://master.apis.dev.openstreetmap.org/oauth2/authorize?"),
            "{url}"
        );
        assert!(url.contains(
            "client_id=-QZt6n1btDfqrfJNGUIMZjzcyqTgIV6sy79_W4kmQLM"
        ));
        let verifier = app.services.settings.code_verifier.clone();
        assert!(verifier.len() >= 43);
        let challenge = rosm_core::api::pkce_code_challenge(&verifier);
        assert!(url.contains(&format!("code_challenge_method=S256&code_challenge={challenge}")));
        assert!(!url.contains("SWnmRD4"), "the secret is never put in a URL");
        app.services.settings.code = "dev-code".to_owned();
        app.exchange_oauth_code();
        assert_eq!(app.services.settings.error, None);
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].url,
            "https://master.apis.dev.openstreetmap.org/oauth2/token"
        );
        let body = requests[0].body.as_deref().unwrap();
        assert!(body.contains("client_id=-QZt6n1btDfqrfJNGUIMZjzcyqTgIV6sy79_W4kmQLM"));
        assert!(body.contains("client_secret=SWnmRD4AdLO-2-ttHE5TR3eLF2McNf7dh0_Z2WNzJdI"));
        assert!(body.contains(&format!("code_verifier={verifier}")));
        assert_eq!(app.services.settings.code_verifier, "");
    }

    #[test]
    fn the_normal_flow_exchanges_a_pkce_code_with_the_production_defaults() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            r#"{"access_token":"prod-token","expires_in":3600}"#,
        )]);
        let url = app.oauth_authorize_url().unwrap();
        assert!(url.contains(
            "client_id=edPII614Lm0_0zEpc_QzEltA9BUll93-Y-ugRQUoHMI"
        ));
        let verifier = app.services.settings.code_verifier.clone();
        let challenge = rosm_core::api::pkce_code_challenge(&verifier);
        assert!(url.contains(&format!("code_challenge={challenge}")));
        app.services.settings.code = "prod-code".to_owned();
        app.exchange_oauth_code();
        assert_eq!(app.services.settings.error, None);
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].url,
            "https://www.openstreetmap.org/oauth2/token"
        );
        let body = requests[0].body.as_deref().unwrap();
        assert!(body.contains("client_id=edPII614Lm0_0zEpc_QzEltA9BUll93-Y-ugRQUoHMI"));
        assert!(body.contains(&format!("code_verifier={verifier}")));
        assert!(!body.contains("client_secret="), "{body}");
    }

    #[test]
    fn a_custom_oauth_override_sends_only_its_own_credentials() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            r#"{"access_token":"custom-token","expires_in":60}"#,
        )]);
        app.apply_api_url("https://example.test/osm/api").unwrap();
        let oauth = app.services.settings.effective_oauth();
        assert!(oauth.client_id.is_empty());
        assert_eq!(oauth.client_secret, None);
        assert_eq!(oauth.authorize_url, "https://example.test/osm/oauth2/authorize");
        assert_eq!(oauth.token_url, "https://example.test/osm/oauth2/token");
        assert!(app.oauth_authorize_url().is_err());

        app.services.settings.oauth_use_defaults = false;
        app.services.settings.seed_custom_oauth_fields();
        assert_eq!(
            app.services.settings.authorize_url,
            "https://example.test/osm/oauth2/authorize"
        );
        assert_eq!(
            app.services.settings.token_url,
            "https://example.test/osm/oauth2/token"
        );
        app.services.settings.client_id = "custom id".to_owned();
        app.services.settings.client_secret = "custom secret".to_owned();
        let url = app.oauth_authorize_url().unwrap();
        assert!(url.contains("client_id=custom%20id"));
        let verifier = app.services.settings.code_verifier.clone();
        let challenge = rosm_core::api::pkce_code_challenge(&verifier);
        assert!(url.contains("code_challenge_method=S256"), "{url}");
        assert!(url.contains(&format!("code_challenge={challenge}")), "{url}");
        assert!(
            url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A8111%2Foauth_authorization"),
            "{url}"
        );
        assert!(!url.contains("client_secret"), "{url}");
        app.services.settings.code = "custom-code".to_owned();
        app.exchange_oauth_code();
        assert_eq!(app.services.settings.error, None);
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].url, "https://example.test/osm/oauth2/token");
        let body = requests[0].body.as_deref().unwrap();
        assert!(body.contains("client_id=custom%20id"));
        assert!(body.contains("client_secret=custom%20secret"));
        assert!(
            body.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A8111%2Foauth_authorization"),
            "{body}"
        );
        assert!(body.contains(&format!("code_verifier={verifier}")), "{body}");
        assert!(!body.contains("edPII614"), "{body}");
        assert!(!body.contains("QZt6n1"), "{body}");
        assert!(!body.contains("SWnmRD4"), "{body}");
    }

    #[test]
    fn a_user_registered_osm_application_uses_its_credentials_and_redirect() {
        // The owner's case: the production API stays selected, but the user
        // registered their own OAuth 2 application on openstreetmap.org
        // (redirect http://127.0.0.1:8111/oauth_authorization) and entered its
        // client id/secret under Advanced OAuth settings. Both the authorize
        // URL and the token request must carry exactly that application and
        // redirect URI, with PKCE, and none of JOSM's built-in credentials.
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            r#"{"access_token":"own-app","refresh_token":"own-refresh","expires_in":60}"#,
        )]);
        app.services.settings.oauth_use_defaults = false;
        app.services.settings.seed_custom_oauth_fields();
        app.services.settings.client_id = "own-client".to_owned();
        app.services.settings.client_secret = "own-secret".to_owned();
        let url = app.oauth_authorize_url().unwrap();
        assert!(
            url.starts_with("https://www.openstreetmap.org/oauth2/authorize?"),
            "{url}"
        );
        assert!(url.contains("client_id=own-client"), "{url}");
        assert!(
            url.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A8111%2Foauth_authorization"),
            "{url}"
        );
        assert!(url.contains("code_challenge_method=S256"), "{url}");
        assert!(!url.contains("edPII614"), "{url}");
        let verifier = app.services.settings.code_verifier.clone();
        let challenge = rosm_core::api::pkce_code_challenge(&verifier);
        assert!(
            url.contains(&format!("code_challenge={challenge}")),
            "{url}"
        );
        app.services.settings.code = "own-code".to_owned();
        app.exchange_oauth_code();
        assert_eq!(app.services.settings.error, None);
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].url,
            "https://www.openstreetmap.org/oauth2/token"
        );
        let body = requests[0].body.as_deref().unwrap();
        assert!(body.contains("client_id=own-client"), "{body}");
        assert!(body.contains("client_secret=own-secret"), "{body}");
        assert!(
            body.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A8111%2Foauth_authorization"),
            "{body}"
        );
        assert!(
            body.contains(&format!("code_verifier={verifier}")),
            "{body}"
        );
        assert!(!body.contains("edPII614"), "{body}");
        assert_eq!(app.services.settings.refresh_token, "own-refresh");
    }

    #[test]
    fn switching_api_server_drops_old_tokens_and_custom_oauth_credentials() {
        let (mut app, _) = app_with(Vec::new());
        app.services.settings.oauth_use_defaults = false;
        app.services.settings.client_id = "custom-id".to_owned();
        app.services.settings.client_secret = "custom-secret".to_owned();
        app.services.settings.refresh_token = "old-refresh".to_owned();
        assert_eq!(app.api.config().token.as_deref(), Some("token"));
        let canonical = app
            .apply_api_url("https://master.apis.dev.openstreetmap.org/api")
            .unwrap();
        assert_eq!(canonical, rosm_core::api::OSM_API_DEV_MASTER);
        assert_eq!(
            app.api.config().base_url,
            "https://master.apis.dev.openstreetmap.org/api/0.6"
        );
        assert_eq!(app.api.config().token, None);
        assert!(app.services.settings.oauth_use_defaults);
        assert!(app.services.settings.client_id.is_empty());
        assert!(app.services.settings.client_secret.is_empty());
        assert!(app.services.settings.refresh_token.is_empty());
        assert_eq!(app.services.settings.api_url, rosm_core::api::OSM_API_DEV_MASTER);
        let oauth = app.services.settings.effective_oauth();
        assert_eq!(
            oauth.client_id,
            "-QZt6n1btDfqrfJNGUIMZjzcyqTgIV6sy79_W4kmQLM"
        );
        assert_eq!(
            oauth.client_secret.as_deref(),
            Some("SWnmRD4AdLO-2-ttHE5TR3eLF2McNf7dh0_Z2WNzJdI")
        );
        app.apply_api_url("https://api.openstreetmap.org/api/0.6").unwrap();
        assert_eq!(
            app.api.config().base_url,
            "https://api.openstreetmap.org/api/0.6"
        );
        let oauth = app.services.settings.effective_oauth();
        assert_eq!(oauth.client_id, "edPII614Lm0_0zEpc_QzEltA9BUll93-Y-ugRQUoHMI");
        assert_eq!(oauth.client_secret, None);
    }

    #[test]
    fn builtin_credentials_are_not_written_to_the_dialog_or_normal_config() {
        let dialog = SettingsDialog::default();
        assert!(dialog.client_id.is_empty());
        assert!(dialog.client_secret.is_empty());
        assert!(dialog.authorize_url.is_empty());
        assert!(dialog.token_url.is_empty());
        assert!(dialog.oauth_use_defaults);
        let saved = SavedSettings::from_dialog(&dialog, Some("token"));
        let text = saved.to_text();
        assert!(!text.contains("edPII614"), "{text}");
        assert!(!text.contains("QZt6n1"), "{text}");
        assert!(!text.contains("SWnmRD4"), "{text}");
        assert!(!text.contains("client_id"), "{text}");
        assert!(!text.contains("client_secret"), "{text}");
        assert!(text.contains("use_defaults = true"), "{text}");

        // Selecting the dev server persists only the URL, not its secret.
        let mut dev = SettingsDialog::default();
        dev.api_url = rosm_core::api::OSM_API_DEV_MASTER.to_owned();
        let saved = SavedSettings::from_dialog(&dev, None);
        let text = saved.to_text();
        assert!(
            text.contains(r#"api_url = "https://master.apis.dev.openstreetmap.org/api""#),
            "{text}"
        );
        assert!(!text.contains("QZt6n1"), "{text}");
        assert!(!text.contains("SWnmRD4"), "{text}");
    }

    #[test]
    fn a_failed_code_exchange_shows_the_error_and_keeps_the_token() {
        let (mut app, _) = app_with(vec![HttpResponse::status(
            400,
            r#"{"error":"invalid_grant"}"#,
        )]);
        app.services.settings.client_id = "id".to_owned();
        app.services.settings.code = "bad".to_owned();
        app.exchange_oauth_code();
        assert_eq!(app.api.config().token.as_deref(), Some("token"));
        assert!(
            app.services
                .settings
                .error
                .as_deref()
                .unwrap()
                .contains("400")
        );
    }

    #[test]
    fn loading_saved_settings_applies_the_token_and_the_dialog() {
        let (mut app, _) = app_with(Vec::new());
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-load-settings-{}.txt",
            std::process::id()
        ));
        let saved = SavedSettings {
            client_id: "saved-id".to_owned(),
            scope: "read_prefs".to_owned(),
            access_token: "saved-token".to_owned(),
            refresh_token: "saved-refresh".to_owned(),
            ..SavedSettings::default()
        };
        saved.save(&path).unwrap();
        app.load_settings_from(&path).unwrap();
        assert_eq!(app.api.config().token.as_deref(), Some("saved-token"));
        assert_eq!(app.services.settings.client_id, "saved-id");
        assert_eq!(app.services.settings.scope, "read_prefs");
        assert_eq!(app.services.settings.refresh_token, "saved-refresh");
        assert_eq!(app.settings_path.as_deref(), Some(path.as_path()));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn tag_autocomplete_settings_round_trip_through_the_config() {
        let (mut app, _) = app_with(Vec::new());
        app.tag_suggestions.enabled = false;
        app.tag_suggestions.record("highway", "residential");
        app.tag_suggestions.record("surface", "gravel");
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-tag-settings-{}-{}.toml",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        app.settings_path = Some(path.clone());
        app.remember_ui_settings();

        let (mut loaded, _) = app_with(Vec::new());
        loaded.load_settings_from(&path).unwrap();
        assert!(!loaded.tag_suggestions.enabled);
        assert_eq!(
            loaded.tag_suggestions.recent,
            vec![
                ("surface".to_owned(), "gravel".to_owned()),
                ("highway".to_owned(), "residential".to_owned()),
            ]
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_relations_dock_section_round_trips_through_the_config() {
        let (mut app, _) = app_with(Vec::new());
        assert!(app.shell.relations_section_open);
        app.shell.relations_section_open = false;
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-relations-settings-{}-{}.toml",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        app.settings_path = Some(path.clone());
        app.remember_ui_settings();

        let (mut loaded, _) = app_with(Vec::new());
        loaded.load_settings_from(&path).unwrap();
        assert!(!loaded.shell.relations_section_open);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn audio_settings_round_trip_through_the_config() {
        let (mut app, _) = app_with(Vec::new());
        app.media.preferred_player = Some("aplay".to_owned());
        app.media.default_sync_offset = 2.5;
        app.map.playhead_color = egui::Color32::from_rgb(1, 2, 3);
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-audio-settings-{}-{}.toml",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        app.settings_path = Some(path.clone());
        app.remember_ui_settings();
        let (mut loaded, _) = app_with(Vec::new());
        loaded.load_settings_from(&path).unwrap();
        assert_eq!(loaded.media.preferred_player.as_deref(), Some("aplay"));
        assert_eq!(loaded.media.default_sync_offset, 2.5);
        assert_eq!(loaded.map.playhead_color, egui::Color32::from_rgb(1, 2, 3));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn style_setting_overrides_are_persisted_and_restored() {
        let (mut app, _) = app_with(Vec::new());
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-style-settings-{}.txt",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        app.settings_path = Some(path.clone());
        app.map.style.select("builtin:JOSM default").unwrap();
        assert_eq!(app.map.style.setting_value("highway_labels"), Some(true));
        app.map.style.set_setting("highway_labels", false);
        app.persist_settings().unwrap();

        let saved = SavedSettings::load(&path).unwrap();
        assert_eq!(
            saved.style_settings["builtin:JOSM default"].get("highway_labels"),
            Some(&false)
        );

        let (mut restored, _) = app_with(Vec::new());
        restored.load_settings_from(&path).unwrap();
        assert_eq!(
            restored.map.style.source_id,
            "builtin:JOSM default"
        );
        assert_eq!(
            restored.map.style.setting_value("highway_labels"),
            Some(false)
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_advanced_tab_applies_raw_configuration_text() {
        let (mut app, _) = app_with(Vec::new());
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-raw-apply-{}.txt",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        app.settings_path = Some(path.clone());
        let error = app.apply_config_text("rosm-settings 9\n").unwrap_err();
        assert!(error.contains("version"), "{error}");
        assert!(!path.exists(), "invalid text is not written");

        app.apply_config_text("[ui]\ntheme = \"light\"\nshow_nodes = false\n")
            .unwrap();
        assert_eq!(app.shell.theme, crate::ui::ThemeMode::Light);
        assert!(!app.map.show_nodes);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_remote_control_port_and_auto_start_are_persisted() {
        let (mut app, _) = app_with(Vec::new());
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-remote-{}.txt",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        app.settings_path = Some(path.clone());
        app.remote_control.port = 8113;
        app.remote_control.port_input = "8113".to_owned();
        app.remote_control.auto_start = false;
        app.remote_control.set_permission(
            crate::remote_control::Feature::LoadData,
            crate::remote_control::PermissionSetting::Allow,
        );
        app.persist_settings().unwrap();
        let saved = SavedSettings::load(&path).unwrap();
        assert_eq!(saved.remote_control_port, 8113);
        assert!(!saved.remote_control_enabled);
        assert_eq!(saved.remote_control_allow, vec!["load".to_owned()]);

        let (mut restored, _) = app_with(Vec::new());
        restored.load_settings_from(&path).unwrap();
        assert_eq!(restored.remote_control.port_input, "8113");
        assert_eq!(restored.remote_control.port, 8113);
        assert!(!restored.remote_control.auto_start);
        assert!(!restored.remote_control.is_running());
        assert_eq!(
            restored.remote_control.allowed_permission_keys(),
            vec!["load".to_owned()]
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_plugin_registry_ships_builtins_and_persists_choices() {
        let (mut app, _) = app_with(Vec::new());
        let ids: Vec<_> = app.plugins.all().map(|plugin| plugin.id()).collect();
        assert_eq!(ids, vec!["fixme-checker", "oneway-arrows"]);
        assert!(!app.plugins.is_active("fixme-checker"));
        assert!(!app.plugins.is_active("oneway-arrows"));

        let path =
            std::env::temp_dir().join(format!("rosm-gui-plugins-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&path);
        app.settings_path = Some(path.clone());
        assert!(app.plugins.set_preference("fixme-checker", true));
        assert!(
            !app.plugins.is_active("fixme-checker"),
            "waits for a restart"
        );
        app.persist_settings().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[plugins]"), "{text}");
        assert!(text.contains("\"fixme-checker\" = true"), "{text}");
        let saved = SavedSettings::load(&path).unwrap();
        assert!(saved.plugins["fixme-checker"]);
        assert!(!saved.plugins["oneway-arrows"]);

        let (mut restored, _) = app_with(Vec::new());
        restored.load_settings_from(&path).unwrap();
        assert!(restored.plugins.is_active("fixme-checker"));
        assert!(!restored.plugins.is_active("oneway-arrows"));
        assert!(!restored.plugins.preference("oneway-arrows").unwrap());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn wasm_plugins_join_the_registry_and_persist_their_choice() {
        let dir = std::env::temp_dir().join(format!(
            "rosm-gui-wasm-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let guest = r#"
        (module
          (memory (export "memory") 1)
          (data (i32.const 1024) "persisted")
          (data (i32.const 1034) "Persisted plugin")
          (func (export "alloc") (param i32) (result i32) (i32.const 512))
          (func (export "plugin_id") (result i64) (i64.const 0x040000000009))
          (func (export "plugin_name") (result i64) (i64.const 0x040A00000010))
          (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
          (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
        )"#;
        std::fs::write(dir.join("persisted.wasm"), guest).unwrap();
        std::fs::write(dir.join("broken.wasm"), "not wasm").unwrap();

        let (mut app, _) = app_with(Vec::new());
        app.load_wasm_plugins_from(&dir);
        let ids: Vec<_> = app.plugins.all().map(|plugin| plugin.id()).collect();
        assert_eq!(ids, vec!["fixme-checker", "oneway-arrows", "persisted"]);
        assert_eq!(app.plugin_errors.len(), 1);
        assert!(app.plugin_errors[0].contains("broken.wasm"));
        assert!(!app.plugins.is_active("persisted"));

        // The temp directory is outside the user plugin directory, so the
        // module needs an explicit trust entry before it may start.
        let module = dir.join("persisted.wasm");
        let hash = app
            .plugins
            .plugin("persisted")
            .unwrap()
            .content_hash()
            .unwrap()
            .to_owned();
        assert!(app.plugin_trust.trust(&module, &hash));

        let path = std::env::temp_dir().join(format!(
            "rosm-gui-wasm-settings-{}.txt",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        app.settings_path = Some(path.clone());
        assert!(app.plugins.set_preference("persisted", true));
        app.persist_settings().unwrap();

        let (mut restored, _) = app_with(Vec::new());
        restored.load_wasm_plugins_from(&dir);
        restored.load_settings_from(&path).unwrap();
        assert!(restored.plugins.is_active("persisted"));
        assert_eq!(restored.plugins.preference("persisted"), Some(true));

        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reload_plugins_rescans_and_applies_choices_without_restart() {
        let dir = std::env::temp_dir().join(format!(
            "rosm-gui-reload-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let guest = r#"
        (module
          (memory (export "memory") 1)
          (data (i32.const 1024) "reloaded")
          (data (i32.const 1040) "Reloaded plugin")
          (func (export "alloc") (param i32) (result i32) (i32.const 512))
          (func (export "plugin_id") (result i64) (i64.const 0x40000000008))
          (func (export "plugin_name") (result i64) (i64.const 0x4100000000F))
          (func (export "validate") (param i32 i32) (result i64) (i64.const 0))
          (func (export "map_overlays") (param i32 i32) (result i64) (i64.const 0))
        )"#;
        std::fs::write(dir.join("reloaded.wasm"), guest).unwrap();

        let (mut app, _) = app_with(Vec::new());
        app.load_wasm_plugins_from(&dir);
        assert_eq!(app.plugins.preference("reloaded"), Some(false));
        assert!(app.plugins.all().any(|plugin| {
            plugin.id() == "reloaded" && plugin.source_path().is_some()
        }));
        let module = dir.join("reloaded.wasm");
        let hash = app
            .plugins
            .plugin("reloaded")
            .unwrap()
            .content_hash()
            .unwrap()
            .to_owned();
        assert!(app.plugin_trust.trust(&module, &hash));
        app.plugins.set_preference("reloaded", true);
        assert!(!app.plugins.is_active("reloaded"), "waits for a reload");

        app.reload_plugins();
        assert!(app.plugins.is_active("reloaded"));
        assert_eq!(app.plugins.enabled().count(), 1);
        assert!(app.shell.status.contains("3 registered, 1 running"));

        let _ = std::fs::remove_file(dir.join("reloaded.wasm"));
        app.reload_plugins();
        assert!(app.plugins.preference("reloaded").is_none());
        assert!(!app.plugins.all().any(|plugin| plugin.id() == "reloaded"));
        assert_eq!(app.plugins.enabled().count(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn enabled_plugin_checks_run_with_the_validator() {
        let (mut app, _) = app_with(Vec::new());
        let mut node = rosm_core::model::Node::new(2, 52.9, 8.4);
        node.tags.put("fixme", "survey the name");
        app.editor.data.insert_node(node);

        app.run_validator();
        assert!(
            !app.validator
                .errors
                .iter()
                .any(|error| error.test == rosm_core::plugin::FIXME_TEST)
        );

        assert!(app.plugins.set_preference("fixme-checker", true));
        app.plugins.apply_preferences();
        app.run_validator();
        let fixme: Vec<_> = app
            .validator
            .errors
            .iter()
            .filter(|error| error.test == rosm_core::plugin::FIXME_TEST)
            .collect();
        assert_eq!(fixme.len(), 1);
        assert!(fixme[0].message.contains("survey the name"));
        assert_eq!(
            fixme[0].primitives,
            vec![rosm_core::validation::Primitive::Node(2)]
        );
        assert!(
            app.validator
                .test_names()
                .iter()
                .any(|name| name == rosm_core::plugin::FIXME_TEST)
        );
    }

    #[test]
    fn the_projection_is_persisted_and_restored() {
        let (mut app, _) = app_with(Vec::new());
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-projection-{}.txt",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        app.settings_path = Some(path.clone());
        app.map.set_projection(crate::map::Projection::Wgs84);
        app.persist_settings().unwrap();
        let saved = SavedSettings::load(&path).unwrap();
        assert_eq!(saved.projection, "wgs84");

        let (mut restored, _) = app_with(Vec::new());
        restored.load_settings_from(&path).unwrap();
        assert_eq!(restored.map.projection, crate::map::Projection::Wgs84);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_enabled_style_stack_is_persisted_and_restored() {
        let (mut app, _) = app_with(Vec::new());
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-style-stack-{}.txt",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        app.settings_path = Some(path.clone());
        app.map
            .style
            .set_enabled("builtin:Minimal", true)
            .unwrap();
        app.persist_settings().unwrap();
        let saved = SavedSettings::load(&path).unwrap();
        assert_eq!(
            saved.enabled_styles,
            vec!["builtin:JOSM default", "builtin:Minimal"]
        );

        let (mut restored, _) = app_with(Vec::new());
        restored.load_settings_from(&path).unwrap();
        assert_eq!(
            restored.map.style.enabled_ids(),
            vec!["builtin:JOSM default", "builtin:Minimal"]
        );
        assert_eq!(restored.map.style.source_id, "builtin:Minimal");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn an_exchanged_token_is_persisted_to_the_settings_path() {
        let (mut app, _) = app_with(vec![HttpResponse::ok(
            r#"{"access_token":"persisted","refresh_token":"kept","expires_in":60}"#,
        )]);
        let path = std::env::temp_dir().join(format!(
            "rosm-gui-persist-settings-{}.txt",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        app.settings_path = Some(path.clone());
        app.services.settings.client_id = "id".to_owned();
        app.services.settings.code = "the-code".to_owned();
        app.exchange_oauth_code();
        let saved = SavedSettings::load(&path).unwrap();
        assert_eq!(saved.access_token, "persisted");
        assert_eq!(saved.refresh_token, "kept");
        assert_eq!(saved.client_id, "id");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_redirect_listener_hands_the_code_to_the_dialog() {
        use std::io::{Read as _, Write as _};

        let (mut app, _) = app_with(vec![HttpResponse::ok(
            r#"{"access_token":"from-redirect","expires_in":60}"#,
        )]);
        let listener =
            RedirectListener::start("http://127.0.0.1:0/oauth_authorization").unwrap();
        let port = listener.port();
        app.services.settings.open = true;
        app.services.settings.state = "the-state".to_owned();
        app.services.settings.client_id = "id".to_owned();
        app.services.settings.redirect_uri =
            format!("http://127.0.0.1:{port}/oauth_authorization");
        app.services.settings.redirect = Some(listener);
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .write_all(
                b"GET /oauth_authorization?code=redirect-code&state=the-state HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            )
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        assert!(response.contains("Authorization received"));
        for _ in 0..100 {
            app.poll_oauth_redirect();
            if app.api.config().token.as_deref() == Some("from-redirect") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(app.api.config().token.as_deref(), Some("from-redirect"));
        assert_eq!(app.services.settings.error, None);
        assert!(app.services.settings.code.is_empty());
        assert!(app.services.settings.redirect.is_none());
    }

    #[test]
    fn a_redirect_with_a_wrong_state_is_ignored() {
        use std::io::{Read as _, Write as _};

        let (mut app, transport) = app_with(Vec::new());
        let listener =
            RedirectListener::start("http://127.0.0.1:0/oauth_authorization").unwrap();
        let port = listener.port();
        app.services.settings.open = true;
        app.services.settings.state = "expected".to_owned();
        app.services.settings.redirect = Some(listener);
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .write_all(
                b"GET /oauth_authorization?code=evil&state=other HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            )
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        for _ in 0..100 {
            app.poll_oauth_redirect();
            if app.services.settings.error.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(app.api.config().token.as_deref(), Some("token"));
        assert!(
            app.services
                .settings
                .error
                .as_deref()
                .unwrap()
                .contains("state")
        );
        assert!(transport.requests.borrow().is_empty());
    }

    #[test]
    fn commenting_on_a_changeset_posts_the_text_and_reloads_it() {
        let (mut app, transport) = app_with(vec![
            HttpResponse::ok(""),
            HttpResponse::ok(
                "<osm><changeset id='9' open='true' comments_count='1'>\
                   <tag k='comment' v='Mine'/></changeset></osm>",
            ),
        ]);
        app.services.changesets.id_input = "9".to_owned();
        app.services.changesets.comment = "Looks good".to_owned();
        app.comment_changeset();
        assert_eq!(app.services.changesets.error, None);
        assert!(app.services.changesets.comment.is_empty());
        assert_eq!(
            app.services
                .changesets
                .info
                .as_ref()
                .unwrap()
                .comments_count,
            Some(1)
        );
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].url.ends_with("/changeset/9/comment"));
        assert_eq!(
            requests[0].body.as_deref(),
            Some("text=Looks%20good")
        );
    }

    #[test]
    fn changesets_can_be_searched_by_user_and_state() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm>\
               <changeset id='3' open='true' user='Ann Lee'><tag k='comment' v='First'/></changeset>\
               <changeset id='4' open='false' user='Ann Lee'/>\
             </osm>",
        )]);
        app.services.changesets.search_user = "Ann Lee".to_owned();
        app.services.changesets.search_open_only = true;
        app.find_changesets();
        assert_eq!(app.services.changesets.error, None);
        assert_eq!(app.services.changesets.results.len(), 2);
        // Newest first: without dates the higher id wins.
        assert_eq!(app.services.changesets.results[0].id, 4);
        assert_eq!(app.services.changesets.results[1].id, 3);
        assert_eq!(
            app.services.changesets.results[1].tag("comment"),
            Some("First")
        );
        let request = &transport.requests.borrow()[0];
        assert!(request.url.contains("changesets?user=Ann%20Lee&open=true"));
    }

    #[test]
    fn changeset_search_sorts_newest_first_and_pages() {
        let (mut app, _) = app_with(vec![HttpResponse::ok(
            "<osm>\
               <changeset id='1' created_at='2026-01-01T00:00:00Z'/>\
               <changeset id='3' created_at='2026-03-01T00:00:00Z'/>\
               <changeset id='2' created_at='2026-02-01T00:00:00Z'/>\
             </osm>",
        )]);
        app.services.changesets.page_size = 2;
        app.find_changesets();
        assert_eq!(app.services.changesets.error, None);
        let ids: Vec<i64> = app
            .services
            .changesets
            .results
            .iter()
            .map(|changeset| changeset.id)
            .collect();
        assert_eq!(ids, [3, 2, 1]);
        assert_eq!(app.services.changesets.page_count(), 2);
        assert_eq!(app.services.changesets.current_page(), 0);
        assert_eq!(app.services.changesets.page_slice().len(), 2);
        assert!(app.services.changesets.next_page());
        assert_eq!(app.services.changesets.current_page(), 1);
        assert_eq!(app.services.changesets.page_slice().len(), 1);
        assert!(!app.services.changesets.next_page(), "last page");
        assert!(app.services.changesets.previous_page());
        assert_eq!(app.services.changesets.current_page(), 0);
        // A new search starts on the first page again.
        assert!(app.services.changesets.next_page());
        app.services.changesets.page_size = 0;
        app.find_changesets();
        assert_eq!(app.services.changesets.current_page(), 0);
        assert_eq!(app.services.changesets.per_page(), 20);
    }

    #[test]
    fn changeset_search_uses_the_view_bbox_and_mine() {
        let (mut app, transport) = app_with(vec![
            HttpResponse::ok("<osm/>"),
            HttpResponse::ok("<osm/>"),
        ]);
        app.editor.data.insert_node(crate::osm::Node::new(2, 52.5, 8.0));
        app.services.changesets.search_in_view = true;
        app.find_changesets();
        assert_eq!(app.services.changesets.error, None);
        {
            let requests = transport.requests.borrow();
            let url = &requests[0].url;
            assert!(url.contains("bbox=8,52.5,8.4,52.9"), "{url}");
        }

        app.services.settings.auth_user = "mapper".to_owned();
        app.services.changesets.search_in_view = false;
        app.find_my_changesets();
        assert_eq!(app.services.changesets.search_user, "mapper");
        let requests = transport.requests.borrow();
        assert_eq!(
            requests[1].url,
            "https://example.test/api/0.6/changesets?user=mapper"
        );
    }

    #[test]
    fn changeset_contents_tag_summaries_are_short() {
        let mut tags = rosm_core::model::Tags::new();
        tags.put("highway", "residential");
        tags.put("name", "Main Street");
        tags.put("surface", "asphalt");
        assert_eq!(
            tag_summary(&tags, 2),
            "highway=residential, name=Main Street, +1"
        );
        assert_eq!(tag_summary(&tags, 5), "highway=residential, name=Main Street, surface=asphalt");
        assert_eq!(tag_summary(&rosm_core::model::Tags::new(), 4), "");
    }

    #[test]
    fn changeset_labels_show_state_user_dates_size_bounds_and_comment() {
        let changeset = rosm_core::api::Changeset {
            id: 9,
            open: false,
            user: Some("ann".to_owned()),
            created_at: Some("2026-01-01T10:00:00Z".to_owned()),
            closed_at: Some("2026-01-02T11:00:00Z".to_owned()),
            changes_count: Some(3),
            bounds: Some(rosm_core::api::Bounds::new((52.1, 8.1), (52.3, 8.4))),
            tags: vec![("comment".to_owned(), "Fixed the roundabout".to_owned())],
            ..Default::default()
        };
        let label = changeset_label(&changeset);
        assert!(label.starts_with("#9 closed ann"), "{label}");
        assert!(label.contains("created 2026-01-01T10:00:00Z"), "{label}");
        assert!(label.contains("closed 2026-01-02T11:00:00Z"), "{label}");
        assert!(label.contains("3 change(s)"), "{label}");
        assert!(label.contains("52.10000,8.10000–52.30000,8.40000"), "{label}");
        assert!(label.contains("Fixed the roundabout"), "{label}");
    }

    #[test]
    fn changeset_search_accepts_uid_closed_dates_and_urls() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok("<osm/>")]);
        app.services.changesets.search_uid = "42".to_owned();
        app.services.changesets.search_closed_only = true;
        app.services.changesets.search_date_from = "2024-01-01".to_owned();
        app.services.changesets.search_date_to = "2024-02-01".to_owned();
        app.find_changesets();
        assert_eq!(app.services.changesets.error, None);
        let url = &transport.requests.borrow()[0].url;
        assert!(url.contains("uid=42"), "{url}");
        assert!(url.contains("open=false"), "{url}");
        assert!(url.contains("time=2024-01-01%2C2024-02-01"), "{url}");

        app.services.changesets.search_uid = "nope".to_owned();
        app.find_changesets();
        assert!(
            app.services
                .changesets
                .error
                .as_deref()
                .unwrap()
                .contains("positive")
        );
        assert_eq!(transport.requests.borrow().len(), 1, "no request was sent");

        app.services.changesets.search_uid = "42".to_owned();
        app.services.changesets.search_date_from = "01/02/2024".to_owned();
        app.find_changesets();
        assert!(
            app.services
                .changesets
                .error
                .as_deref()
                .unwrap()
                .contains("YYYY-MM-DD")
        );
        assert_eq!(transport.requests.borrow().len(), 1);

        assert_eq!(
            parse_changeset_url("https://www.openstreetmap.org/changeset/123456"),
            Some(123456)
        );
        assert_eq!(
            parse_changeset_url("https://www.openstreetmap.org/changeset/42#map=17"),
            Some(42)
        );
        assert_eq!(parse_changeset_url("changeset/7/"), Some(7));
        assert_eq!(parse_changeset_url("99"), Some(99));
        assert_eq!(parse_changeset_url("https://example.test/way/1"), None);
        assert_eq!(parse_changeset_url("changeset/-1"), None);
        app.services.changesets.search_url = "not a url".to_owned();
        app.load_changeset_from_url();
        assert!(
            app.services
                .changesets
                .error
                .as_deref()
                .unwrap()
                .contains("not an OSM changeset URL")
        );
    }

    #[test]
    fn a_changeset_tag_is_updated_and_the_changeset_reloaded() {
        let (mut app, transport) = app_with(vec![
            HttpResponse::ok(""),
            HttpResponse::ok(
                "<osm><changeset id='9' open='true'>\
                   <tag k='comment' v='New'/><tag k='source' v='survey'/></changeset></osm>",
            ),
        ]);
        app.services.changesets.id_input = "9".to_owned();
        app.services.changesets.info = Some(rosm_core::api::Changeset {
            id: 9,
            open: true,
            tags: vec![("comment".to_owned(), "Old".to_owned())],
            ..Default::default()
        });
        app.services.changesets.tag_key = "source".to_owned();
        app.services.changesets.tag_value = "survey".to_owned();
        app.save_changeset_tag();
        assert_eq!(app.services.changesets.error, None);
        let info = app.services.changesets.info.as_ref().unwrap();
        assert_eq!(info.tag("source"), Some("survey"));
        assert!(app.services.changesets.tag_key.is_empty());
        let requests = transport.requests.borrow();
        assert_eq!(requests[0].method, "PUT");
        assert!(requests[0].url.ends_with("/changeset/9"));
        let body = requests[0].body.as_deref().unwrap();
        assert!(body.contains("<tag k='comment' v='Old'/>"));
        assert!(body.contains("<tag k='source' v='survey'/>"));
    }

    #[test]
    fn removing_a_changeset_tag_and_closing_the_changeset_refresh_it() {
        let (mut app, transport) = app_with(vec![
            HttpResponse::ok(""),
            HttpResponse::ok(
                "<osm><changeset id='9' open='true'>\
                   <tag k='source' v='survey'/></changeset></osm>",
            ),
            HttpResponse::ok(""),
            HttpResponse::ok("<osm><changeset id='9' open='false'/></osm>"),
        ]);
        app.services.changesets.id_input = "9".to_owned();
        app.services.changesets.info = Some(rosm_core::api::Changeset {
            id: 9,
            open: true,
            tags: vec![
                ("comment".to_owned(), "Hi".to_owned()),
                ("source".to_owned(), "survey".to_owned()),
            ],
            ..Default::default()
        });
        app.remove_changeset_tag("comment");
        assert_eq!(app.services.changesets.info.as_ref().unwrap().tags.len(), 1);
        app.close_loaded_changeset();
        assert!(!app.services.changesets.info.as_ref().unwrap().open);
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 4);
        assert!(requests[0].url.ends_with("/changeset/9"));
        assert!(requests[2].url.ends_with("/changeset/9/close"));
    }

    #[test]
    fn changeset_contents_can_be_merged_into_the_data() {
        let (mut app, _) = app_with(Vec::new());
        let mut contents = rosm_core::model::DataSet::default();
        contents.insert_node(crate::osm::Node::new(42, 52.5, 13.4));
        app.services.changesets.contents = Some(contents);
        app.merge_changeset_contents();
        assert_eq!(app.services.changesets.error, None);
        let node = app.data().node(42).expect("merged node");
        assert_eq!(node.lat, 52.5);
        // The merge is one undoable command like a download.
        assert!(app.editor.can_undo());
        app.undo();
        assert!(app.data().node(42).is_none());
    }

    #[test]
    fn changeset_contents_can_be_downloaded_into_a_new_layer() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm><node id='7' lat='52.5' lon='13.4'/></osm>",
        )]);
        app.services.changesets.id_input = "9".to_owned();
        let layers = app.data_layer_count();
        app.download_changeset_into_layer();
        assert_eq!(app.services.changesets.error, None);
        assert_eq!(app.data_layer_count(), layers + 1);
        assert_eq!(app.active_layer_name(), "Changeset 9");
        assert!(app.data().node(7).is_some());
        assert!(transport.requests.borrow()[0].url.ends_with("/changeset/9/download"));

        // Loaded contents are reused without another request.
        let mut contents = DataSet::default();
        contents.insert_node(crate::osm::Node::new(8, 52.6, 13.5));
        app.services.changesets.contents = Some(contents);
        let requests = transport.requests.borrow().len();
        app.download_changeset_into_layer();
        assert_eq!(transport.requests.borrow().len(), requests);
        assert!(app.data().node(8).is_some());
    }

    #[test]
    fn closing_a_changeset_asks_first_and_shows_its_size() {
        let (mut app, transport) = app_with(vec![
            HttpResponse::ok(""),
            HttpResponse::ok("<osm><changeset id='9' open='false'/></osm>"),
        ]);
        app.services.changesets.id_input = "9".to_owned();
        app.services.changesets.info = Some(rosm_core::api::Changeset {
            id: 9,
            open: true,
            changes_count: Some(12),
            ..Default::default()
        });
        app.request_close_changeset();
        assert!(app.services.changesets.confirm_close);
        assert!(
            transport.requests.borrow().is_empty(),
            "nothing is sent before the confirmation"
        );
        app.confirm_close_changeset();
        assert!(!app.services.changesets.confirm_close);
        let requests = transport.requests.borrow();
        assert_eq!(requests[0].method, "PUT");
        assert!(requests[0].url.ends_with("/changeset/9/close"));

        // A closed changeset cannot be closed again.
        app.services.changesets.confirm_close = false;
        app.services.changesets.info.as_mut().unwrap().open = false;
        app.request_close_changeset();
        assert!(!app.services.changesets.confirm_close);
        assert!(
            app.services
                .changesets
                .error
                .as_deref()
                .unwrap()
                .contains("already closed")
        );
    }

    #[test]
    fn upload_into_an_existing_changeset_carries_its_id_and_keeps_it_open() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<diffResult><node old_id='1' new_id='1' new_version='3'/></diffResult>",
        )]);
        app.editor.data.nodes.get_mut(&1).unwrap().modified = true;
        app.services.upload.target = UploadTarget::Existing;
        app.services.upload.existing_id = "77".to_owned();
        app.upload_changes();
        assert_eq!(app.services.upload.error, None);
        {
            let requests = transport.requests.borrow();
            assert_eq!(requests.len(), 1, "no create and no close request");
            assert_eq!(requests[0].method, "POST");
            assert!(
                requests[0].url.ends_with("/changeset/77/upload"),
                "{}",
                requests[0].url
            );
            let body = requests[0].body.as_deref().unwrap();
            assert!(body.contains("changeset='77'"), "{body}");
        }
        assert_eq!(app.data().node(1).unwrap().meta.version, 3);
        assert_eq!(app.services.changesets.id_input, "77");
    }

    #[test]
    fn an_existing_upload_target_needs_a_positive_id() {
        let (mut app, transport) = app_with(Vec::new());
        app.editor.data.nodes.get_mut(&1).unwrap().modified = true;
        app.services.upload.target = UploadTarget::Existing;
        app.services.upload.existing_id = "nope".to_owned();
        app.upload_changes();
        assert!(
            app.services
                .upload
                .error
                .as_deref()
                .unwrap()
                .contains("positive")
        );
        assert!(transport.requests.borrow().is_empty());
    }

    #[test]
    fn the_upload_target_choices_come_from_the_changeset_manager_and_stay() {
        let (mut app, _) = app_with(Vec::new());
        app.services.settings.auth_user = "me".to_owned();
        app.services.changesets.info = Some(rosm_core::api::Changeset {
            id: 5,
            open: true,
            user: Some("me".to_owned()),
            ..Default::default()
        });
        app.services.changesets.results = vec![
            rosm_core::api::Changeset {
                id: 6,
                open: true,
                user: Some("other".to_owned()),
                ..Default::default()
            },
            rosm_core::api::Changeset {
                id: 7,
                open: false,
                user: Some("me".to_owned()),
                ..Default::default()
            },
            rosm_core::api::Changeset {
                id: 5,
                open: true,
                user: Some("me".to_owned()),
                ..Default::default()
            },
        ];
        app.refresh_upload_targets();
        let ids: Vec<i64> = app
            .services
            .upload
            .open_changesets
            .iter()
            .map(|changeset| changeset.id)
            .collect();
        assert_eq!(ids, [5], "open, the user's own, no duplicates");

        app.services.settings.auth_user.clear();
        app.refresh_upload_targets();
        let ids: Vec<i64> = app
            .services
            .upload
            .open_changesets
            .iter()
            .map(|changeset| changeset.id)
            .collect();
        assert_eq!(ids, [6, 5]);

        // The chosen target survives reopening the dialog.
        app.services.upload.target = UploadTarget::Existing;
        app.services.upload.existing_id = "42".to_owned();
        app.open_upload_dialog();
        assert_eq!(app.services.upload.target, UploadTarget::Existing);
        assert_eq!(app.services.upload.existing_id, "42");
    }

    #[test]
    fn resolving_needs_a_choice_for_every_conflict() {
        let (mut app, _) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok("<osm><node id='1' version='3' lat='9' lon='9'/></osm>"),
        ]);
        app.upload_changes();
        app.resolve_conflicts();
        assert!(app.services.conflicts.open);
        assert!(
            app.services
                .conflicts
                .error
                .as_deref()
                .unwrap()
                .contains("Choose")
        );
    }

    #[test]
    fn place_search_lists_results_and_centres_the_map() {
        let (mut app, _) = app_with(vec![HttpResponse::ok(
            r#"[{"lat":"48.1374","lon":"11.5755","display_name":"München, Bayern","type":"city"},
                {"lat":"48.15","lon":"11.58","display_name":"München Ost","type":"suburb"}]"#,
        )]);
        app.services.geocode.query = "München".to_owned();
        app.search_places();
        assert_eq!(app.services.geocode.error, None);
        assert_eq!(app.services.geocode.results.len(), 2);
        assert_eq!(app.services.geocode.results[0].short_name(), "München");
        app.go_to_place(1);
        assert_eq!(app.map.center_lat, 48.15);
        assert_eq!(app.map.center_lon, 11.58);
        assert!(app.map.zoom >= 14.0);
    }

    #[test]
    fn notes_download_into_the_layer_and_can_be_selected() {
        let (mut app, _) = app_with(vec![HttpResponse::ok(
            "<osm><note id='7' lat='52.9' lon='8.4' status='open'>\
               <comment action='opened'><text>Hello</text></comment></note></osm>",
        )]);
        app.download_notes();
        assert_eq!(app.services.notes.notes.len(), 1);
        assert!(app.services.notes.visible);
        assert_eq!(app.services.notes.notes[0].first_text(), "Hello");
        app.select_note(7);
        assert_eq!(app.services.notes.selected, Some(7));
        assert_eq!(app.map.center_lat, 52.9);
    }

    #[test]
    fn note_filters_match_status_and_author() {
        use rosm_core::api::{Note, NoteComment};
        let note = |id: i64, status: &str, users: &[&str]| Note {
            id,
            lat: 52.0,
            lon: 8.0,
            status: status.to_owned(),
            comments: users
                .iter()
                .map(|user| NoteComment {
                    action: "opened".to_owned(),
                    text: format!("comment by {user}"),
                    user: Some((*user).to_owned()),
                    timestamp: Some("2026-01-01".to_owned()),
                })
                .collect(),
        };
        let (mut app, _) = app_with(Vec::new());
        app.services.notes.notes = vec![
            note(1, "open", &["alice"]),
            note(2, "closed", &["bob", "alice"]),
            note(3, "open", &["bob"]),
        ];
        app.services.notes.me = Some("alice".to_owned());
        let ids = |app: &RosmApp| -> Vec<i64> {
            app.services
                .notes
                .visible_notes()
                .iter()
                .map(|note| note.id)
                .collect()
        };
        assert_eq!(ids(&app), vec![1, 2, 3]);
        app.services.notes.mode = NoteFilter::Open;
        assert_eq!(ids(&app), vec![1, 3]);
        app.services.notes.mode = NoteFilter::Closed;
        assert_eq!(ids(&app), vec![2]);
        app.services.notes.mode = NoteFilter::Mine;
        assert_eq!(ids(&app), vec![1]);
        app.services.notes.mode = NoteFilter::CommentedByMe;
        assert_eq!(ids(&app), vec![1, 2]);
        // Without a user name the author filters match nothing.
        app.services.notes.me = None;
        assert!(ids(&app).is_empty());
        app.services.notes.me = Some("alice".to_owned());
        app.services.notes.mode = NoteFilter::All;
        app.services.notes.filter = "BOB".to_owned();
        assert_eq!(ids(&app), vec![2, 3]);
        app.services.notes.filter = "2".to_owned();
        assert_eq!(ids(&app), vec![2]);
        app.services.notes.filter = "nothing".to_owned();
        assert!(ids(&app).is_empty());
    }

    #[test]
    fn notes_download_queries_the_bbox_and_pages_a_full_area() {
        let note = |id: i64| {
            format!(
                "<osm><note id='{id}' lat='52.9' lon='8.4' status='open'>\
                   <comment action='opened'><text>n{id}</text></comment></note></osm>"
            )
        };
        let (mut app, transport) = app_with(vec![
            HttpResponse::ok(format!("<osm>{}{}</osm>", note(1), note(2))),
            HttpResponse::ok(note(1)),
            HttpResponse::ok("<osm/>"),
            HttpResponse::ok(note(2)),
            HttpResponse::ok("<osm/>"),
        ]);
        app.services.notes.limit = 2;
        app.services.notes.closed_days = -1;
        app.download_notes();
        assert_eq!(app.services.notes.error, None);
        let ids: Vec<i64> = app.services.notes.notes.iter().map(|note| note.id).collect();
        assert_eq!(ids, vec![1, 2]);
        assert!(!app.services.notes.truncated);
        assert!(app.services.notes.bounds.is_some());
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 5);
        assert!(requests[0].url.contains("notes?bbox="));
        assert!(requests[0].url.contains("limit=2&closed=-1&format=json"));
        assert!(requests[1].url.contains("notes?bbox="));
    }

    #[test]
    fn a_drawn_box_downloads_its_notes() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok("<osm/>")]);
        // The notes box owns the drags: a half-drawn way is abandoned (its
        // node stays in the data) so no green preview survives under it.
        app.shell.tool = crate::ui::Tool::Add;
        app.draw_way_add(52.92, 8.42, None);
        let nodes = app.data().nodes.len();
        app.start_notes_box();
        assert!(!app.draft.is_active());
        assert_eq!(app.data().nodes.len(), nodes);
        assert!(app.services.notes.drawing_box);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let screen = egui::Rect::from_min_max(egui::pos2(100.0, 100.0), egui::pos2(300.0, 250.0));
        app.finish_notes_box(rect, screen);
        assert!(!app.services.notes.drawing_box);
        assert!(app.services.notes.bounds.is_some());
        assert_eq!(app.services.notes.error, None);
        assert!(transport.requests.borrow()[0].url.contains("notes?bbox="));
    }

    #[test]
    fn a_too_large_notes_area_shows_the_clear_message() {
        let (mut app, _) = app_with(vec![HttpResponse::status(400, "The bbox is too large")]);
        app.download_notes();
        assert_eq!(
            app.services.notes.error.as_deref(),
            Some(rosm_core::api::gui::NOTES_AREA_HINT)
        );
    }

    #[test]
    fn a_note_marker_is_picked_by_a_map_click() {
        let (mut app, _) = app_with(Vec::new());
        app.services.notes.visible = true;
        app.services.notes.notes = vec![rosm_core::api::Note {
            id: 7,
            lat: app.map.center_lat,
            lon: app.map.center_lon,
            status: "open".to_owned(),
            comments: Vec::new(),
        }];
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        assert_eq!(app.note_at_screen(rect, rect.center()), Some(7));
        assert_eq!(
            app.note_at_screen(rect, rect.center() + egui::vec2(40.0, 0.0)),
            None
        );
        app.services.notes.visible = false;
        assert_eq!(app.note_at_screen(rect, rect.center()), None);
    }

    #[test]
    fn opening_a_note_detail_selects_and_centres_it() {
        let (mut app, _) = app_with(Vec::new());
        app.services.notes.notes = vec![rosm_core::api::Note {
            id: 9,
            lat: 52.5,
            lon: 8.2,
            status: "open".to_owned(),
            comments: Vec::new(),
        }];
        app.open_note_detail(9);
        assert!(app.services.notes.detail_open);
        assert_eq!(app.services.notes.selected, Some(9));
        assert_eq!(app.map.center_lat, 52.5);
        // An unknown id opens nothing.
        app.services.notes.detail_open = false;
        app.open_note_detail(10);
        assert!(!app.services.notes.detail_open);
    }

    #[test]
    fn note_ages_parse_timestamps_and_read_naturally() {
        assert_eq!(timestamp_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(timestamp_secs("2026-12-01"), Some(1_796_083_200));
        assert_eq!(timestamp_secs("2024-02-29T12:34:56Z"), Some(1_709_210_096));
        assert_eq!(timestamp_secs("not a date"), None);
        assert_eq!(duration_label(0), "0 min");
        assert_eq!(duration_label(3 * 86_400), "3 d");
        assert_eq!(duration_label(45 * 86_400), "1 mo");
        assert_eq!(duration_label(400 * 86_400), "1 y");
        let note = rosm_core::api::Note {
            id: 7,
            lat: 1.0,
            lon: 2.0,
            status: "open".to_owned(),
            comments: vec![rosm_core::api::NoteComment {
                action: "opened".to_owned(),
                text: "Hello".to_owned(),
                user: Some("alice".to_owned()),
                timestamp: Some("2026-12-01T00:00:00Z".to_owned()),
            }],
        };
        let state = NotesState::default();
        assert_eq!(state.age_label(&note, 1_796_083_200 + 2 * 86_400), "2 d");
    }

    #[test]
    fn reloading_the_selected_note_keeps_its_new_comments() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm><note id='7' lat='52.9' lon='8.4' status='closed' comments='2'>\
               <comment action='opened'><text>Hello</text></comment>\
               <comment action='closed' user='bob'><text>Fixed</text></comment>\
             </note></osm>",
        )]);
        app.services.notes.notes = vec![rosm_core::api::Note {
            id: 7,
            lat: 52.9,
            lon: 8.4,
            status: "open".to_owned(),
            comments: Vec::new(),
        }];
        app.services.notes.selected = Some(7);
        app.reload_selected_note();
        assert_eq!(app.services.notes.error, None);
        let note = app.selected_note().unwrap();
        assert!(!note.is_open());
        assert_eq!(note.comments.len(), 2);
        assert_eq!(note.last_text(), "Fixed");
        assert!(transport.requests.borrow()[0].url.ends_with("/notes/7"));
    }

    #[test]
    fn changeset_manager_loads_metadata_and_contents() {
        let (mut app, _) = app_with(vec![
            HttpResponse::ok(
                "<osm><changeset id='9' open='true' user='me'>\
                   <tag k='comment' v='Hi'/></changeset></osm>",
            ),
            HttpResponse::ok("<osm><node id='1' version='2' lat='1' lon='2'/></osm>"),
        ]);
        app.services.changesets.id_input = "9".to_owned();
        app.load_changeset();
        let info = app.services.changesets.info.as_ref().unwrap();
        assert_eq!(info.tag("comment"), Some("Hi"));
        assert!(info.open);
        assert!(
            app.services
                .changesets
                .contents
                .as_ref()
                .unwrap()
                .node(1)
                .is_some()
        );
    }

    #[test]
    fn changeset_manager_needs_a_numeric_id() {
        let (mut app, _) = app_with(Vec::new());
        app.services.changesets.id_input = "abc".to_owned();
        app.load_changeset();
        assert!(
            app.services
                .changesets
                .error
                .as_deref()
                .unwrap()
                .contains("not a number")
        );
    }

    #[test]
    fn upload_needs_a_comment() {
        let (mut app, transport) = app_with(Vec::new());
        app.draw_node_at(52.5, 8.5);
        app.open_upload_dialog();
        app.upload_changes();
        assert!(
            app.services
                .upload
                .error
                .as_deref()
                .unwrap()
                .contains("comment")
        );
        assert!(transport.requests.borrow().is_empty());
    }

    fn note_response(id: i64, status: &str, action: &str, text: &str) -> HttpResponse {
        HttpResponse::ok(format!(
            "<osm><note id='{id}' lat='52.9' lon='8.4' status='{status}' comments='1'>\
               <comment action='{action}' timestamp='2026-01-01' user='u'>\
                 <text>{text}</text>\
               </comment>\
             </note></osm>"
        ))
    }

    #[test]
    fn the_note_mode_creates_the_note_at_the_clicked_position() {
        let (mut app, transport) = app_with(vec![note_response(56, "open", "opened", "bench")]);
        app.start_note_at(52.5163, 13.3777);
        assert!(app.services.notes.open);
        assert!(app.services.notes.visible);
        assert_eq!(
            app.services.notes.new_position,
            Some((52.5163, 13.3777))
        );
        app.services.notes.new_text = "bench".to_owned();
        app.create_note_at_center();
        let requests = transport.requests.borrow();
        assert!(
            requests[0].url.contains("lat=52.5163&lon=13.3777&text=bench"),
            "{}",
            requests[0].url
        );
        assert_eq!(app.services.notes.new_position, None);
        assert_eq!(app.services.notes.selected, Some(56));
    }

    #[test]
    fn creating_a_note_adds_it_to_the_list() {
        let (mut app, transport) = app_with(vec![note_response(55, "open", "opened", "hello")]);
        app.services.notes.new_text = " hello ".to_owned();
        app.create_note_at_center();
        assert_eq!(app.services.notes.selected, Some(55));
        assert_eq!(app.services.notes.notes.len(), 1);
        assert_eq!(app.services.notes.notes[0].first_text(), "hello");
        assert!(app.services.notes.new_text.is_empty());
        let requests = transport.requests.borrow();
        assert!(requests[0].url.contains("notes?lat=0&lon=0&text=hello"), "{}", requests[0].url);
    }

    #[test]
    fn commenting_then_closing_the_selected_note_updates_it() {
        let (mut app, transport) = app_with(vec![
            note_response(7, "open", "commented", "done"),
            note_response(7, "closed", "closed", "fixed"),
        ]);
        app.services.notes.notes = vec![Note {
            id: 7,
            lat: 52.9,
            lon: 8.4,
            status: "open".to_owned(),
            comments: vec![rosm_core::api::NoteComment {
                action: "opened".to_owned(),
                text: "problem".to_owned(),
                user: None,
                timestamp: None,
            }],
        }];
        app.services.notes.selected = Some(7);
        app.services.notes.comment_text = "done".to_owned();
        app.comment_selected_note();
        assert_eq!(app.services.notes.notes[0].comments.len(), 1);
        assert_eq!(app.services.notes.notes[0].last_text(), "done");
        assert!(app.services.notes.comment_text.is_empty());

        app.close_selected_note();
        assert!(!app.services.notes.notes[0].is_open());
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].url.contains("notes/7/comment?text=done"));
        assert!(requests[1].url.contains("notes/7/close"));
    }

    #[test]
    fn note_actions_report_a_missing_token_and_empty_text() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        app.api = OsmApi::offline(
            ApiConfig::new("", None),
            Box::new(Shared(Rc::new(MockTransport {
                requests: RefCell::new(Vec::new()),
                responses: RefCell::new(Vec::new()),
            }))),
        );
        app.services.notes.new_text = "x".to_owned();
        app.create_note_at_center();
        assert!(
            app.services
                .notes
                .error
                .as_deref()
                .unwrap()
                .contains("ROSM_OSM_TOKEN")
        );

        let (mut app, transport) = app_with(Vec::new());
        app.services.notes.new_text = "  ".to_owned();
        app.create_note_at_center();
        assert!(
            app.services
                .notes
                .error
                .as_deref()
                .unwrap()
                .contains("note text")
        );
        assert!(transport.requests.borrow().is_empty());
    }

    #[test]
    fn remote_import_decodes_gzip_osm_xml() {
        // gzip.compress(b"<osm version='0.6'><node id='1' lat='52.9' lon='8.4'/></osm>", mtime=0)
        const HEX: &str = "1f8b08000000000002ffb3c92fce55284b2d2acecccfb35537d03353b7b3c9cb4f4955c84cb155375457c8492cb1553735d2b30432412a2cf44cd4f5ed6cf481daec00d9f8a3d23c000000";
        let bytes: Vec<u8> = (0..HEX.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&HEX[index..index + 2], 16).unwrap())
            .collect();
        let ImportedData::Osm(data) = decode_import_bytes(&bytes).unwrap() else {
            panic!("expected OSM data");
        };
        assert_eq!(data.nodes.len(), 1);
        assert_eq!(data.nodes[&1].lat, 52.9);
        assert!(decode_import_bytes(&bytes[..20]).is_err());
    }

    #[test]
    fn remote_import_detects_gpx_by_content() {
        let gpx = b"<gpx version='1.1'><trk><trkseg><trkpt lat='52.9' lon='8.4'/></trkseg></trk></gpx>";
        let ImportedData::Gpx(parsed) = decode_import_bytes(gpx).unwrap() else {
            panic!("expected GPX data");
        };
        assert_eq!(parsed.point_count(), 1);
    }
}
