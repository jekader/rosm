//! Map viewport and painting, independent of any window.
//!
//! [`MapView`] is a plain value: centre, zoom and layer toggles. Everything
//! here can be exercised in a unit test with a bare [`egui::Rect`]; only the
//! paint methods need an egui painter, and egui itself needs no window.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use egui::{pos2, Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, Vec2};
use egui::emath::GuiRounding as _;

use crate::budget::{
    self, Charge, Detail, Dropped, FrameBudget, Layer, Plan, SceneCost, VertexStats, FRAME_VERTEX_BUDGET,
};
use crate::mappaint::{Geometry, LinkNeighbor, Links, MapStyle, PrimKind, RepeatAlign, SymbolShape};
use crate::osm::{DataSet, PrimitiveRef};
use rosm_core::model::Tags;
#[cfg(test)]
use crate::spatial::CachedPoint;
use crate::spatial::{
    CachedWay, MapCache, NODE_DRAW_CAP, WAY_MIN_SCREEN_SIZE, WAY_POINT_MIN_DISTANCE, WorldBounds,
};
use crate::tools::{DrawState, MovePreview, SelectCandidate, SelectHit, Selection};

/// The map background.
pub const MAP_BACKGROUND: Color32 = Color32::BLACK;
/// Untagged ways that no MapCSS rule matches: draw them explicitly so they do
/// not disappear against the black background.
pub const UNTAGGED_WAY_COLOR: Color32 = Color32::from_gray(170);
/// Node dots.
pub const NODE_COLOR: Color32 = Color32::from_rgb(255, 190, 80);
/// Default node border colour (the JOSM default style's node_standard).
pub const NODE_STROKE_COLOR: Color32 = Color32::from_rgb(255, 255, 0);
/// Fill of a selected node square (the JOSM default style's node_selected).
pub const NODE_SELECTED_FILL: Color32 = Color32::from_rgb(255, 0, 0);
/// Outer logical size of an ordinary node square at z17 and above.
pub const NODE_MARKER_SIZE: f32 = 5.0;
/// Outer logical size of a node shared by more than one way.
pub const NODE_CONNECTION_MARKER_SIZE: f32 = 7.0;
/// Radius of an unstyled node dot at full zoom.
pub const NODE_DOT_RADIUS: f32 = 2.5;
/// Highlight for selected primitives.
pub const SELECTION_COLOR: Color32 = Color32::from_rgb(255, 150, 64);
/// The way being drawn and its rubber-band line.
pub const DRAFT_COLOR: Color32 = Color32::from_rgb(120, 235, 160);
/// Ring around an existing node the draw tool would snap to.
pub const SNAP_COLOR: Color32 = Color32::from_rgb(235, 255, 240);
/// An open OSM note.
pub const NOTE_OPEN_COLOR: Color32 = Color32::from_rgb(255, 210, 90);
/// A resolved (closed) OSM note.
pub const NOTE_CLOSED_COLOR: Color32 = Color32::from_rgb(150, 158, 170);

/// The shape of a note marker: open notes are circles, closed ones squares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteMarkerShape {
    Circle,
    Square,
}

/// How one note is drawn: status colour and shape, larger when selected.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteMarker {
    pub color: Color32,
    pub shape: NoteMarkerShape,
    pub radius: f32,
    pub selected: bool,
}

/// The marker style of a note: open amber circles, closed grey squares, and
/// the selected note drawn larger.
pub fn note_marker(note: &rosm_core::api::Note, selected: Option<i64>) -> NoteMarker {
    let selected = selected == Some(note.id);
    NoteMarker {
        color: if note.is_open() {
            NOTE_OPEN_COLOR
        } else {
            NOTE_CLOSED_COLOR
        },
        shape: if note.is_open() {
            NoteMarkerShape::Circle
        } else {
            NoteMarkerShape::Square
        },
        radius: if selected { 8.0 } else { 6.0 },
        selected,
    }
}
/// GPX tracks, routes and waypoints.
pub const GPX_COLOR: Color32 = Color32::from_rgb(110, 235, 150);
/// A geotagged photo marker.
pub const PHOTO_COLOR: Color32 = Color32::from_rgb(90, 200, 240);
/// An audio marker.
pub const AUDIO_COLOR: Color32 = Color32::from_rgb(230, 120, 220);
/// The audio play head on the track.
pub const PLAYHEAD_COLOR: Color32 = Color32::from_rgb(255, 90, 90);
/// Click radius (in points) for picking a node.
pub const NODE_HIT_RADIUS: f32 = 8.0;
/// Click radius (in points) for picking a way.
pub const WAY_HIT_RADIUS: f32 = 6.0;

/// The map projection chosen in Preferences → Projection.
///
/// JOSM ships a long list of regional projections; ROSM keeps the two global
/// choices that the rest of the map machinery can support without a datum
/// library: spherical Mercator (the default and the OSM slippy-map projection)
/// and plain geographic coordinates (WGS84, EPSG:4326). The tile layer still
/// fetches Web-Mercator tiles; only the viewport transform changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Projection {
    #[default]
    Mercator,
    Wgs84,
}

impl Projection {
    pub const ALL: [Self; 2] = [Self::Mercator, Self::Wgs84];

    /// The stable id written to the configuration file.
    pub fn id(self) -> &'static str {
        match self {
            Self::Mercator => "mercator",
            Self::Wgs84 => "wgs84",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mercator => "Mercator",
            Self::Wgs84 => "WGS84 Geographic",
        }
    }

    pub fn epsg(self) -> u32 {
        match self {
            Self::Mercator => 3857,
            Self::Wgs84 => 4326,
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Mercator => {
                "Spherical Mercator, the OSM slippy-map projection; mercator \
                 latitude keeps shapes sane away from the equator."
            }
            Self::Wgs84 => {
                "Direct latitude/longitude; equal spacing in degrees, so east-west \
                 distances look longer towards the poles."
            }
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "mercator" | "web mercator" | "3857" => Some(Self::Mercator),
            "wgs84" | "wgs84 geographic" | "geographic" | "4326" => Some(Self::Wgs84),
            _ => None,
        }
    }

    /// Projects latitude/longitude into the view plane.
    pub fn project(self, lat: f64, lon: f64) -> (f64, f64) {
        match self {
            Self::Mercator => project(lat, lon),
            Self::Wgs84 => (lon, lat.clamp(-85.0, 85.0)),
        }
    }

    /// Inverse of [`Projection::project`].
    pub fn unproject(self, x: f64, y: f64) -> (f64, f64) {
        match self {
            Self::Mercator => unproject(x, y),
            Self::Wgs84 => (y, x),
        }
    }
}

/// Metres per degree along the equator (and per degree in the Web-Mercator
/// projected plane, whose x/y are both scaled by the same Earth radius).
pub const METRES_PER_DEGREE: f64 = 111_319.490_793_078_6;
/// Metres per degree of latitude, used by the geographic WGS84 projection.
pub const MERIDIAN_METRES_PER_DEGREE: f64 = 110_574.0;

/// Web-Mercator-style projection: longitude in degrees, latitude in Mercator
/// degrees. The map only needs a locally consistent projection, and this one
/// keeps shapes sane away from the equator while the inverse stays exact.
pub fn project(lat: f64, lon: f64) -> (f64, f64) {
    let lat = lat.clamp(-85.0, 85.0).to_radians();
    let y = (std::f64::consts::FRAC_PI_4 + lat / 2.0)
        .tan()
        .ln()
        .to_degrees();
    (lon, y)
}

/// Inverse of [`project`].
pub fn unproject(x: f64, y: f64) -> (f64, f64) {
    let lat = (2.0 * y.to_radians().exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees();
    (lat, x)
}

/// Closest point on the segment `a`-`b` to `p`, all as lat/lon, computed in
/// the projected plane. Returns the lat/lon of that point.
pub fn closest_point_on_segment(
    a: (f64, f64),
    b: (f64, f64),
    p: (f64, f64),
) -> (f64, f64) {
    closest_point_on_segment_in(Projection::Mercator, a, b, p)
}

/// [`closest_point_on_segment`] in an explicit projection, so the hit maths
/// matches the viewport when Preferences → Projection changes.
pub fn closest_point_on_segment_in(
    projection: Projection,
    a: (f64, f64),
    b: (f64, f64),
    p: (f64, f64),
) -> (f64, f64) {
    let (ax, ay) = projection.project(a.0, a.1);
    let (bx, by) = projection.project(b.0, b.1);
    let (px, py) = projection.project(p.0, p.1);
    let (abx, aby) = (bx - ax, by - ay);
    let len_sq = abx * abx + aby * aby;
    let t = if len_sq <= f64::EPSILON {
        0.0
    } else {
        (((px - ax) * abx + (py - ay) * aby) / len_sq).clamp(0.0, 1.0)
    };
    projection.unproject(ax + abx * t, ay + aby * t)
}

/// Bounding box of the live nodes of a data set in
/// (min_lat, min_lon, max_lat, max_lon) order.
pub fn data_bounds(data: &DataSet) -> Option<(f64, f64, f64, f64)> {
    let mut iter = data.nodes.values().filter(|node| !node.deleted);
    let first = iter.next()?;
    let (mut min_lat, mut min_lon, mut max_lat, mut max_lon) =
        (first.lat, first.lon, first.lat, first.lon);
    for node in iter {
        min_lat = min_lat.min(node.lat);
        min_lon = min_lon.min(node.lon);
        max_lat = max_lat.max(node.lat);
        max_lon = max_lon.max(node.lon);
    }
    Some((min_lat, min_lon, max_lat, max_lon))
}

/// What the last [`MapView::paint`] drew, for the benchmark and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaintStats {
    /// Live ways in the data set.
    pub ways: usize,
    /// Ways whose bounds intersect the viewport.
    pub ways_visible: usize,
    /// Ways whose polyline was handed to egui.
    pub ways_drawn: usize,
    /// Screen points in the drawn way polylines.
    pub way_points: usize,
    /// Live nodes in the data set.
    pub nodes: usize,
    /// Nodes whose position is inside the viewport; an upper bound when
    /// `node_lod` is set (the grid cells are counted, not every node).
    pub nodes_visible: usize,
    /// Node circles handed to egui.
    pub nodes_drawn: usize,
    /// True when the node level of detail hid unselected nodes.
    pub node_lod: bool,
    /// Multipolygon relations whose area fill was drawn.
    pub relation_areas: usize,
    /// Rings (outer plus inner) handed to the relation fill.
    pub relation_rings: usize,
    /// The per-layer shape and vertex counts of this frame.
    pub vertices: VertexStats,
    /// The staged scene's estimated cost at full detail.
    pub scene_vertices: usize,
    /// What the chosen plan allowed for this frame.
    pub plan_vertices: usize,
    /// The vertex allowance this frame painted under.
    pub vertex_budget: usize,
    /// Shapes and vertices the budget refused.
    pub dropped: Dropped,
    /// The degradation stage this frame painted at.
    pub detail: Detail,
    /// The adaptive detail level this frame painted at (labels, node dots,
    /// minor primitives). It is separate from the vertex-budget `detail`.
    pub adaptive: crate::adaptive::Level,
}

impl PaintStats {
    /// Estimated vertices handed to egui in this frame.
    pub fn estimated_vertices(&self) -> usize {
        self.vertices.vertices()
    }
}

/// The primitives directly referenced by the selected relations. Selecting a
/// relation highlights its members, like JOSM's relation editor.
fn selected_relation_members(data: &DataSet, selection: &Selection) -> HashSet<PrimitiveRef> {
    let mut members = HashSet::new();
    for primitive in selection.items() {
        let PrimitiveRef::Relation(id) = *primitive else {
            continue;
        };
        let Some(relation) = data.relation(id).filter(|relation| !relation.deleted) else {
            continue;
        };
        for member in &relation.members {
            members.insert(match member.kind.as_str() {
                "node" => PrimitiveRef::Node(member.id),
                "way" => PrimitiveRef::Way(member.id),
                _ => PrimitiveRef::Relation(member.id),
            });
        }
    }
    members
}

/// The primitives highlighted like selected objects: the members of the
/// selected relations plus the hovered relation editor row.
fn relation_member_highlights(
    data: &DataSet,
    selection: &Selection,
    hover: Option<PrimitiveRef>,
) -> HashSet<PrimitiveRef> {
    let mut members = selected_relation_members(data, selection);
    if let Some(hover) = hover {
        members.insert(hover);
    }
    members
}

/// One way's staged paint data between the fill pass and the z-index line pass.
struct PaintedWay {
    id: i64,
    points: Vec<Pos2>,
    style: Rc<crate::mappaint::Style>,
    label: Option<String>,
    /// `1` draws direction arrows along the node order, `-1` against it.
    oneway: i8,
    closed: bool,
    building: bool,
    /// Estimated vertices this way would emit at full detail.
    cost: usize,
    /// Thin, unfilled, short ways are the first to go when the budget shrinks.
    minor: bool,
}

/// One relation area staged between the gather pass and the paint pass.
struct PaintedArea {
    rings: Vec<Vec<Pos2>>,
    /// Whether each ring is an outer ring (the rest are holes).
    outer: Vec<bool>,
    bounds: Rect,
    style: Rc<crate::mappaint::Style>,
    label: Option<String>,
    building: bool,
    cost: usize,
    minor: bool,
}

/// One node staged between the gather pass and the paint pass.
struct PaintedNode {
    id: i64,
    pos: Pos2,
    style: Rc<crate::mappaint::Style>,
    label: Option<String>,
    cost: usize,
    /// The node belongs to more than one way, so its square is 7x7 px.
    connection: bool,
}

/// An assembled multipolygon ring in projected coordinates (tests use this
/// reference implementation; the paint path reads `MapCache`'s cached rings).
#[cfg(test)]
#[derive(Clone, Debug)]
struct RelationRing {
    outer: bool,
    points: Vec<CachedPoint>,
}

/// Joins open member ways end to end into closed rings. Closed ways stay as
/// they are; a chain that cannot close is dropped, like an incomplete
/// multipolygon in JOSM.
#[cfg(test)]
fn assemble_rings(mut segments: Vec<(bool, Vec<CachedPoint>)>) -> Vec<RelationRing> {
    let mut rings = Vec::new();
    let mut pending: Vec<(bool, Vec<CachedPoint>)> = Vec::new();
    segments.reverse();
    pending.append(&mut segments);

    while let Some((outer, mut points)) = pending.pop() {
        if points.len() >= 4
            && points.first().map(|point| point.node) == points.last().map(|point| point.node)
        {
            points.pop();
            if points.len() >= 3 {
                rings.push(RelationRing { outer, points });
            }
            continue;
        }
        if points.len() < 2 {
            continue;
        }
        let start = points.first().map(|point| point.node);
        loop {
            let Some(end) = points.last().map(|point| point.node) else {
                break;
            };
            if Some(end) == start && points.len() >= 4 {
                points.pop();
                if points.len() >= 3 {
                    rings.push(RelationRing { outer, points });
                }
                break;
            }
            let Some(index) = pending.iter().position(|(_, candidate)| {
                candidate.first().map(|point| point.node) == Some(end)
                    || candidate.last().map(|point| point.node) == Some(end)
            }) else {
                break;
            };
            let (_, mut next) = pending.remove(index);
            if next.last().map(|point| point.node) == Some(end) {
                next.reverse();
            }
            // Skip the shared endpoint; the previous ring already has it.
            points.extend(next.into_iter().skip(1));
        }
    }
    rings
}

/// Multiplies a colour's alpha by a 0..1 opacity.
fn with_opacity(color: Color32, opacity: f32) -> Color32 {
    let alpha = (f32::from(color.a()) * opacity.clamp(0.0, 1.0)) as u8;
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

/// A painter that fades everything it draws by `opacity`, for a layer's
/// transparency. egui applies the factor to every shape added through it, so
/// meshes, lines, text and icons fade together and blend with the layers below.
pub fn faded_painter(painter: &Painter, opacity: f32) -> Painter {
    let mut faded = painter.clone();
    faded.multiply_opacity(opacity.clamp(0.0, 1.0));
    faded
}

/// The screen bounds of a polyline, for the pan cache's viewport test.
fn points_bounds(points: &[Pos2]) -> Rect {
    points
        .iter()
        .fold(Rect::NOTHING, |bounds, point| {
            bounds.union(Rect::from_center_size(*point, Vec2::ZERO))
        })
}

/// Margin the pan shape cache pre-renders around the viewport, as a fraction
/// of the viewport width and height on each side.
const SHAPE_CACHE_MARGIN: f32 = 0.25;

/// `ROSM_NO_PAN_CACHE=1` disables the pan shape cache, for a before/after
/// benchmark and for tests that want the uncached path.
fn pan_cache_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("ROSM_NO_PAN_CACHE").is_none())
}

/// Conservative vertex cost of one shape, using the calibrated model in
/// [`crate::budget`].
fn shape_cost(shape: &egui::Shape) -> usize {
    match shape {
        egui::Shape::Noop => 0,
        egui::Shape::Vec(shapes) => shapes.iter().map(shape_cost).sum(),
        egui::Shape::Ellipse(_) => budget::circle_cost(32.0),
        egui::Shape::Circle(circle) => budget::circle_cost(circle.radius),
        egui::Shape::LineSegment { .. } => budget::line_cost(2),
        egui::Shape::Path(path) => {
            budget::line_cost(path.points.len()) + usize::from(path.fill != Color32::TRANSPARENT) * 8
        }
        egui::Shape::Band(_) => 64,
        egui::Shape::Rect(_) => 8,
        egui::Shape::Text(text) => budget::text_cost(&text.galley.job.text),
        egui::Shape::Mesh(mesh) => budget::mesh_cost(mesh.vertices.len()),
        egui::Shape::QuadraticBezier(_) | egui::Shape::CubicBezier(_) => 64,
        _ => 16,
    }
}

/// One egui draw instruction the map emitted, kept so a pan can replay it
/// without projecting or styling the data again.
#[derive(Clone, Debug)]
enum PaintOp {
    Shape(egui::Shape),
    Text {
        pos: Pos2,
        anchor: Align2,
        text: String,
        font: FontId,
        color: Color32,
    },
    Svg {
        shape: std::rc::Rc<crate::svg::IconShape>,
        center: Pos2,
        width: f32,
        height: f32,
        opacity: f32,
    },
    /// A baked icon drawn as one textured quad.
    IconQuad {
        texture: egui::TextureId,
        rect: Rect,
        uv: Rect,
        color: Color32,
    },
}

/// A recorded op with its budget charge and the group (primitive) it belongs to.
#[derive(Clone, Debug)]
struct RecordedOp {
    group: usize,
    layer: Layer,
    overlay: bool,
    cost: usize,
    op: PaintOp,
}

/// How a recorded group is tested against the viewport on replay.
#[derive(Clone, Copy, Debug)]
enum GroupGeometry {
    /// Areas and ways: the screen bounds must intersect the viewport.
    Bounds(Rect),
    /// Nodes: the point must be inside the viewport.
    Point(Pos2),
    /// Selection and hover overlays: always drawn.
    Always,
}

/// What kind of primitive a recorded group came from, for the paint statistics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GroupKind {
    Area,
    Way,
    SelectedWay,
    Node,
    /// A named node kept only for its text while the node LOD hides its dot.
    NodeLabel,
    HighlightedNode,
}

/// One primitive's worth of recorded paint.
#[derive(Clone, Copy, Debug)]
struct GroupMeta {
    geometry: GroupGeometry,
    /// Estimated scene cost at full detail (zero for overlays).
    cost: usize,
    minor: bool,
    label_cost: usize,
    /// Screen points of a way (for the paint statistics).
    points: usize,
    /// Rings of a relation area (for the paint statistics).
    rings: usize,
    kind: GroupKind,
}

impl GroupMeta {
    fn visible(&self, rect: Rect, delta: Vec2) -> bool {
        match self.geometry {
            GroupGeometry::Bounds(bounds) => bounds.translate(delta).intersects(rect),
            GroupGeometry::Point(pos) => rect.contains(pos + delta),
            GroupGeometry::Always => true,
        }
    }
}

/// The shapes of one recorded paint pass, grouped by primitive.
#[derive(Default)]
struct Recorder {
    groups: Vec<GroupMeta>,
    ops: Vec<RecordedOp>,
}

/// A viewport's recorded shapes plus the pan margin around it. While the view
/// stays inside `margin` the shapes are replayed translated by the pan delta;
/// leaving it (or any other view change) rebuilds.
#[derive(Clone, Debug)]
struct ShapeCache {
    key: Option<u64>,
    viewport: Rect,
    /// Projected centre the shapes were recorded at.
    center: (f64, f64),
    groups: Vec<GroupMeta>,
    ops: Vec<RecordedOp>,
    cost: usize,
    stats: PaintStats,
    builds: u64,
    hits: u64,
}

impl Default for ShapeCache {
    fn default() -> Self {
        Self {
            key: None,
            viewport: Rect::NOTHING,
            center: (0.0, 0.0),
            groups: Vec::new(),
            ops: Vec::new(),
            cost: 0,
            stats: PaintStats::default(),
            builds: 0,
            hits: 0,
        }
    }
}

impl ShapeCache {
    fn invalidate(&mut self) {
        self.key = None;
        self.center = (0.0, 0.0);
        self.groups.clear();
        self.ops.clear();
        self.cost = 0;
    }
}

/// One baked icon texture: the icon name and the texel size it was baked at.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct IconTextureKey {
    name: String,
    width: u32,
    height: u32,
}

/// Baked icon textures for the map, keyed by icon and texel size.
///
/// Painting the SVG vector geometry per instance costs thousands of vertices
/// for detailed icons (the street lamp alone is over 7,000), which used to
/// exhaust the frame budget and starve whole POI and label layers. JOSM
/// rasterises its icons once and blits them; baking each icon into a texture
/// and drawing one textured quad brings an instance down to four vertices.
#[derive(Clone, Default)]
struct IconTextures {
    /// `None` caches a bake that produced nothing, so it is not retried every
    /// instance.
    entries: RefCell<HashMap<IconTextureKey, Option<egui::TextureHandle>>>,
}

impl std::fmt::Debug for IconTextures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IconTextures")
            .field("entries", &self.entries.borrow().len())
            .finish()
    }
}

impl IconTextures {
    /// The texture and UV rectangle for `shape` drawn at `width` x `height`
    /// points, baking it on first use.
    fn quad(
        &self,
        ctx: &egui::Context,
        name: &str,
        shape: &crate::svg::IconShape,
        width: f32,
        height: f32,
    ) -> Option<(egui::TextureId, Rect)> {
        let [width_px, height_px] = crate::svg::raster_size(width, height, ctx.pixels_per_point());
        let key = IconTextureKey {
            name: name.to_owned(),
            width: width_px,
            height: height_px,
        };
        let mut entries = self.entries.borrow_mut();
        if let Some(entry) = entries.get(&key) {
            return entry
                .as_ref()
                .map(|handle| (handle.id(), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0))));
        }
        let handle = crate::svg::rasterize(shape, width_px, height_px).map(|image| {
            ctx.load_texture(
                format!("rosm-icon:{name}:{width_px}x{height_px}"),
                image,
                egui::TextureOptions::LINEAR,
            )
        });
        let result = handle
            .as_ref()
            .map(|handle| (handle.id(), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0))));
        entries.insert(key, handle);
        result
    }
}

/// Where the budgeted paint path sends its shapes.
enum PaintTarget<'p> {
    /// Draw into the live egui painter.
    Live(&'p Painter),
    /// Record shapes for the pan cache instead of drawing them.
    Record(&'p mut Recorder),
}

/// A painter that charges every shape against the frame's vertex budget
/// before handing it to egui. The current [`Layer`] routes the charge to the
/// right pool and to the `--bench-vertices` breakdown.
struct BudgetedPainter<'p, 'a> {
    target: PaintTarget<'p>,
    charge: &'p mut Charge<'a>,
    /// The egui context, for loading baked icon textures.
    ctx: &'p egui::Context,
    /// Baked icon textures of this map view.
    icons: &'p IconTextures,
    layer: Layer,
    /// Selection and hover overlays bypass the category pools.
    overlay: bool,
    /// The global Area fill opacity multiplier.
    area_fill_opacity: f32,
    /// The recorded group the next shape belongs to.
    group: usize,
}

impl<'p, 'a> BudgetedPainter<'p, 'a> {
    fn new(
        target: PaintTarget<'p>,
        charge: &'p mut Charge<'a>,
        ctx: &'p egui::Context,
        icons: &'p IconTextures,
        layer: Layer,
    ) -> Self {
        Self {
            target,
            charge,
            ctx,
            icons,
            layer,
            overlay: false,
            area_fill_opacity: 1.0,
            group: usize::MAX,
        }
    }

    fn set_layer(&mut self, layer: Layer) {
        self.layer = layer;
    }

    fn set_overlay(&mut self, overlay: bool) {
        self.overlay = overlay;
    }

    /// The alpha multiplier for polygon fills: the Area fill opacity setting,
    /// except for selection/hover overlays, which stay at full strength.
    fn fill_opacity(&self) -> f32 {
        if self.overlay {
            1.0
        } else {
            self.area_fill_opacity.clamp(0.0, 1.0)
        }
    }

    /// Starts a recorded group; returns its index (unused in live mode).
    fn begin_group(&mut self, meta: GroupMeta) -> usize {
        match &mut self.target {
            PaintTarget::Live(_) => usize::MAX,
            PaintTarget::Record(recorder) => {
                recorder.groups.push(meta);
                self.group = recorder.groups.len() - 1;
                self.group
            }
        }
    }

    /// Whether this painter records shapes instead of drawing them.
    fn recording(&self) -> bool {
        matches!(self.target, PaintTarget::Record(_))
    }

    /// Continues a previous group (a way's label is painted after every line).
    fn set_group(&mut self, group: usize) {
        if matches!(self.target, PaintTarget::Record(_)) {
            self.group = group;
        }
    }

    /// Charges `vertices` against the current layer, drawing only if it fits.
    fn charge(&mut self, vertices: usize) -> bool {
        if self.overlay {
            self.charge.charge_overlay(self.layer, vertices)
        } else {
            self.charge.charge(self.layer, vertices)
        }
    }

    fn record(&mut self, cost: usize, op: PaintOp) {
        if let PaintTarget::Record(recorder) = &mut self.target {
            recorder.ops.push(RecordedOp {
                group: self.group,
                layer: self.layer,
                overlay: self.overlay,
                cost,
                op,
            });
        }
    }

    fn add(&mut self, shape: egui::Shape) -> bool {
        let cost = shape_cost(&shape);
        if cost == 0 || self.charge(cost) {
            match &mut self.target {
                PaintTarget::Live(painter) => {
                    painter.add(shape);
                }
                PaintTarget::Record(_) => self.record(cost, PaintOp::Shape(shape)),
            }
            true
        } else {
            false
        }
    }

    fn text(
        &mut self,
        pos: Pos2,
        anchor: Align2,
        text: impl ToString,
        font: FontId,
        color: Color32,
    ) -> bool {
        let text = text.to_string();
        let cost = budget::text_cost(&text);
        if !self.charge(cost) {
            return false;
        }
        match &mut self.target {
            PaintTarget::Live(painter) => {
                painter.text(pos, anchor, text, font, color);
            }
            PaintTarget::Record(_) => self.record(
                cost,
                PaintOp::Text {
                    pos,
                    anchor,
                    text,
                    font,
                    color,
                },
            ),
        }
        true
    }

    fn circle_filled(&mut self, center: Pos2, radius: f32, color: Color32) -> bool {
        self.add(egui::Shape::circle_filled(center, radius, color))
    }

    fn circle_stroke(&mut self, center: Pos2, radius: f32, stroke: Stroke) -> bool {
        self.add(egui::Shape::circle_stroke(center, radius, stroke))
    }

    fn rect_filled(
        &mut self,
        rect: Rect,
        rounding: impl Into<egui::epaint::CornerRadius>,
        color: Color32,
    ) -> bool {
        self.add(egui::Shape::rect_filled(rect, rounding, color))
    }

    /// Draws (or records) one cached SVG icon. The caller does not charge it:
    /// the icon cost is charged here as one unit.
    ///
    /// Icons without text are baked into textures and drawn as one quad;
    /// text-bearing icons and failed bakes keep the vector path.
    fn svg(
        &mut self,
        name: &str,
        shape: std::rc::Rc<crate::svg::IconShape>,
        center: Pos2,
        width: f32,
        height: f32,
        opacity: f32,
    ) -> bool {
        if let Some((texture, uv)) = self.icons.quad(self.ctx, name, &shape, width, height) {
            let cost = 4;
            if !self.charge(cost) {
                return false;
            }
            let rect = Rect::from_center_size(center, egui::vec2(width, height));
            let color = Color32::from_white_alpha((opacity.clamp(0.0, 1.0) * 255.0).round() as u8);
            match &mut self.target {
                PaintTarget::Live(painter) => {
                    let mut mesh = egui::Mesh::with_texture(texture);
                    mesh.add_rect_with_uv(rect, uv, color);
                    painter.add(egui::Shape::mesh(mesh));
                }
                PaintTarget::Record(_) => {
                    self.record(cost, PaintOp::IconQuad { texture, rect, uv, color });
                }
            }
            return true;
        }
        let cost = budget::icon_cost(&shape);
        if !self.charge(cost) {
            return false;
        }
        match &mut self.target {
            PaintTarget::Live(painter) => {
                crate::svg::paint_sized(painter, &shape, center, width, height, opacity);
            }
            PaintTarget::Record(_) => self.record(
                cost,
                PaintOp::Svg {
                    shape,
                    center,
                    width,
                    height,
                    opacity,
                },
            ),
        }
        true
    }
}

/// Whether a way is one-way and in which direction: `1` with its node order,
/// `-1` against it, `0` not one-way. Like JOSM, motorways and roundabouts are
/// one-way unless explicitly tagged `oneway=no`.
fn oneway_direction(tags: &Tags) -> i8 {
    match tags.get("oneway") {
        Some("yes" | "true" | "1") => return 1,
        Some("-1" | "reverse") => return -1,
        Some("no" | "false" | "0") => return 0,
        _ => {}
    }
    if tags.get("junction") == Some("roundabout") {
        return 1;
    }
    matches!(
        tags.get("highway"),
        Some("motorway" | "motorway_link")
    ) as i8
}

/// Arrow anchors and directions at a roughly constant screen spacing along a
/// polyline. `reverse` flips the direction (for `oneway=-1`).
fn oneway_arrows(points: &[Pos2], spacing: f32, reverse: bool) -> Vec<(Pos2, Vec2)> {
    let mut arrows = Vec::new();
    if points.len() < 2 || spacing <= 1.0 {
        return arrows;
    }
    let mut next = spacing * 0.5;
    let mut walked = 0.0f32;
    for pair in points.windows(2) {
        let delta = pair[1] - pair[0];
        let length = delta.length();
        if length <= f32::EPSILON {
            continue;
        }
        let direction = delta / length;
        while next <= walked + length {
            let distance = next - walked;
            let position = pair[0] + direction * distance;
            let direction = if reverse { -direction } else { direction };
            arrows.push((position, direction));
            next += spacing;
        }
        walked += length;
    }
    arrows
}

/// Draws JOSM's one-way direction arrows on a way.
fn paint_oneway_arrows(painter: &mut BudgetedPainter<'_, '_>, points: &[Pos2], reverse: bool) {
    // Keep arrows apart on a long way and off the very short stubs.
    let spacing = 64.0;
    for (position, direction) in oneway_arrows(points, spacing, reverse) {
        let normal = egui::vec2(-direction.y, direction.x);
        let tip = position + direction * 6.0;
        let left = position - direction * 4.0 + normal * 4.0;
        let right = position - direction * 4.0 - normal * 4.0;
        painter.add(egui::Shape::convex_polygon(
            vec![tip, left, right],
            Color32::from_rgb(245, 245, 245),
            Stroke::new(1.0, Color32::from_black_alpha(220)),
        ));
    }
}

/// Buildings are small and there is often no imagery underneath, so a
/// partial (edge-band) fill would leave their middle black and look like a
/// hole. Always fill them completely.
fn is_building(tags: &Tags) -> bool {
    tags.get("building").is_some() || tags.get("building:part").is_some()
}

/// Whether no MapCSS rule matched a way, so it would otherwise be invisible.
fn is_unstyled(style: &crate::mappaint::Style) -> bool {
    style.line_color.is_none() && style.fill_color.is_none() && style.props.is_empty()
}

/// How many text runs [`paint_label`] draws for a style: the halo is eight
/// offset copies plus the text itself.
fn label_copies(style: &crate::mappaint::Style) -> usize {
    if style.halo_color.is_some() && style.halo_radius > 0.0 {
        9
    } else {
        1
    }
}

/// Estimated vertices of one label, halo included.
fn label_cost(style: &crate::mappaint::Style, label: &str) -> usize {
    budget::text_cost(label) * label_copies(style)
}

fn screen_length(points: &[Pos2]) -> f32 {
    points.windows(2).map(|pair| pair[0].distance(pair[1])).sum()
}

/// Estimated vertices of a dashed line: every "on" dash is a two-point
/// segment, so its length over one pattern period is the dash count.
fn dash_cost(points: &[Pos2], pattern: Option<&[f32]>) -> usize {
    let Some(pattern) = pattern else {
        return 0;
    };
    let period: f32 = pattern.iter().filter(|part| **part > 0.0).sum();
    if !(period > 0.0) {
        return 0;
    }
    // The dash phase restarts at every segment, so each one paints at least
    // one dash however short it is. A degenerate period can make one segment
    // astronomically costly, so the estimate is capped: a million dashes is
    // already far over any frame budget, and the cap keeps the scene totals
    // from overflowing.
    const MAX_DASHES: f64 = 1_000_000.0;
    let dashes: f64 = points
        .windows(2)
        .map(|pair| {
            let dashes = f64::from(pair[0].distance(pair[1])) / f64::from(period);
            dashes.ceil().max(1.0)
        })
        .sum();
    let dashes = dashes.min(MAX_DASHES) as usize;
    dashes.saturating_mul(budget::line_cost(2))
}

/// Scanlines a scanline fill of these points would touch.
fn fill_scanlines(points: &[Pos2]) -> usize {
    let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
    for point in points {
        min_y = min_y.min(point.y);
        max_y = max_y.max(point.y);
    }
    if !min_y.is_finite() || max_y <= min_y {
        return 0;
    }
    let step = ((max_y - min_y) / 200.0).clamp(crate::area::SCAN_STEP, 4.0);
    ((max_y - min_y) / step).ceil() as usize + 1
}

/// Estimated vertices of one staged area: fills and ring outlines. Kept
/// deliberately pessimistic - a scanline ring can produce several spans per
/// line and a styled ring may paint a casing under the main line.
fn area_cost(rings: &[Vec<Pos2>], style: &crate::mappaint::Style) -> usize {
    let mut cost = 0;
    let casing = usize::from(style.casing_width > 0.0 && style.casing_color.is_some());
    for ring in rings {
        cost += budget::line_cost(ring.len()) * (1 + casing);
        cost += dash_cost(ring, style.line_dashes.as_deref());
        cost += dash_cost(ring, style.casing_dashes.as_deref());
        cost += 16 * fill_scanlines(ring);
    }
    cost
}

/// Estimated vertices of one staged way's geometry at full detail (its label
/// is accounted for separately so the plan can drop labels first).
fn way_cost(
    points: &[Pos2],
    style: &crate::mappaint::Style,
    oneway: i8,
    closed: bool,
) -> usize {
    let mut cost = styled_line_cost(points, style);
    if closed && style.fill_color.is_some() {
        cost += 4 * fill_scanlines(points);
    }
    if let Some(icon) = &style.repeat_image
        && let Some(shape) = crate::svg::load(icon)
    {
        let tiles = repeat_positions(
            points,
            shape.natural_width.max(2.0),
            style.repeat_image_offset,
        )
        .len();
        cost += tiles * icon_instance_cost(&shape);
    }
    if oneway != 0 {
        cost += oneway_arrows(points, 64.0, oneway < 0).len() * budget::polygon_cost(3);
    }
    cost
}

/// Estimated vertices of one painted icon instance: a baked icon is one
/// textured quad, a text-bearing icon keeps its vector geometry.
fn icon_instance_cost(shape: &crate::svg::IconShape) -> usize {
    if crate::svg::is_rasterizable(shape) {
        4
    } else {
        budget::icon_cost(shape)
    }
}

/// Estimated vertices of one node's symbol.
fn node_symbol_cost(style: &crate::mappaint::Style, zoom: f64) -> usize {
    let mut cost = 0;
    if let Some(icon) = &style.icon {
        cost += crate::svg::load(icon)
            .map(|shape| icon_instance_cost(&shape))
            .unwrap_or(32);
    } else if zoom >= NODE_DOT_FULL_ZOOM
        && style.symbol_shape == SymbolShape::Square
        && style.symbol_size > 0.0
    {
        // The square marker is a filled rectangle plus four one-pixel outline
        // bars (or just the outline when unfilled). Each rect costs 8 vertices
        // in shape_cost and the budget model.
        if style.symbol_fill.is_some() {
            cost += 8;
        }
        if style.symbol_stroke.is_some() || style.symbol_fill.is_none() {
            cost += 4 * 8;
        }
    } else if style.symbol_shape != SymbolShape::None
        && style.symbol_size > 0.0
        && let Some(size) = node_dot_radius(zoom, style.symbol_size.clamp(1.0, 20.0))
    {
        cost += budget::circle_cost(size);
        if style.symbol_stroke.is_some() {
            cost += budget::circle_cost(size + 1.0);
        }
    } else if !style.has_paint()
        && let Some(radius) = node_dot_radius(zoom, NODE_DOT_RADIUS)
    {
        cost += budget::circle_cost(radius);
    }
    cost
}

/// A way is minor when it is a thin, unfilled line that is short on screen:
/// the first thing to drop once the budget has eaten the labels.
fn way_is_minor(style: &crate::mappaint::Style, points: &[Pos2]) -> bool {
    style.fill_color.is_none()
        && style.icon.is_none()
        && style.line_width < 2.0
        && screen_length(points) < 200.0
}

/// A relation area is minor when it is small on screen and carries no fill.
fn area_is_minor(bounds: Rect, style: &crate::mappaint::Style) -> bool {
    style.fill_color.is_none() && bounds.width() * bounds.height() < 256.0
}

/// One stroke a way style paints: its width, colour and dash pattern.
struct StyledStroke<'a> {
    width: f32,
    color: Color32,
    dashes: Option<&'a [f32]>,
}

/// The strokes a way style paints, casing first, in paint order.
fn styled_strokes(style: &crate::mappaint::Style) -> [Option<StyledStroke<'_>>; 2] {
    let casing = if style.casing_width > 0.0 {
        style.casing_color.map(|color| StyledStroke {
            width: (style.line_width.max(0.5) + 2.0 * style.casing_width).max(1.0),
            color: with_opacity(color, style.opacity),
            dashes: style.casing_dashes.as_deref(),
        })
    } else {
        None
    };
    let line = style.line_color.map(|color| StyledStroke {
        width: if style.line_width > 0.0 {
            style.line_width
        } else {
            1.0
        }
        .max(0.5),
        color: with_opacity(color, style.opacity),
        dashes: style.line_dashes.as_deref(),
    });
    [casing, line]
}

/// A dash pattern that actually paints dashes.
fn valid_dashes(dashes: Option<&[f32]>) -> Option<&[f32]> {
    dashes.filter(|pattern| pattern.len() >= 2 && pattern.iter().any(|part| *part > 0.0))
}

/// Vertex estimate of one styled line: a conservative over-estimate for a
/// dashed stroke (the old line-plus-dashes count) and the larger of the line
/// estimate and the exact mesh count for a solid one.
fn styled_line_cost(points: &[Pos2], style: &crate::mappaint::Style) -> usize {
    let mut cost: usize = 0;
    for stroke in styled_strokes(style).into_iter().flatten() {
        match valid_dashes(stroke.dashes) {
            Some(pattern) => {
                cost = cost
                    .saturating_add(budget::line_cost(points.len()))
                    .saturating_add(dash_cost(points, Some(pattern)));
            }
            None => {
                cost = cost.saturating_add(
                    budget::line_cost(points.len())
                        .max(crate::waymesh::stroke_cost(points, stroke.width, stroke.color)),
                );
            }
        }
    }
    if cost == 0 {
        // The untagged fallback line.
        budget::line_cost(points.len())
    } else {
        cost
    }
}

/// Draws a MapCSS line: casing first, then the main stroke, honouring dashes.
fn paint_styled_line(
    painter: &mut BudgetedPainter<'_, '_>,
    points: &[Pos2],
    style: &crate::mappaint::Style,
) {
    for stroke in styled_strokes(style).into_iter().flatten() {
        paint_dashed_or_line(
            painter,
            points,
            Stroke::new(stroke.width, stroke.color),
            stroke.dashes,
        );
    }
}

fn paint_dashed_or_line(
    painter: &mut BudgetedPainter<'_, '_>,
    points: &[Pos2],
    stroke: Stroke,
    dashes: Option<&[f32]>,
) {
    match valid_dashes(dashes) {
        Some(pattern) => {
            for pair in points.windows(2) {
                paint_dashed_segment(painter, pair[0], pair[1], stroke, pattern);
            }
        }
        None => {
            if points.len() >= 2 {
                if crate::waymesh::force_lines() || !painter.recording() {
                    // The live path (a drag preview or a frame that cannot be
                    // cached) keeps egui's line shapes: building a mesh there
                    // would repeat the tessellation work without a replay to
                    // reuse it.
                    painter.add(egui::Shape::line(points.to_vec(), stroke));
                } else if crate::waymesh::is_thick(stroke.width) {
                    // A thin stroke tessellates to the same three vertices a
                    // point as the mesh would hold, so only the thick miter
                    // path is worth caching.
                    let mut mesh = egui::Mesh::default();
                    crate::waymesh::append_thick_polyline(
                        &mut mesh,
                        points,
                        stroke.width,
                        stroke.color,
                    );
                    if !mesh.is_empty() {
                        painter.add(egui::Shape::mesh(mesh));
                    }
                } else {
                    painter.add(egui::Shape::line(points.to_vec(), stroke));
                }
            }
        }
    }
}

/// Whether a partial (edge-band) fill keeps the unfilled interior visible.
fn should_use_partial_fill(
    rings: &[(&[Pos2], bool)],
    extent: f32,
    threshold: f32,
) -> bool {
    if extent <= 0.0 || threshold <= 0.0 {
        return false;
    }
    let all: Vec<&[Pos2]> = rings.iter().map(|(ring, _)| *ring).collect();
    let area = crate::area::ring_area_slices(&all);
    if area <= 1.0 {
        return false;
    }
    let ratio = crate::area::ring_perimeter_slices(&all) * extent / area;
    ratio < threshold
}

fn use_partial_fill(rings: &[(&[Pos2], bool)], style: &crate::mappaint::Style, building: bool) -> bool {
    !building && should_use_partial_fill(rings, style.fill_extent, style.fill_extent_threshold)
}

/// The alpha factor of a polygon fill: the MapCSS fill and overall opacity
/// multiplied by the global Area fill opacity. Selection and draft overlays
/// keep full strength.
fn area_fill_alpha(style: &crate::mappaint::Style, global: f32, overlay: bool) -> f32 {
    let global = if overlay { 1.0 } else { global.clamp(0.0, 1.0) };
    style.fill_opacity * style.opacity * global
}

/// Draws an area fill, either the whole even-odd area or, when the MapCSS
/// `fill-extent` band is small enough, only a band along the edges.
fn paint_area_fill(
    painter: &mut BudgetedPainter<'_, '_>,
    rings: &[(&[Pos2], bool)],
    style: &crate::mappaint::Style,
    color: Color32,
    building: bool,
) {
    if use_partial_fill(rings, style, building) {
        let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
        for (ring, _) in rings {
            for point in *ring {
                min_y = min_y.min(point.y);
                max_y = max_y.max(point.y);
            }
        }
        // The band is thin, but its join wedges can span several pixels at a
        // sharp corner: keep the same ~200 scanline cap as the full fill.
        let step = ((max_y - min_y) / 200.0).clamp(crate::area::SCAN_STEP, 4.0);
        let mut mesh = egui::Mesh::default();
        crate::area::fill_band_mesh_clipped(&mut mesh, rings, style.fill_extent, color, step);
        if !mesh.is_empty() {
            painter.add(egui::Shape::mesh(mesh));
        }
        return;
    }
    // The common case is one closed way: skip building a second ring vector
    // and reuse the rasteriser's scanline buffers.
    if let [(ring, _)] = rings {
        let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
        for point in *ring {
            min_y = min_y.min(point.y);
            max_y = max_y.max(point.y);
        }
        let step = ((max_y - min_y) / 200.0).clamp(crate::area::SCAN_STEP, 4.0);
        let mesh = crate::area::ring_mesh_step(ring, color, step);
        if !mesh.is_empty() {
            painter.add(egui::Shape::mesh(mesh));
        }
        return;
    }
    let all: Vec<&[Pos2]> = rings.iter().map(|(ring, _)| *ring).collect();
    let (mut min_y, mut max_y) = (f32::INFINITY, f32::NEG_INFINITY);
    for ring in &all {
        for point in *ring {
            min_y = min_y.min(point.y);
            max_y = max_y.max(point.y);
        }
    }
    // Keep at most ~200 scanlines per filled area. Buildings keep the fine
    // step; a boundary covering the window coarsens instead of paying 0.5 px.
    let step = ((max_y - min_y) / 200.0).clamp(crate::area::SCAN_STEP, 4.0);
    let mesh = crate::area::filled_rings_mesh_step_slices(&all, color, step);
    if !mesh.is_empty() {
        painter.add(egui::Shape::mesh(mesh));
    }
}

/// Tile centres and directions along a polyline for `repeat-image`.
fn repeat_positions(points: &[Pos2], spacing: f32, phase: f32) -> Vec<(Pos2, Vec2)> {
    let spacing = spacing.max(1.0);
    let mut positions = Vec::new();
    let mut next = (spacing * (0.5 + phase)).rem_euclid(spacing);
    for pair in points.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let length = from.distance(to);
        if length <= f32::EPSILON {
            continue;
        }
        let direction = (to - from) / length;
        while next <= length {
            positions.push((from + direction * next, direction));
            next += spacing;
            if positions.len() >= 2000 {
                return positions;
            }
        }
        next -= length;
    }
    positions
}

/// Draws a MapCSS `repeat-image` along a way line.
fn paint_repeat_image(
    painter: &mut BudgetedPainter<'_, '_>,
    points: &[Pos2],
    style: &crate::mappaint::Style,
) {
    let Some(name) = &style.repeat_image else {
        return;
    };
    let Some(shape) = crate::svg::load(name) else {
        return;
    };
    let width = shape.natural_width.max(2.0);
    let height = shape.natural_height.max(2.0);
    let shift = match style.repeat_image_align {
        RepeatAlign::Top => -height * 0.5,
        RepeatAlign::Bottom => height * 0.5,
        RepeatAlign::Center => 0.0,
    };
    for (pos, direction) in repeat_positions(points, width, style.repeat_image_offset) {
        let normal = Vec2::new(-direction.y, direction.x);
        if !painter.svg(
            name,
            shape.clone(),
            pos + normal * shift,
            width,
            height,
            style.opacity * painter.fill_opacity(),
        ) {
            return;
        }
    }
}

/// Paints one way: its area fill, its MapCSS line, a repeat-image pattern and
/// the direction arrows. Shared by the staged scene and the selected overlay.
fn paint_way(
    paint: &mut BudgetedPainter<'_, '_>,
    way: &PaintedWay,
    points: &[Pos2],
    stats: &mut PaintStats,
) {
    stats.ways_drawn += 1;
    stats.way_points += points.len();
    paint.set_layer(Layer::WayFill);
    if way.closed
        && let Some(fill) = way.style.fill_color
    {
        let colour = with_opacity(
            fill,
            area_fill_alpha(&way.style, paint.area_fill_opacity, paint.overlay),
        );
        paint_area_fill(paint, &[(points, true)], &way.style, colour, way.building);
    }
    paint.set_layer(Layer::WayLine);
    if is_unstyled(&way.style) {
        // No MapCSS rule matched this way (an untagged line): keep it visible
        // against the black background.
        paint_dashed_or_line(
            paint,
            points,
            Stroke::new(1.0, UNTAGGED_WAY_COLOR),
            None,
        );
    } else {
        paint_styled_line(paint, points, &way.style);
    }
    paint_repeat_image(paint, points, &way.style);
    if way.oneway != 0 {
        paint_oneway_arrows(paint, points, way.oneway < 0);
    }
}

fn paint_dashed_segment(
    painter: &mut BudgetedPainter<'_, '_>,
    from: Pos2,
    to: Pos2,
    stroke: Stroke,
    pattern: &[f32],
) {
    let length = from.distance(to);
    if length <= f32::EPSILON {
        return;
    }
    let mut covered = 0.0;
    let mut index = 0;
    let mut on = true;
    while covered < length {
        let step = pattern[index % pattern.len()].max(0.01);
        let end = (covered + step).min(length);
        if on {
            let start_pos = from.lerp(to, covered / length);
            let end_pos = from.lerp(to, end / length);
            painter.add(egui::Shape::line(vec![start_pos, end_pos], stroke));
        }
        covered = end;
        index += 1;
        on = !on;
    }
}

/// Below this z-level node dots are hidden: at that scale a node cannot be
/// touched individually anyway.
pub const NODE_DOT_HIDDEN_ZOOM: f64 = 16.0;
/// At and above this z-level node dots use the zoom-17 size; the size does not
/// grow further when zooming in.
pub const NODE_DOT_FULL_ZOOM: f64 = 17.0;
/// Half the width of a node dot below the full zoom: 2 px wide. A 1 px dot
/// antialiases to one dim pixel on the black background and is not reliably
/// visible, so the medium level keeps a readable 2 px dot.
pub const NODE_DOT_MEDIUM_RADIUS: f32 = 1.0;

/// Radius of a node dot at `zoom_level` (a slippy-map z-level), or `None` when
/// dots are hidden. The result is monotonic in the zoom: hidden up to z15, then
/// a 2 px dot up to z16.9, then the style's normal radius from z17 on.
pub fn node_dot_radius(zoom_level: f64, normal: f32) -> Option<f32> {
    if !zoom_level.is_finite() || zoom_level < NODE_DOT_HIDDEN_ZOOM {
        return None;
    }
    if zoom_level < NODE_DOT_FULL_ZOOM {
        Some(NODE_DOT_MEDIUM_RADIUS.min(normal))
    } else {
        Some(normal.max(NODE_DOT_MEDIUM_RADIUS))
    }
}

/// Outer logical size of a node square at `zoom_level`: `None` below z16,
/// the 2 px medium marker at z16, then 5x5 px (or 7x7 px when the node is a
/// member of more than one way) from z17 on. The size never grows further
/// when zooming past z17.
pub fn node_marker_size(zoom_level: f64, connection: bool) -> Option<f32> {
    if !zoom_level.is_finite() || zoom_level < NODE_DOT_HIDDEN_ZOOM {
        return None;
    }
    if zoom_level < NODE_DOT_FULL_ZOOM {
        return Some(2.0 * NODE_DOT_MEDIUM_RADIUS);
    }
    Some(if connection {
        NODE_CONNECTION_MARKER_SIZE
    } else {
        NODE_MARKER_SIZE
    })
}

/// The parts of `rect` outside `extent`, as top, bottom, left and right bands
/// (empty bands are zero-sized). Used to hatch the area outside a layer's
/// downloaded extent without covering the data inside it.
#[cfg(test)]
pub fn outside_bands(rect: Rect, extent: Rect) -> [Rect; 4] {
    let inner = rect.intersect(extent);
    if !(inner.width() > 0.0 && inner.height() > 0.0) {
        return [rect, Rect::NOTHING, Rect::NOTHING, Rect::NOTHING];
    }
    let top = Rect::from_min_max(rect.min, pos2(rect.max.x, inner.min.y));
    let bottom = Rect::from_min_max(pos2(rect.min.x, inner.max.y), rect.max);
    let left = Rect::from_min_max(
        pos2(rect.min.x, inner.min.y),
        pos2(inner.min.x, inner.max.y),
    );
    let right = Rect::from_min_max(
        pos2(inner.max.x, inner.min.y),
        pos2(rect.max.x, inner.max.y),
    );
    [top, bottom, left, right]
}

/// The parts of `rect` outside the union of `areas`, as disjoint rectangles.
///
/// The canvas is split into vertical strips at every area edge; inside one
/// strip the covered y intervals are merged and the gaps become bands. Two
/// disjoint or overlapping download areas therefore leave exactly their union
/// unhatched, including the gap between disjoint ones.
pub fn outside_union_bands(rect: Rect, areas: &[Rect]) -> Vec<Rect> {
    let areas: Vec<Rect> = areas
        .iter()
        .map(|area| rect.intersect(*area))
        .filter(|area| area.width() > 0.0 && area.height() > 0.0)
        .collect();
    if areas.is_empty() {
        return vec![rect];
    }
    let mut xs = vec![rect.min.x, rect.max.x];
    for area in &areas {
        xs.push(area.min.x);
        xs.push(area.max.x);
    }
    xs.sort_by(f32::total_cmp);
    xs.dedup();
    let mut bands = Vec::new();
    for pair in xs.windows(2) {
        let (left, right) = (pair[0], pair[1]);
        if !(right > left) {
            continue;
        }
        let mut intervals: Vec<(f32, f32)> = areas
            .iter()
            .filter(|area| area.min.x <= left && area.max.x >= right)
            .map(|area| {
                (
                    area.min.y.max(rect.min.y),
                    area.max.y.min(rect.max.y),
                )
            })
            .filter(|(top, bottom)| bottom > top)
            .collect();
        intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut y = rect.min.y;
        for (top, bottom) in intervals {
            if top > y {
                bands.push(Rect::from_min_max(pos2(left, y), pos2(right, top)));
            }
            y = y.max(bottom);
        }
        if y < rect.max.y {
            bands.push(Rect::from_min_max(pos2(left, y), pos2(right, rect.max.y)));
        }
    }
    bands
}

/// Draws 45-degree hatch lines inside `band` (clipped to it).
pub fn paint_hatch(painter: &Painter, band: Rect, spacing: f32, stroke: Stroke) {
    if !(band.width() > 0.0 && band.height() > 0.0) {
        return;
    }
    let painter = painter.with_clip_rect(band);
    let height = band.height();
    let spacing = spacing.max(2.0);
    let mut x = band.left() - height;
    while x < band.right() {
        painter.line_segment(
            [pos2(x, band.bottom()), pos2(x + height, band.top())],
            stroke,
        );
        x += spacing;
    }
}

/// Draws a label with an optional halo made of offset copies of the text.
#[allow(clippy::too_many_arguments)]
fn paint_label(
    painter: &mut BudgetedPainter<'_, '_>,
    anchor: Pos2,
    text: &str,
    size: f32,
    color: Color32,
    halo: Option<Color32>,
    halo_radius: f32,
    align: Align2,
    offset: Vec2,
) {
    let font = FontId::proportional(size.clamp(6.0, 40.0));
    let pos = anchor + offset;
    // CJK labels have no spaces, so a long name is split at character-level
    // break opportunities (kinsoku-aware) instead of running off the map.
    let lines = wrap_cjk_label(text, size);
    let line_height = size * 1.2;
    let middle = (lines.len().saturating_sub(1)) as f32 / 2.0;
    for (index, line) in lines.iter().enumerate() {
        let line_pos = pos + Vec2::new(0.0, (index as f32 - middle) * line_height);
        if let Some(halo) = halo
            && halo_radius > 0.0
        {
            let radius = halo_radius.clamp(0.5, 4.0);
            for (dx, dy) in [
                (-radius, 0.0),
                (radius, 0.0),
                (0.0, -radius),
                (0.0, radius),
                (-radius, -radius),
                (radius, -radius),
                (-radius, radius),
                (radius, radius),
            ] {
                painter.text(
                    line_pos + Vec2::new(dx, dy),
                    align,
                    line.clone(),
                    font.clone(),
                    with_opacity(halo, 0.9),
                );
            }
        }
        painter.text(line_pos, align, line.clone(), font.clone(), color);
    }
}

/// Splits a long CJK label into lines of at most about `max_chars`
/// characters, only at [`crate::ui::cjk`] break opportunities; a Latin or
/// short label is returned whole.
fn wrap_cjk_label(text: &str, size: f32) -> Vec<String> {
    if !crate::ui::cjk::contains_cjk(text) {
        return vec![text.to_owned()];
    }
    let max_chars = (160.0 / size.max(1.0)).round().clamp(4.0, 18.0) as usize;
    if text.chars().count() <= max_chars {
        return vec![text.to_owned()];
    }
    let mut lines = Vec::new();
    let mut start = 0;
    let mut last_break = None;
    let mut prev: Option<char> = None;
    let mut count = 0;
    for (index, c) in text.char_indices() {
        if let Some(previous) = prev
            && crate::ui::cjk::can_break_between(previous, c)
        {
            last_break = Some(index);
        }
        prev = Some(c);
        count += 1;
        if count > max_chars {
            let split = last_break.filter(|at| *at > start).unwrap_or(index);
            let line = text[start..split].trim();
            if !line.is_empty() {
                lines.push(line.to_owned());
            }
            start = split;
            count = text[start..index].chars().count() + 1;
            last_break = None;
        }
    }
    let tail = text[start..].trim();
    if !tail.is_empty() || lines.is_empty() {
        lines.push(tail.to_owned());
    }
    // A forced split can still leave a closing mark at a line start or an
    // opening mark at a line end; glue those lines back together.
    let mut merged: Vec<String> = Vec::new();
    for line in lines {
        if let Some(previous) = merged.last_mut() {
            let starts_bad = line
                .chars()
                .next()
                .is_some_and(|c| !crate::ui::cjk::may_start_line(c));
            let ends_bad = previous
                .chars()
                .next_back()
                .is_some_and(|c| !crate::ui::cjk::may_end_line(c));
            if starts_bad || ends_bad {
                previous.push_str(&line);
                continue;
            }
        }
        merged.push(line);
    }
    merged
}

/// Parent (referrer) summaries for a primitive, used by `>`/`<` paint
/// selectors. Members keep their role and position for `[role]` and index
/// conditions.
fn parent_links<'a>(
    data: &'a DataSet,
    cache: &MapCache,
    kind: PrimKind,
    id: i64,
    depth: usize,
) -> Vec<LinkNeighbor<'a>> {
    let mut links = Vec::new();
    if kind == PrimKind::Node {
        for way_id in cache.ways_using_node(id) {
            let Some(way) = data.way(*way_id) else {
                continue;
            };
            if way.deleted {
                continue;
            }
            if let Some(index) = way.nodes.iter().position(|node| *node == id) {
                links.push(nested_neighbor(
                    data,
                    cache,
                    PrimKind::Way,
                    *way_id,
                    &way.tags,
                    "",
                    index,
                    way.nodes.len(),
                    depth,
                ));
            }
        }
    }
    for relation_id in cache.relations_using(kind, id) {
        let Some(relation) = data.relation(*relation_id) else {
            continue;
        };
        if relation.deleted {
            continue;
        }
        let member_kind = match kind {
            PrimKind::Node => "node",
            PrimKind::Way => "way",
            PrimKind::Relation => "relation",
        };
        if let Some((index, member)) = relation
            .members
            .iter()
            .enumerate()
            .find(|(_, member)| member.kind == member_kind && member.id == id)
        {
            links.push(nested_neighbor(
                data,
                cache,
                PrimKind::Relation,
                *relation_id,
                &relation.tags,
                &member.role,
                index,
                relation.members.len(),
                depth,
            ));
        }
    }
    links
}

/// Child (member) summaries for a way or relation.
fn child_links<'a>(
    data: &'a DataSet,
    cache: &MapCache,
    kind: PrimKind,
    id: i64,
    depth: usize,
) -> Vec<LinkNeighbor<'a>> {
    let mut links = Vec::new();
    match kind {
        PrimKind::Way => {
            let Some(way) = data.way(id) else {
                return links;
            };
            for (index, node_id) in way.nodes.iter().enumerate() {
                if let Some(node) = data.node(*node_id)
                    && !node.deleted
                {
                    links.push(nested_neighbor(
                        data,
                        cache,
                        PrimKind::Node,
                        *node_id,
                        &node.tags,
                        "",
                        index,
                        way.nodes.len(),
                        depth,
                    ));
                }
            }
        }
        PrimKind::Relation => {
            let Some(relation) = data.relation(id) else {
                return links;
            };
            for (index, member) in relation.members.iter().enumerate() {
                let (kind, tags) = match member.kind.as_str() {
                    "node" => data.node(member.id).map(|node| (PrimKind::Node, Some(&node.tags))),
                    "way" => data.way(member.id).map(|way| (PrimKind::Way, Some(&way.tags))),
                    "relation" => data
                        .relation(member.id)
                        .map(|relation| (PrimKind::Relation, Some(&relation.tags))),
                    _ => None,
                }
                .unwrap_or((PrimKind::Node, None));
                let Some(tags) = tags else {
                    continue;
                };
                links.push(nested_neighbor(
                    data,
                    cache,
                    kind,
                    member.id,
                    tags,
                    &member.role,
                    index,
                    relation.members.len(),
                    depth,
                ));
            }
        }
        PrimKind::Node => {}
    }
    links
}

/// One neighbour with its own parents/children filled when a nested `>`/`<`
/// chain needs another level. The recursion stops at `depth`, so a cyclic
/// relation cannot loop forever.
#[allow(clippy::too_many_arguments)]
fn nested_neighbor<'a>(
    data: &'a DataSet,
    cache: &MapCache,
    kind: PrimKind,
    id: i64,
    tags: &'a Tags,
    role: &'a str,
    index: usize,
    count: usize,
    depth: usize,
) -> LinkNeighbor<'a> {
    let mut neighbor = LinkNeighbor {
        kind,
        tags,
        role,
        index,
        count,
        parents: Vec::new(),
        children: Vec::new(),
    };
    if depth > 1 {
        neighbor.parents = parent_links(data, cache, kind, id, depth - 1);
        neighbor.children = child_links(data, cache, kind, id, depth - 1);
    }
    neighbor
}

/// Snaps an outline square to the physical pixel grid and returns the bar
/// width that is exactly one logical pixel (rounded to whole physical pixels
/// at fractional scales, so at 2x it is two crisp physical pixels).
fn crisp_outline(rect: Rect, stroke_width: f32, pixels_per_point: f32) -> (Rect, f32) {
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    if !rect.is_finite() || rect.width().min(rect.height()) <= 0.0 {
        return (rect, 0.0);
    }
    let rect = rect.round_to_pixels(ppp);
    let max_width = rect.width().min(rect.height()) / 2.0;
    let physical = (stroke_width.max(0.5) * ppp).round().max(1.0);
    (rect, (physical / ppp).min(max_width))
}

/// Draws a one-pixel-style rectangular outline inside `rect` as four filled
/// bars. Keeping the strokes inside the square gives the node markers exact
/// 5x5 / 7x7 logical pixel outer sizes independent of anti-aliasing, and
/// snapping the edges to the physical pixel grid keeps the 1 px bars crisp
/// instead of smearing them over two pixels.
fn paint_rect_outline(
    painter: &mut BudgetedPainter<'_, '_>,
    rect: Rect,
    stroke: Color32,
    opacity: f32,
    stroke_width: f32,
) {
    let color = with_opacity(stroke, opacity);
    let (rect, width) = crisp_outline(rect, stroke_width, painter.ctx.pixels_per_point());
    if width <= 0.0 {
        return;
    }
    let top = Rect::from_min_max(rect.min, pos2(rect.max.x, rect.min.y + width));
    let bottom = Rect::from_min_max(pos2(rect.min.x, rect.max.y - width), rect.max);
    let left = Rect::from_min_max(
        pos2(rect.min.x, rect.min.y + width),
        pos2(rect.min.x + width, rect.max.y - width),
    );
    let right = Rect::from_min_max(
        pos2(rect.max.x - width, rect.min.y + width),
        pos2(rect.max.x, rect.max.y - width),
    );
    for bar in [top, bottom, left, right] {
        if bar.width() > 0.0 && bar.height() > 0.0 {
            painter.rect_filled(bar, 0.0, color);
        }
    }
}

/// Draws the JOSM-style square marker of a node at z17 and above: an unfilled
/// 5x5 outline by default, cyan-filled when the style tags it, red-filled
/// when selected, and 7x7 for nodes whose square is a way connection.
fn paint_node_square(
    painter: &mut BudgetedPainter<'_, '_>,
    pos: Pos2,
    style: &crate::mappaint::Style,
    zoom: f64,
    selected: bool,
    connection: bool,
) {
    let Some(size) = node_marker_size(zoom, connection) else {
        return;
    };
    let rect = Rect::from_center_size(pos, Vec2::splat(size));
    let fill = if selected {
        Some(NODE_SELECTED_FILL)
    } else {
        style.symbol_fill
    };
    let stroke = if selected {
        // JOSM's node_selected style fills and strokes the selected square
        // red: the shape keeps its normal 5x5 / 7x7 outer size.
        Some(NODE_SELECTED_FILL)
    } else {
        style.symbol_stroke
    };
    if fill.is_none() && stroke.is_none() {
        paint_rect_outline(painter, rect, NODE_STROKE_COLOR, style.opacity, 1.0);
        return;
    }
    if let Some(fill) = fill {
        painter.rect_filled(rect, 0.0, with_opacity(fill, style.opacity));
    }
    if let Some(stroke) = stroke {
        // The square marker is fixed-size chrome around one node: its border
        // is always exactly one logical pixel, whatever the style's generic
        // symbol stroke width says, so dense node clusters stay readable.
        paint_rect_outline(painter, rect, stroke, style.opacity, 1.0);
    }
}

/// Draws one node from an already resolved style. `labels` is the budget
/// plan's label switch.
fn paint_styled_node_with_style(
    painter: &mut BudgetedPainter<'_, '_>,
    pos: Pos2,
    tags: &rosm_core::model::Tags,
    style: &crate::mappaint::Style,
    zoom: f64,
    labels: bool,
    selected: bool,
    connection: bool,
) {
    if !style.has_paint() {
        if let Some(radius) = node_dot_radius(zoom, NODE_DOT_RADIUS) {
            let color = if selected { NODE_SELECTED_FILL } else { NODE_COLOR };
            painter.circle_filled(pos, radius, color);
        }
    } else if zoom < NODE_DOT_FULL_ZOOM {
        // Below z17 every node is just a dot, tagged or not: icons and
        // symbols wait until the full zoom. Text is cheaper and is what makes
        // a POI cluster readable, so it is painted from z16 on.
        if let Some(radius) = node_dot_radius(zoom, NODE_DOT_RADIUS) {
            let color = if selected { NODE_SELECTED_FILL } else { NODE_COLOR };
            painter.circle_filled(pos, radius, color);
        }
    } else if let Some(icon) = &style.icon {
        paint_icon_marker(painter, pos, icon, style.icon_opacity * style.opacity);
    } else if style.symbol_shape == SymbolShape::Square && style.symbol_size > 0.0 {
        paint_node_square(painter, pos, style, zoom, selected, connection);
    } else if style.symbol_shape != SymbolShape::None
        && style.symbol_size > 0.0
        && let Some(size) = node_dot_radius(zoom, style.symbol_size.clamp(1.0, 20.0))
    {
        let fill = with_opacity(style.symbol_fill.unwrap_or(NODE_COLOR), style.opacity);
        match style.symbol_shape {
            SymbolShape::Square => {}
            SymbolShape::Circle => {
                if let Some(stroke) = style.symbol_stroke {
                    painter.circle_filled(
                        pos,
                        size + style.symbol_stroke_width.max(0.5),
                        with_opacity(stroke, style.opacity),
                    );
                }
                painter.circle_filled(pos, size, fill);
            }
            SymbolShape::None => {}
        }
    }
    if labels
        && zoom >= NODE_DOT_HIDDEN_ZOOM
        && let Some(label) = style.label(tags)
    {
        let color = style.text_color.unwrap_or(Color32::WHITE);
        painter.set_layer(Layer::NodeLabel);
        paint_label(
            painter,
            pos,
            &label,
            style.font_size,
            with_opacity(color, style.opacity),
            style.halo_color,
            style.halo_radius,
            Align2::LEFT_CENTER,
            Vec2::new(6.0 + style.text_offset.0, -style.text_offset.1),
        );
    }
}

/// Most labelled nodes a frame gathers when the node LOD hides the dots.
/// Text is cheap next to a full icon, but a country-size view must stay
/// bounded.
const MAX_LABEL_NODES: usize = 2_500;

/// Ranks a node's tags for label gathering: `0` for a proper name, `1` for
/// the secondary tags the default style falls back to, `None` when the node
/// cannot produce a label. It is a cheap pre-filter so a dense view styles
/// only the few thousand nodes that can actually carry text.
fn label_rank(tags: &Tags) -> Option<u8> {
    if tags.get("name").is_some()
        || tags.get("int_name").is_some()
        || tags.get("loc_name").is_some()
        || tags.get("brand").is_some()
        || tags.get("operator").is_some()
    {
        Some(0)
    } else if tags.get("ref").is_some() || tags.get("addr:housenumber").is_some() {
        Some(1)
    } else {
        None
    }
}

/// Collects the text labels of nodes the node LOD would otherwise hide.
///
/// The node level of detail exists to keep tens of thousands of dots cheap,
/// but it used to take every POI name with it: at a city-wide zoom the whole
/// node layer vanished, labels included. Only nodes with a label-worthy tag
/// are styled here, ranked so names come before bare refs, and the result is
/// capped; the caller paints just their text.
#[allow(clippy::too_many_arguments)]
fn gather_label_nodes(
    cache: &MapCache,
    style: &MapStyle,
    data: &DataSet,
    rect: Rect,
    center: (f64, f64),
    zoom: f64,
    revision: u64,
    hidden: &HashSet<PrimitiveRef>,
    selection: &Selection,
    relation_members: &HashSet<PrimitiveRef>,
    preview: Option<&MovePreview>,
) -> Vec<PaintedNode> {
    let world = WorldBounds {
        min_x: center.0 - rect.width() as f64 / 2.0 / zoom,
        max_x: center.0 + rect.width() as f64 / 2.0 / zoom,
        // y grows south in the projected plane.
        min_y: center.1 - rect.height() as f64 / 2.0 / zoom,
        max_y: center.1 + rect.height() as f64 / 2.0 / zoom,
    };
    let mut candidates = Vec::new();
    cache.query_nodes(&world, &mut candidates);
    let mut ranked: Vec<(u8, i64, Pos2)> = Vec::new();
    for index in candidates {
        let node = cache.node(index);
        if hidden.contains(&PrimitiveRef::Node(node.id))
            || selection.contains(PrimitiveRef::Node(node.id))
            || relation_members.contains(&PrimitiveRef::Node(node.id))
        {
            continue;
        }
        let Some(rank) = data.node(node.id).and_then(|node| label_rank(&node.tags)) else {
            continue;
        };
        let mut pos = rect.center()
            + Vec2::new(
                ((node.x - center.0) * zoom) as f32,
                (-(node.y - center.1) * zoom) as f32,
            );
        if let Some(preview) = preview {
            pos += preview.offset(node.id);
        }
        if rect.contains(pos) {
            ranked.push((rank, node.id, pos));
        }
    }
    ranked.sort_unstable_by_key(|(rank, id, _)| (*rank, *id));
    ranked.truncate(MAX_LABEL_NODES);
    let depth = style.link_depth().clamp(1, 4);
    let needs_parents = style.needs_parent_links(PrimKind::Node);
    let needs_children = style.needs_child_links(PrimKind::Node);
    let mut labelled = Vec::with_capacity(ranked.len());
    for (_, id, pos) in ranked {
        let Some(tags) = data.node(id).map(|node| &node.tags) else {
            continue;
        };
        let node_style = if let Some(cached) = style.cached_style(PrimKind::Node, id, zoom, revision)
        {
            cached
        } else {
            let parents = if needs_parents {
                parent_links(data, cache, PrimKind::Node, id, depth)
            } else {
                Vec::new()
            };
            let children = if needs_children {
                child_links(data, cache, PrimKind::Node, id, depth)
            } else {
                Vec::new()
            };
            style.style_for(
                PrimKind::Node,
                id,
                tags,
                Geometry {
                    closed: false,
                    area_style: false,
                    selected: false,
                    connection: cache.ways_using_node(id).len() > 1,
                },
                zoom,
                revision,
                Links {
                    parents: &parents,
                    children: &children,
                },
            )
        };
        if let Some(label) = node_style.label(tags) {
            labelled.push(PaintedNode {
                id,
                pos,
                style: node_style,
                label: Some(label),
                cost: 0,
                connection: false,
            });
        }
    }
    labelled
}

/// Draws a MapCSS `icon-image`, rasterising the bundled SVG when it can be
/// parsed and falling back to a category marker otherwise.
fn paint_icon_marker(
    painter: &mut BudgetedPainter<'_, '_>,
    pos: Pos2,
    icon: &str,
    opacity: f32,
) {
    if let Some(shape) = crate::svg::load(icon) {
        painter.svg(icon, shape, pos, 16.0, 16.0, opacity);
        return;
    }
    let color = icon_color(icon);
    let outer = Rect::from_center_size(pos, Vec2::splat(14.0));
    painter.rect_filled(outer, 3.0, with_opacity(Color32::from_black_alpha(170), opacity));
    let inner = Rect::from_center_size(pos, Vec2::splat(11.0));
    painter.rect_filled(inner, 2.0, with_opacity(color, opacity));
    painter.circle_filled(pos, 3.0, with_opacity(Color32::WHITE, opacity * 0.85));
}

fn icon_color(icon: &str) -> Color32 {
    let icon = icon.to_ascii_lowercase();
    if icon.contains("deprecated") || icon.contains("no_icon") {
        Color32::from_rgb(150, 150, 150)
    } else if icon.contains("restriction") || icon.contains("no_") || icon.contains("only_") {
        Color32::from_rgb(220, 80, 70)
    } else if icon.contains("crossing") {
        Color32::from_rgb(80, 150, 230)
    } else if icon.contains("rail") || icon.contains("transport") {
        Color32::from_rgb(120, 120, 170)
    } else if icon.contains("water") || icon.contains("natural") {
        Color32::from_rgb(80, 160, 210)
    } else if icon.contains("food") || icon.contains("shop") || icon.contains("tourism") {
        Color32::from_rgb(230, 160, 70)
    } else {
        Color32::from_rgb(110, 200, 140)
    }
}

/// Viewport state: where the map looks and how far in.
#[derive(Clone, Debug)]
pub struct MapView {
    pub center_lat: f64,
    pub center_lon: f64,
    /// Pixels per degree in the projected plane.
    pub zoom: f64,
    pub show_nodes: bool,
    pub show_ways: bool,
    /// Hatch the area outside a layer's downloaded extent (View → Downloaded
    /// data boundaries).
    pub show_downloaded_boundaries: bool,
    /// The projection used by the viewport and the projected geometry cache.
    pub projection: Projection,
    /// Map canvas background override (Display → colours).
    pub background: Color32,
    /// Selection highlight override (Display → colours).
    pub selection_color: Color32,
    /// Audio play-head colour (Preferences → Audio).
    pub playhead_color: Color32,
    /// The active MapCSS map paint style.
    pub style: MapStyle,
    /// Alpha multiplier for polygon fills only (View → Style → Area fill
    /// opacity): casings, outlines, labels, nodes and selection overlays keep
    /// their full strength. Default 0.6 so imagery shows through.
    pub area_fill_opacity: f32,
    /// Filter-dialog primitives removed from the map.
    pub hidden: HashSet<PrimitiveRef>,
    /// Filter-dialog primitives drawn greyed out and unpickable.
    pub disabled: HashSet<PrimitiveRef>,
    /// Projected geometry and spatial index, rebuilt when the document changes.
    cache: RefCell<MapCache>,
    stats: Cell<PaintStats>,
    /// Recorded shapes of the last full-detail paint, replayed while panning
    /// inside its pre-rendered margin.
    shape_cache: RefCell<ShapeCache>,
    /// Vertex allowance for one painted frame; the paint path degrades
    /// instead of handing egui more than this.
    vertex_budget: Cell<usize>,
    /// A primitive highlighted on top of the selection (the hovered relation
    /// editor row). Set by the UI before painting.
    hover_highlight: Cell<Option<PrimitiveRef>>,
    /// The adaptive level the frame paints at. It can only remove work; the
    /// vertex budget stays the hard cap.
    adaptive_level: Cell<crate::adaptive::Level>,
    /// Baked textures for the map's SVG icons, so an icon instance costs one
    /// quad instead of its full vector geometry.
    icon_textures: IconTextures,
}

impl Default for MapView {
    fn default() -> Self {
        Self {
            center_lat: 0.0,
            center_lon: 0.0,
            zoom: 200.0,
            show_nodes: true,
            show_ways: true,
            show_downloaded_boundaries: true,
            projection: Projection::Mercator,
            background: MAP_BACKGROUND,
            selection_color: SELECTION_COLOR,
            playhead_color: PLAYHEAD_COLOR,
            style: MapStyle::default(),
            area_fill_opacity: 0.6,
            hidden: HashSet::new(),
            disabled: HashSet::new(),
            cache: RefCell::new(MapCache::default()),
            stats: Cell::new(PaintStats::default()),
            shape_cache: RefCell::new(ShapeCache::default()),
            vertex_budget: Cell::new(FRAME_VERTEX_BUDGET),
            hover_highlight: Cell::new(None),
            adaptive_level: Cell::new(crate::adaptive::Level::Full),
            icon_textures: IconTextures::default(),
        }
    }
}

impl MapView {
    pub const MIN_ZOOM: f64 = 1e-3;
    pub const MAX_ZOOM: f64 = 1e9;

    /// Replaces the frame's vertex allowance (the `--bench-vertices` budget;
    /// the default is [`FRAME_VERTEX_BUDGET`]).
    pub fn set_vertex_budget(&self, limit: usize) {
        self.vertex_budget.set(limit);
    }

    /// Drops the cached projected geometry after the document changed.
    pub fn invalidate(&self) {
        self.cache.borrow_mut().reset(0);
        self.shape_cache.borrow_mut().invalidate();
    }

    /// How many times the pan shape cache has been rebuilt (diagnostics).
    pub fn shape_cache_builds(&self) -> u64 {
        self.shape_cache.borrow().builds
    }

    /// How many times a frame replayed the pan shape cache (diagnostics).
    pub fn shape_cache_hits(&self) -> u64 {
        self.shape_cache.borrow().hits
    }

    /// Sets the primitive highlighted like a selected one for the next paint
    /// (the hovered relation editor row), or clears it.
    pub fn set_hover_highlight(&self, primitive: Option<PrimitiveRef>) {
        self.hover_highlight.set(primitive);
    }

    /// The adaptive detail level this view paints at.
    pub fn adaptive_level(&self) -> crate::adaptive::Level {
        self.adaptive_level.get()
    }

    /// Sets the adaptive level for the next paint. It is part of the pan-cache
    /// key, so a change rebuilds the recorded scene exactly once.
    pub fn set_adaptive_level(&self, level: crate::adaptive::Level) {
        self.adaptive_level.set(level);
    }

    /// The primitive currently highlighted on hover.
    #[cfg(test)]
    pub fn hover_highlight(&self) -> Option<PrimitiveRef> {
        self.hover_highlight.get()
    }

    /// Switches the viewport projection, rebuilding the projected geometry on
    /// the next frame. The centre stays the same geographic point.
    pub fn set_projection(&mut self, projection: Projection) {
        if self.projection != projection {
            self.projection = projection;
            self.invalidate();
        }
    }

    /// Applies the Filter dialog's hide/disable sets.
    pub fn set_filter_marks(&mut self, hidden: HashSet<PrimitiveRef>, disabled: HashSet<PrimitiveRef>) {
        self.hidden = hidden;
        self.disabled = disabled;
    }

    /// Hidden or disabled primitives are not pickable.
    fn filtered_out(&self, primitive: PrimitiveRef) -> bool {
        self.hidden.contains(&primitive) || self.disabled.contains(&primitive)
    }

    /// Keeps the geometry cache in step with the editor revision.
    pub fn sync_revision(&self, revision: u64) {
        self.cache.borrow_mut().set_revision(revision);
    }

    /// Screen position of a geographic point inside `rect`.
    pub fn screen_pos(&self, rect: Rect, lat: f64, lon: f64) -> Pos2 {
        let (x, y) = self.projection.project(lat, lon);
        self.screen_from_world(rect, self.center_projection(), x, y)
    }

    /// Screen position of a point already in the viewport's projected plane.
    pub fn screen_pos_projected(&self, rect: Rect, x: f64, y: f64) -> Pos2 {
        self.screen_from_world(rect, self.center_projection(), x, y)
    }

    /// Converts an imagery offset in metres (east/north) into a screen delta
    /// for this viewport. The offset is stored in metres so it survives a
    /// projection or zoom change, and converted where the tiles are placed.
    pub fn imagery_offset_screen(&self, east: f64, north: f64) -> Vec2 {
        let (dx, dy) = self.metres_to_projection(east, north);
        Vec2::new((dx * self.zoom) as f32, (-dy * self.zoom) as f32)
    }

    /// The inverse of [`Self::imagery_offset_screen`]: a screen drag in metres
    /// east/north, used when the user drags the imagery into place.
    pub fn imagery_offset_metres(&self, delta: Vec2) -> (f64, f64) {
        let dx = f64::from(delta.x) / self.zoom;
        let dy = -f64::from(delta.y) / self.zoom;
        self.projection_to_metres(dx, dy)
    }

    /// Converts east/north metres to the viewport's projected units.
    fn metres_to_projection(&self, east: f64, north: f64) -> (f64, f64) {
        match self.projection {
            Projection::Mercator => (
                east / METRES_PER_DEGREE,
                north / METRES_PER_DEGREE,
            ),
            Projection::Wgs84 => {
                let cos_lat = self.center_lat.to_radians().cos().abs().max(1e-6);
                (
                    east / (METRES_PER_DEGREE * cos_lat),
                    north / MERIDIAN_METRES_PER_DEGREE,
                )
            }
        }
    }

    /// Converts projected units back to east/north metres.
    fn projection_to_metres(&self, dx: f64, dy: f64) -> (f64, f64) {
        match self.projection {
            Projection::Mercator => (
                dx * METRES_PER_DEGREE,
                dy * METRES_PER_DEGREE,
            ),
            Projection::Wgs84 => {
                let cos_lat = self.center_lat.to_radians().cos().abs().max(1e-6);
                (
                    dx * METRES_PER_DEGREE * cos_lat,
                    dy * MERIDIAN_METRES_PER_DEGREE,
                )
            }
        }
    }

    fn center_projection(&self) -> (f64, f64) {
        self.projection.project(self.center_lat, self.center_lon)
    }

    /// Screen position of a projected point; the centre projection is hoisted
    /// out so a frame projects the view centre once, not once per primitive.
    fn screen_from_world(&self, rect: Rect, center: (f64, f64), x: f64, y: f64) -> Pos2 {
        let (cx, cy) = center;
        rect.center()
            + Vec2::new(((x - cx) * self.zoom) as f32, (-(y - cy) * self.zoom) as f32)
    }

    /// The projected region covered by `rect`.
    fn world_bounds_at(&self, rect: Rect, center: (f64, f64)) -> WorldBounds {
        let half_w = rect.width() as f64 / 2.0 / self.zoom;
        let half_h = rect.height() as f64 / 2.0 / self.zoom;
        WorldBounds {
            min_x: center.0 - half_w,
            min_y: center.1 - half_h,
            max_x: center.0 + half_w,
            max_y: center.1 + half_h,
        }
    }

    /// The projected region within `radius` screen points of `pos`.
    fn world_around(&self, rect: Rect, pos: Pos2, radius: f32) -> WorldBounds {
        let (cx, cy) = self.center_projection();
        let x = cx + (pos.x - rect.center().x) as f64 / self.zoom;
        let y = cy - (pos.y - rect.center().y) as f64 / self.zoom;
        let radius = radius as f64 / self.zoom;
        WorldBounds {
            min_x: x - radius,
            min_y: y - radius,
            max_x: x + radius,
            max_y: y + radius,
        }
    }

    /// Geographic position under a screen point.
    pub fn lat_lon_at(&self, rect: Rect, pos: Pos2) -> (f64, f64) {
        let (cx, cy) = self.projection.project(self.center_lat, self.center_lon);
        let dx = (pos.x - rect.center().x) as f64 / self.zoom;
        let dy = (pos.y - rect.center().y) as f64 / self.zoom;
        self.projection.unproject(cx + dx, cy - dy)
    }

    /// The geographic bounding box currently visible in `rect`.
    ///
    /// The two opposite corners are unprojected and clamped to the WGS84
    /// range, so a guest receives a valid `viewport` even at Mercator's poles.
    pub fn viewport_bounds(&self, rect: Rect) -> rosm_core::model::Bounds {
        let (lat_a, lon_a) = self.lat_lon_at(rect, rect.left_top());
        let (lat_b, lon_b) = self.lat_lon_at(rect, rect.right_bottom());
        rosm_core::model::Bounds {
            min_lat: lat_a.min(lat_b).clamp(-90.0, 90.0),
            min_lon: lon_a.min(lon_b).clamp(-180.0, 180.0),
            max_lat: lat_a.max(lat_b).clamp(-90.0, 90.0),
            max_lon: lon_a.max(lon_b).clamp(-180.0, 180.0),
        }
    }

    /// Moves the map with a screen-space drag (the content follows the pointer).
    pub fn pan(&mut self, delta: Vec2) {        let (cx, cy) = self.projection.project(self.center_lat, self.center_lon);
        let (lat, lon) = self.projection.unproject(
            cx - delta.x as f64 / self.zoom,
            cy + delta.y as f64 / self.zoom,
        );
        self.center_lat = lat;
        self.center_lon = lon;
    }

    /// Zooms by `factor` while keeping the point under `anchor` in place.
    pub fn zoom_at(&mut self, rect: Rect, anchor: Pos2, factor: f64) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let (lat, lon) = self.lat_lon_at(rect, anchor);
        let (ax, ay) = self.projection.project(lat, lon);
        self.zoom = (self.zoom * factor).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        // Put the anchor back under the cursor after the scale change.
        let dx = (anchor.x - rect.center().x) as f64 / self.zoom;
        let dy = (anchor.y - rect.center().y) as f64 / self.zoom;
        let (lat, lon) = self.projection.unproject(ax - dx, ay + dy);
        self.center_lat = lat;
        self.center_lon = lon;
    }

    /// Frames a bounding box inside `rect` with a small margin.
    pub fn fit_bounds(
        &mut self,
        rect: Rect,
        min_lat: f64,
        min_lon: f64,
        max_lat: f64,
        max_lon: f64,
    ) {
        let (x0, y0) = self.projection.project(min_lat, min_lon);
        let (x1, y1) = self.projection.project(max_lat, max_lon);
        let (x0, x1) = (x0.min(x1), x0.max(x1));
        let (y0, y1) = (y0.min(y1), y0.max(y1));
        let span_x = (x1 - x0).max(1e-9);
        let span_y = (y1 - y0).max(1e-9);
        let zoom_x = f64::from(rect.width()) / span_x;
        let zoom_y = f64::from(rect.height()) / span_y;
        self.zoom = (zoom_x.min(zoom_y) * 0.9).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        let (lat, lon) = self.projection.unproject((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        self.center_lat = lat;
        self.center_lon = lon;
    }

    /// Frames the geographic area under `target` (a screen rectangle) into the
    /// whole viewport, JOSM's Zoom map mode. Boxes below three pixels are
    /// ignored by the caller; a degenerate box is a no-op here too.
    pub fn zoom_to_screen_rect(&mut self, rect: Rect, target: Rect) {
        if target.width() < 3.0 || target.height() < 3.0 {
            return;
        }
        let factor = (f64::from(rect.width()) / f64::from(target.width()))
            .min(f64::from(rect.height()) / f64::from(target.height()));
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let center = target.center();
        let (lat, lon) = self.lat_lon_at(rect, center);
        self.zoom = (self.zoom * factor).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        self.center_lat = lat;
        self.center_lon = lon;
    }

    /// Zoom in around the viewport centre, the View → Zoom in action.
    #[cfg(test)]
    pub fn zoom_in(&mut self, rect: Rect, factor: f64) {
        self.zoom_at(rect, rect.center(), factor);
    }

    /// Zoom out around the viewport centre, the View → Zoom out action.
    #[cfg(test)]
    pub fn zoom_out(&mut self, rect: Rect, factor: f64) {
        self.zoom_at(rect, rect.center(), 1.0 / factor);
    }

    /// Approximate slippy-map zoom level (256 px tiles over a 360° world).
    /// Useful for the status bar; only the ratio matters on this local map.
    pub fn zoom_level(&self) -> f64 {
        (self.zoom * 360.0 / 256.0).log2()
    }

    /// Picks the primitive under `pos`: a node first, then the closest way.
    /// Hidden layers and deleted primitives are not pickable.
    pub fn hit_test(&self, rect: Rect, pos: Pos2, data: &DataSet) -> Option<PrimitiveRef> {
        if let Some(node) = self.hit_test_node(rect, pos, data) {
            return Some(PrimitiveRef::Node(node));
        }
        self.hit_test_segment(rect, pos, data)
            .map(|(way, _)| PrimitiveRef::Way(way))
    }

    /// Click radius (in points) for picking a node: the drawn dot radius plus
    /// 4 px, but never less than 8 px. Hover highlighting and press both use
    /// this through [`Self::hit_test_node`], so what is highlighted is exactly
    /// what a press grabs.
    pub fn node_hit_radius(&self) -> f32 {
        let dot = node_dot_radius(self.zoom_level(), NODE_DOT_RADIUS).unwrap_or(0.0);
        (dot + 4.0).max(NODE_HIT_RADIUS)
    }

    /// Picks only a node, the snap target of the draw tool.
    pub fn hit_test_node(&self, rect: Rect, pos: Pos2, data: &DataSet) -> Option<i64> {
        if !self.show_nodes {
            return None;
        }
        let radius = self.node_hit_radius();
        let mut cache = self.cache.borrow_mut();
        cache.ensure_with(data, self.projection);
        let area = self.world_around(rect, pos, radius);
        let mut candidates = Vec::new();
        cache.query_nodes(&area, &mut candidates);
        let center = self.center_projection();
        let mut best: Option<(f32, i64)> = None;
        for index in candidates {
            let node = cache.node(index);
            if self.filtered_out(PrimitiveRef::Node(node.id)) {
                continue;
            }
            let distance = self
                .screen_from_world(rect, center, node.x, node.y)
                .distance(pos);
            if distance <= radius && best.is_none_or(|(best, _)| distance < best) {
                best = Some((distance, node.id));
            }
        }
        best.map(|(_, id)| id)
    }

    /// Picks the closest way segment under `pos`, returning the way id and the
    /// lower node index of the segment (JOSM's `WaySegment`).
    pub fn hit_test_segment(
        &self,
        rect: Rect,
        pos: Pos2,
        data: &DataSet,
    ) -> Option<(i64, usize)> {
        if !self.show_ways {
            return None;
        }
        let mut cache = self.cache.borrow_mut();
        cache.ensure_with(data, self.projection);
        let area = self.world_around(rect, pos, WAY_HIT_RADIUS);
        let mut candidates = Vec::new();
        cache.query_ways(&area, &mut candidates);
        let center = self.center_projection();
        let mut best: Option<(f32, i64, usize)> = None;
        for index in candidates {
            let way = cache.way(index);
            if self.filtered_out(PrimitiveRef::Way(way.id)) {
                continue;
            }
            let points: Vec<Pos2> = way
                .points
                .iter()
                .map(|point| self.screen_from_world(rect, center, point.x, point.y))
                .collect();
            for (segment, pair) in points.windows(2).enumerate() {
                let distance = dist_point_segment(pos, pair[0], pair[1]);
                if distance <= WAY_HIT_RADIUS
                    && best.is_none_or(|(best, _, _)| distance < best)
                {
                    best = Some((distance, way.id, segment));
                }
            }
        }
        best.map(|(_, way, segment)| (way, segment))
    }

    /// Every primitive whose hit area contains `pos`, with its screen distance.
    /// Nodes and ways come together; each way appears once at its closest
    /// segment. Hidden/disabled primitives and switched-off geometry kinds are
    /// left out, exactly like [`Self::hit_test`]. The caller decides the order
    /// (see [`crate::tools::order_hits`]).
    pub fn hit_candidates(&self, rect: Rect, pos: Pos2, data: &DataSet) -> Vec<SelectHit> {
        let mut hits = Vec::new();
        let mut cache = self.cache.borrow_mut();
        cache.ensure_with(data, self.projection);
        let center = self.center_projection();
        if self.show_nodes {
            let radius = self.node_hit_radius();
            let area = self.world_around(rect, pos, radius);
            let mut candidates = Vec::new();
            cache.query_nodes(&area, &mut candidates);
            for index in candidates {
                let node = cache.node(index);
                if self.filtered_out(PrimitiveRef::Node(node.id)) {
                    continue;
                }
                let distance = self
                    .screen_from_world(rect, center, node.x, node.y)
                    .distance(pos);
                if distance <= radius {
                    hits.push(SelectHit {
                        candidate: SelectCandidate::Node(node.id),
                        distance,
                    });
                }
            }
        }
        if self.show_ways {
            let area = self.world_around(rect, pos, WAY_HIT_RADIUS);
            let mut candidates = Vec::new();
            cache.query_ways(&area, &mut candidates);
            for index in candidates {
                let way = cache.way(index);
                if self.filtered_out(PrimitiveRef::Way(way.id)) {
                    continue;
                }
                let points: Vec<Pos2> = way
                    .points
                    .iter()
                    .map(|point| self.screen_from_world(rect, center, point.x, point.y))
                    .collect();
                let mut best: Option<(f32, usize)> = None;
                for (segment, pair) in points.windows(2).enumerate() {
                    let distance = dist_point_segment(pos, pair[0], pair[1]);
                    if best.is_none_or(|(closest, _)| distance < closest) {
                        best = Some((distance, segment));
                    }
                }
                if let Some((distance, segment)) = best
                    && distance <= WAY_HIT_RADIUS
                {
                    hits.push(SelectHit {
                        candidate: SelectCandidate::Way(way.id, segment),
                        distance,
                    });
                }
            }
        }
        hits
    }

    /// The way segment closest to a geographic point, with the closest point on
    /// it. Used by join-node-to-way; `only_way` restricts the search and
    /// `exclude_node` skips segments that already end at that node.
    ///
    /// The search grows a box around the point through the way grid instead of
    /// scanning every way: once the best segment is closer than the box, no
    /// segment outside it can win.
    pub fn nearest_segment_to(
        &self,
        point: (f64, f64),
        data: &DataSet,
        only_way: Option<i64>,
        exclude_node: Option<i64>,
    ) -> Option<(i64, usize, (f64, f64))> {
        let (px, py) = self.projection.project(point.0, point.1);
        let mut cache = self.cache.borrow_mut();
        cache.ensure_with(data, self.projection);
        let world = cache.bounds();
        if world.is_empty() {
            return None;
        }
        let span = (world.max_x - world.min_x)
            .max(world.max_y - world.min_y)
            .max(1e-9);
        let mut radius = span / 1024.0;
        let mut candidates = Vec::new();
        loop {
            let area = WorldBounds {
                min_x: px - radius,
                min_y: py - radius,
                max_x: px + radius,
                max_y: py + radius,
            };
            cache.query_ways(&area, &mut candidates);
            let mut best: Option<(f64, i64, usize, (f64, f64))> = None;
            for index in &candidates {
                let way_id = cache.way(*index).id;
                if only_way.is_some_and(|only| only != way_id)
                    || self.filtered_out(PrimitiveRef::Way(way_id))
                {
                    continue;
                }
                let Some(way) = data.way(way_id).filter(|way| !way.deleted) else {
                    continue;
                };
                if way.nodes.len() < 2 {
                    continue;
                }
                for segment in 0..way.nodes.len() - 1 {
                    let (Some(first), Some(second)) =
                        (data.node(way.nodes[segment]), data.node(way.nodes[segment + 1]))
                    else {
                        continue;
                    };
                    if exclude_node
                        .is_some_and(|node| node == first.id || node == second.id)
                    {
                        continue;
                    }
                    let closest = closest_point_on_segment_in(
                        self.projection,
                        (first.lat, first.lon),
                        (second.lat, second.lon),
                        point,
                    );
                    let (cx, cy) = self.projection.project(closest.0, closest.1);
                    let distance = ((cx - px).powi(2) + (cy - py).powi(2)).sqrt();
                    if best.is_none_or(|(best, _, _, _)| distance < best) {
                        best = Some((distance, way_id, segment, closest));
                    }
                }
            }
            let covered = area.min_x <= world.min_x
                && area.min_y <= world.min_y
                && area.max_x >= world.max_x
                && area.max_y >= world.max_y;
            match best {
                Some((distance, _, _, _)) if distance <= radius || covered => {
                    return best.map(|(_, way, index, closest)| (way, index, closest));
                }
                _ if covered => return None,
                _ => radius *= 4.0,
            }
        }
    }

    /// JOSM's lasso selection: nodes inside the polygon and ways whose nodes are
    /// all inside, in dataset order. The polygon is geographic.
    ///
    /// Only the primitives in the polygon's bounding box are tested, through
    /// the spatial index; a way fully inside the polygon has all its bounds
    /// inside that box too.
    pub fn lasso_selection(
        &self,
        data: &DataSet,
        polygon: &[(f64, f64)],
    ) -> Vec<PrimitiveRef> {
        if polygon.len() < 3 {
            return Vec::new();
        }
        let projected: Vec<(f64, f64)> = polygon
            .iter()
            .map(|(lat, lon)| self.projection.project(*lat, *lon))
            .collect();
        let mut bounds = WorldBounds::empty();
        for (x, y) in &projected {
            bounds.extend(*x, *y);
        }
        let inside = |point: (f64, f64)| point_in_polygon(point, &projected);

        let mut cache = self.cache.borrow_mut();
        cache.ensure_with(data, self.projection);
        let mut selection = Vec::new();
        let mut indices = Vec::new();
        cache.query_nodes(&bounds, &mut indices);
        indices.sort_unstable();
        for index in &indices {
            let node = cache.node(*index);
            if !self.filtered_out(PrimitiveRef::Node(node.id))
                && inside((node.x, node.y))
            {
                selection.push(PrimitiveRef::Node(node.id));
            }
        }
        cache.query_ways(&bounds, &mut indices);
        indices.sort_unstable();
        for index in indices {
            let way = cache.way(index);
            if self.filtered_out(PrimitiveRef::Way(way.id)) {
                continue;
            }
            let Some(original) = data.way(way.id).filter(|way| !way.deleted) else {
                continue;
            };
            if original.nodes.is_empty() || way.points.len() != original.nodes.len() {
                // A missing node is never inside the polygon.
                continue;
            }
            if way.points.iter().all(|point| inside((point.x, point.y))) {
                selection.push(PrimitiveRef::Way(way.id));
            }
        }
        selection
    }

    /// JOSM's `SelectByInternalPointAction`: every closed way and multipolygon
    /// relation that contains the geographic point, smallest first.
    ///
    /// A multipolygon counts as containing the point when an odd number of its
    /// closed way members contain it, so inner rings and nested islands work
    /// without depending on the outer/inner roles. The relation is ordered by
    /// its bounding-box area, as JOSM does.
    pub fn surrounding_objects(
        &self,
        data: &DataSet,
        lat: f64,
        lon: f64,
    ) -> Vec<PrimitiveRef> {
        let point = self.projection.project(lat, lon);
        let mut found: Vec<(f64, PrimitiveRef)> = Vec::new();
        let mut multipolygon_members: HashSet<i64> = HashSet::new();

        for way in data.ways.values() {
            if way.deleted
                || !way.is_closed()
                || self.filtered_out(PrimitiveRef::Way(way.id))
            {
                continue;
            }
            let Some(points) = self.projected_ring(data, way) else {
                continue;
            };
            if point_in_polygon(point, &points) {
                found.push((polygon_area(&points), PrimitiveRef::Way(way.id)));
            }
        }

        for relation in data.relations.values() {
            if relation.deleted
                || relation.tags.get("type") != Some("multipolygon")
                || self.filtered_out(PrimitiveRef::Relation(relation.id))
            {
                continue;
            }
            let mut rings: Vec<Vec<(f64, f64)>> = Vec::new();
            for member in &relation.members {
                if member.kind != "way" {
                    continue;
                }
                let Some(way) = data.way(member.id).filter(|way| !way.deleted) else {
                    continue;
                };
                if let Some(points) = self.projected_ring(data, way) {
                    rings.push(points);
                }
            }
            if rings.is_empty() {
                continue;
            }
            let enclosing = rings
                .iter()
                .filter(|ring| point_in_polygon(point, ring))
                .count();
            if enclosing % 2 == 1 {
                // JOSM excludes the member ways of a containing multipolygon
                // from the result, so a double-click selects the relation.
                for member in &relation.members {
                    if member.kind == "way"
                        && data
                            .way(member.id)
                            .is_some_and(|way| !way.deleted && way.is_closed())
                    {
                        multipolygon_members.insert(member.id);
                    }
                }
                let mut bounds = WorldBounds::empty();
                for ring in &rings {
                    for (x, y) in ring {
                        bounds.extend(*x, *y);
                    }
                }
                let area = (bounds.max_x - bounds.min_x) * (bounds.max_y - bounds.min_y);
                found.push((area.abs(), PrimitiveRef::Relation(relation.id)));
            }
        }
        found.retain(|(_, primitive)| match primitive {
            PrimitiveRef::Way(id) => !multipolygon_members.contains(id),
            _ => true,
        });

        found.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        found.into_iter().map(|(_, primitive)| primitive).collect()
    }

    /// A way's nodes in projected coordinates, or `None` when a node is
    /// missing (which makes the ring unwinding impossible).
    fn projected_ring(&self, data: &DataSet, way: &crate::osm::Way) -> Option<Vec<(f64, f64)>> {
        if way.nodes.len() < 3 {
            return None;
        }
        let mut points = Vec::with_capacity(way.nodes.len());
        for id in &way.nodes {
            let node = data.node(*id)?;
            if node.deleted {
                return None;
            }
            points.push(self.projection.project(node.lat, node.lon));
        }
        Some(points)
    }

    #[cfg(test)]
    fn way_points(
        &self,
        rect: Rect,
        way: &crate::osm::Way,
        data: &DataSet,
        preview: Option<&MovePreview>,
    ) -> Vec<Pos2> {
        way.nodes
            .iter()
            .filter_map(|id| data.node(*id))
            .map(|node| node_pos(self, rect, node, preview))
            .collect()
    }

    /// Projects one cached way into screen space, optionally merging points
    /// that land on the same pixel.
    fn screen_way(
        &self,
        rect: Rect,
        center: (f64, f64),
        way: &CachedWay,
        preview: Option<&MovePreview>,
        simplify: bool,
    ) -> Vec<Pos2> {
        let mut points = Vec::with_capacity(way.points.len());
        let last = way.points.len().saturating_sub(1);
        for (index, point) in way.points.iter().enumerate() {
            let mut pos = self.screen_from_world(rect, center, point.x, point.y);
            if let Some(preview) = preview {
                pos += preview.offset(point.node);
            }
            if simplify
                && index > 0
                && index < last
                && points.last().is_some_and(|previous: &Pos2| {
                    previous.distance(pos) < WAY_POINT_MIN_DISTANCE
                })
            {
                continue;
            }
            points.push(pos);
        }
        points
    }

    /// Draws the background, ways and nodes into `rect`, highlighting the
    /// selection. `preview` offsets the node of an in-progress drag so its ways
    /// follow the pointer before the move is committed. `hovered` is the node
    /// under the pointer, which stays visible when the node LOD hides the rest.
    pub fn paint(
        &self,
        painter: &Painter,
        rect: Rect,
        data: &DataSet,
        selection: &Selection,
        preview: Option<&MovePreview>,
        hovered: Option<i64>,
    ) {
        self.paint_with(painter, rect, data, selection, preview, hovered, |_, _, _| {});
    }

    /// [`MapView::paint`] with a hook that draws between the background and
    /// the OSM data, for imagery layers (which belong under the map).
    pub fn paint_with(
        &self,
        painter: &Painter,
        rect: Rect,
        data: &DataSet,
        selection: &Selection,
        preview: Option<&MovePreview>,
        hovered: Option<i64>,
        before_data: impl FnOnce(&Painter, Rect, &Self),
    ) {
        painter.rect_filled(rect, 0.0, self.background);
        before_data(painter, rect, self);
        self.paint_data(painter, rect, data, selection, preview, hovered);
    }

    /// Gathers the fills and outlines of multipolygon (and boundary) relation
    /// areas for the paint pass. Inner rings punch holes through the even-odd
    /// fill; the relation style wins and any unset paint property falls back
    /// to the largest outer member way's style.
    #[allow(clippy::too_many_arguments)]
    fn gather_relation_areas(
        &self,
        rect: Rect,
        center: (f64, f64),
        data: &DataSet,
        selection: &Selection,
        relation_members: &HashSet<PrimitiveRef>,
        preview: Option<&MovePreview>,
        zoom: f64,
        revision: u64,
        cache: &MapCache,
        stats: &mut PaintStats,
    ) -> Vec<PaintedArea> {
        let mut painted = Vec::new();
        for area in cache.relation_areas() {
            let Some(relation) = data.relation(area.id) else {
                continue;
            };
            if self.hidden.contains(&PrimitiveRef::Relation(relation.id)) {
                continue;
            }
            let disabled = self.disabled.contains(&PrimitiveRef::Relation(relation.id));
            let (min, max) = (
                self.screen_from_world(rect, center, area.bounds.min_x, area.bounds.max_y),
                self.screen_from_world(rect, center, area.bounds.max_x, area.bounds.min_y),
            );
            if !Rect::from_two_pos(min, max).intersects(rect) {
                continue;
            }
            let rings = &area.rings;
            let outer_ways = &area.outer_ways;
            let selected = selection.contains(PrimitiveRef::Relation(relation.id))
                || relation_members.contains(&PrimitiveRef::Relation(relation.id));
            let geometry = Geometry {
                closed: true,
                area_style: true,
                selected,
                connection: false,
            };
            let mut style = match self.style.cached_style(
                PrimKind::Relation,
                relation.id,
                zoom,
                revision,
            ) {
                Some(style) => (*style).clone(),
                None => {
                    let depth = self.style.link_depth().clamp(1, 4);
                    let parents =
                        if self.style.needs_parent_links(PrimKind::Relation) {
                            parent_links(data, cache, PrimKind::Relation, relation.id, depth)
                        } else {
                            Vec::new()
                        };
                    let children =
                        if self.style.needs_child_links(PrimKind::Relation) {
                            child_links(data, cache, PrimKind::Relation, relation.id, depth)
                        } else {
                            Vec::new()
                        };
                    let links = Links {
                        parents: &parents,
                        children: &children,
                    };
                    (*self.style.style_for(
                        PrimKind::Relation,
                        relation.id,
                        &relation.tags,
                        geometry,
                        zoom,
                        revision,
                        links,
                    ))
                    .clone()
                }
            };
            if style.fill_color.is_none() || style.line_color.is_none() {
                // Fall back to the member way that carries the tags, usually
                // the largest outer ring.
                if let Some(way_id) = outer_ways
                    .iter()
                    .max_by_key(|id| cache.way_by_id(**id).map_or(0, |way| way.points.len()))
                    && let Some(original) = data.way(*way_id)
                    && !original.deleted
                {
                    let member_closed = cache.way_by_id(*way_id).is_some_and(|way| {
                        way.points.first().map(|point| point.node)
                            == way.points.last().map(|point| point.node)
                    });
                    let member_geometry = Geometry::for_tags(&original.tags, member_closed);
                    let member = self.style.style_for(
                        PrimKind::Way,
                        *way_id,
                        &original.tags,
                        member_geometry,
                        zoom,
                        revision,
                        Links::default(),
                    );
                    style.merge_missing_from(&member);
                }
            }
            if disabled {
                style = style.dimmed();
            }
            if selected {
                // Keep the area's fill and mark the selection with a thicker
                // accent outline.
                style = style.selected(self.selection_color);
            }

            let screen_rings: Vec<Vec<Pos2>> = rings
                .iter()
                .map(|(_, points)| {
                    points
                        .iter()
                        .map(|point| {
                            let mut pos =
                                self.screen_from_world(rect, center, point.x, point.y);
                            if let Some(preview) = preview {
                                pos += preview.offset(point.node);
                            }
                            pos
                        })
                        .collect()
                })
                .collect();
            let mut bounds = Rect::NOTHING;
            for point in screen_rings.iter().flatten() {
                bounds = bounds.union(Rect::from_center_size(*point, Vec2::ZERO));
            }
            if !bounds.intersects(rect) || bounds.width().max(bounds.height()) < 2.0 {
                continue;
            }

            stats.relation_areas += 1;
            stats.relation_rings += screen_rings.len();
            let label = style.label(&relation.tags);
            let cost = area_cost(&screen_rings, &style);
            let minor = area_is_minor(bounds, &style);
            painted.push(PaintedArea {
                outer: rings.iter().map(|(outer, _)| *outer).collect(),
                rings: screen_rings,
                bounds,
                style: Rc::new(style),
                label,
                building: is_building(&relation.tags),
                cost,
                minor,
            });
        }
        painted
    }

    /// Draws only the OSM ways and nodes, without the background fill, so
    /// several data layers can be painted over each other.
    pub fn paint_data(
        &self,
        painter: &Painter,
        rect: Rect,
        data: &DataSet,
        selection: &Selection,
        preview: Option<&MovePreview>,
        hovered: Option<i64>,
    ) {
        let mut budget = FrameBudget::new(self.vertex_budget.get());
        self.paint_data_with_budget(painter, rect, data, selection, preview, hovered, &mut budget);
    }

    /// [`MapView::paint_data`] against a frame budget shared by every data
    /// layer painted in the same egui frame.
    ///
    /// The layer is gathered first (areas, ways, nodes), then a [`Plan`] picks
    /// the mildest degradation that fits the remaining budget, and only then
    /// is anything painted. Every shape is charged before it reaches egui, so
    /// the painted frame can never exceed the budget even when the estimate
    /// was optimistic.
    ///
    /// A full-detail pass is recorded together with a pan margin around the
    /// viewport; while panning stays inside that margin the recorded shapes
    /// are replayed translated instead of projecting and styling the data
    /// again.
    #[allow(clippy::too_many_arguments)]
    pub fn paint_data_with_budget(
        &self,
        painter: &Painter,
        rect: Rect,
        data: &DataSet,
        selection: &Selection,
        preview: Option<&MovePreview>,
        hovered: Option<i64>,
        budget: &mut FrameBudget,
    ) {
        // A dragged primitive changes shape every frame; keep the live path.
        if preview.is_none() && pan_cache_enabled() {
            let key = self.shape_cache_key(rect, data, selection, hovered, budget);
            if self.replay_shape_cache(painter, key, rect, selection, hovered, budget) {
                return;
            }
            let center_projection = self.center_projection();
            let margin = Rect::from_center_size(
                rect.center(),
                rect.size() * (1.0 + 2.0 * SHAPE_CACHE_MARGIN),
            );
            let mut recorder = Recorder::default();
            let mut scratch = FrameBudget::new(budget.remaining());
            let cacheable = self.paint_scene(
                PaintTarget::Record(&mut recorder),
                painter.ctx(),
                margin,
                data,
                selection,
                preview,
                hovered,
                &mut scratch,
            );
            if cacheable && scratch.used <= budget.remaining() {
                let stats = self.stats.get();
                {
                    let mut cache = self.shape_cache.borrow_mut();
                    cache.key = Some(key);
                    cache.viewport = rect;
                    cache.center = center_projection;
                    cache.groups = recorder.groups;
                    cache.ops = recorder.ops;
                    cache.cost = scratch.used;
                    cache.stats = stats;
                    cache.builds += 1;
                }
                if self.replay_shape_cache(painter, key, rect, selection, hovered, budget) {
                    return;
                }
            } else {
                self.shape_cache.borrow_mut().invalidate();
            }
        }
        self.paint_scene(
            PaintTarget::Live(painter),
            painter.ctx(),
            rect,
            data,
            selection,
            preview,
            hovered,
            budget,
        );
    }

    /// The primitive-independent state a recorded pan scene is valid for.
    fn shape_cache_key(
        &self,
        rect: Rect,
        data: &DataSet,
        selection: &Selection,
        _hovered: Option<i64>,
        budget: &FrameBudget,
    ) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        rect.width().to_bits().hash(&mut hasher);
        rect.height().to_bits().hash(&mut hasher);
        self.zoom.to_bits().hash(&mut hasher);
        self.projection.id().hash(&mut hasher);
        (data as *const DataSet as usize).hash(&mut hasher);
        self.cache.borrow().revision().hash(&mut hasher);
        self.style.fingerprint().hash(&mut hasher);
        self.area_fill_opacity.to_bits().hash(&mut hasher);
        self.show_nodes.hash(&mut hasher);
        self.show_ways.hash(&mut hasher);
        for primitive in selection.items() {
            primitive.hash(&mut hasher);
        }
        let mut hidden: Vec<PrimitiveRef> = self.hidden.iter().copied().collect();
        hidden.sort_unstable();
        hidden.hash(&mut hasher);
        let mut disabled: Vec<PrimitiveRef> = self.disabled.iter().copied().collect();
        disabled.sort_unstable();
        disabled.hash(&mut hasher);
        // `hovered` is transient and only paints a two-circle highlight, so
        // it is excluded from the recording and drawn live on replay.
        self.hover_highlight.get().hash(&mut hasher);
        // A level change removes shapes from the recording, so a cached scene
        // is only valid for the level it was recorded at.
        self.adaptive_level().hash(&mut hasher);
        budget.remaining().hash(&mut hasher);
        hasher.finish()
    }

    /// Draws the recorded shapes of `key` translated by the pan delta when the
    /// viewport is still inside the cached margin. Returns false (without
    /// touching the budget) when a rebuild is needed.
    fn replay_shape_cache(
        &self,
        painter: &Painter,
        key: u64,
        rect: Rect,
        selection: &Selection,
        hovered: Option<i64>,
        budget: &mut FrameBudget,
    ) -> bool {
        // The recorded scene may have been built with the node level of detail
        // on (it had more nodes, in the margin). That is only replayable when
        // this viewport is over the cap too; otherwise today's path would draw
        // node dots the recording does not contain.
        let actual_node_lod = {
            let world = self.world_bounds_at(rect, self.center_projection());
            let data_cache = self.cache.borrow();
            data_cache.count_nodes_in(&world) > NODE_DRAW_CAP * 2
        };
        let mut cache = self.shape_cache.borrow_mut();
        let center = self.center_projection();
        // The viewport can also move on screen (a dock resized) while the
        // map centre changes: both are one screen-space translation.
        let delta = Vec2::new(
            ((cache.center.0 - center.0) * self.zoom) as f32,
            (-(cache.center.1 - center.1) * self.zoom) as f32,
        ) + (rect.center() - cache.viewport.center());
        let margin = cache.viewport.size() * SHAPE_CACHE_MARGIN;
        if cache.key != Some(key)
            || delta.x.abs() > margin.x
            || delta.y.abs() > margin.y
            || budget.remaining() < cache.cost
            || (cache.stats.node_lod && !actual_node_lod)
        {
            return false;
        }
        let mut visible = Vec::with_capacity(cache.groups.len());
        let mut scene = SceneCost::default();
        for group in &cache.groups {
            let shown = group.visible(rect, delta);
            visible.push(shown);
            if !shown {
                continue;
            }
            match group.kind {
                GroupKind::Area => {
                    scene.areas += group.cost;
                    scene.area_count += 1;
                    if group.minor {
                        scene.minor_areas += group.cost;
                    }
                    scene.area_labels += group.label_cost;
                }
                GroupKind::Way => {
                    scene.ways += group.cost;
                    scene.way_count += 1;
                    if group.minor {
                        scene.minor_ways += group.cost;
                    }
                    scene.way_labels += group.label_cost;
                }
                GroupKind::Node => {
                    scene.nodes += group.cost;
                    scene.node_count += 1;
                    scene.node_labels += group.label_cost;
                }
                GroupKind::NodeLabel => scene.node_labels += group.label_cost,
                GroupKind::SelectedWay | GroupKind::HighlightedNode => {}
            }
        }
        let plan = Plan::for_scene(&scene, budget.remaining());
        if plan.detail != Detail::Full {
            return false;
        }
        let mut charge = Charge::new(&plan, budget);
        // Consecutive meshes are appended into one shape: the tessellator
        // then pays its per-shape bookkeeping (bounds, reserve, upload) once
        // instead of once per way. Triangle order is preserved, so the
        // picture is unchanged.
        let mut batch = egui::Mesh::default();
        let flush = |batch: &mut egui::Mesh, painter: &Painter| {
            if !batch.is_empty() {
                painter.add(egui::Shape::mesh(std::mem::take(batch)));
            }
        };
        for recorded in &cache.ops {
            if !visible[recorded.group] {
                continue;
            }
            let fits = if recorded.overlay {
                charge.charge_overlay(recorded.layer, recorded.cost)
            } else {
                charge.charge(recorded.layer, recorded.cost)
            };
            if !fits {
                continue;
            }
            match &recorded.op {
                PaintOp::Shape(shape) => match shape {
                    egui::Shape::Mesh(mesh) => {
                        crate::waymesh::append_translated(&mut batch, mesh, delta);
                    }
                    _ => {
                        flush(&mut batch, painter);
                        let mut shape = shape.clone();
                        shape.translate(delta);
                        painter.add(shape);
                    }
                },
                PaintOp::Text {
                    pos,
                    anchor,
                    text,
                    font,
                    color,
                } => {
                    flush(&mut batch, painter);
                    painter.text(*pos + delta, *anchor, text.clone(), font.clone(), *color);
                }
                PaintOp::Svg {
                    shape,
                    center,
                    width,
                    height,
                    opacity,
                } => {
                    flush(&mut batch, painter);
                    crate::svg::paint_sized(
                        painter,
                        shape,
                        *center + delta,
                        *width,
                        *height,
                        *opacity,
                    );
                }
                PaintOp::IconQuad {
                    texture,
                    rect,
                    uv,
                    color,
                } => {
                    flush(&mut batch, painter);
                    let mut mesh = egui::Mesh::with_texture(*texture);
                    mesh.add_rect_with_uv(rect.translate(delta), *uv, *color);
                    painter.add(egui::Shape::mesh(mesh));
                }
            }
        }
        flush(&mut batch, painter);
        // The hovered node's highlight follows the pointer, so it is drawn
        // here instead of being part of the recording.
        let mut hovered_drawn = 0;
        if cache.stats.node_lod
            && let Some(id) = hovered
            && !selection.contains(PrimitiveRef::Node(id))
            && !self.filtered_out(PrimitiveRef::Node(id))
        {
            let data_cache = self.cache.borrow();
            if let Some(node) = data_cache.node_by_id(id) {
                let pos =
                    self.screen_from_world(rect, self.center_projection(), node.x, node.y);
                if charge.charge(Layer::NodeSymbol, budget::circle_cost(3.0)) {
                    painter.circle_filled(pos, 3.0, NODE_COLOR);
                }
                if charge.charge(Layer::NodeSymbol, budget::circle_cost(6.0)) {
                    painter.circle_stroke(pos, 6.0, Stroke::new(1.5, SNAP_COLOR));
                }
                hovered_drawn = 1;
            }
        }
        let mut stats = cache.stats;
        let (mut ways_drawn, mut way_points) = (0, 0);
        let (mut nodes_visible, mut nodes_drawn) = (0, 0);
        let (mut relation_areas, mut relation_rings) = (0, 0);
        for (index, group) in cache.groups.iter().enumerate() {
            if !visible[index] {
                continue;
            }
            match group.kind {
                GroupKind::Area => {
                    relation_areas += 1;
                    relation_rings += group.rings;
                }
                GroupKind::Way | GroupKind::SelectedWay => {
                    ways_drawn += 1;
                    way_points += group.points;
                }
                GroupKind::Node => {
                    nodes_visible += 1;
                    nodes_drawn += 1;
                }
                GroupKind::NodeLabel => {}
                GroupKind::HighlightedNode => nodes_drawn += 1,
            }
        }
        stats.ways_visible = ways_drawn;
        stats.ways_drawn = ways_drawn;
        stats.way_points = way_points;
        if stats.node_lod {
            // The recording has no regular node dots (LOD hid them); the
            // approximate visible count of the build stays, and only the
            // overlay nodes were recorded.
            stats.nodes_drawn = nodes_drawn + hovered_drawn;
        } else {
            stats.nodes_visible = nodes_visible;
            stats.nodes_drawn = nodes_drawn;
        }
        stats.relation_areas = relation_areas;
        stats.relation_rings = relation_rings;
        stats.vertices = charge.stats();
        stats.dropped = charge.dropped();
        stats.vertex_budget = charge.limit();
        stats.detail = plan.detail;
        stats.adaptive = self.adaptive_level();
        stats.scene_vertices = scene.total();
        stats.plan_vertices = plan.allowance_total();
        self.stats.set(stats);
        cache.hits += 1;
        true
    }

    /// The actual gather/plan/paint pass, shared by the live path and the pan
    /// cache recording. Returns whether the frame was full detail with
    /// nothing dropped (the only kind of frame the cache can replay).
    #[allow(clippy::too_many_arguments)]
    fn paint_scene(
        &self,
        target: PaintTarget<'_>,
        ctx: &egui::Context,
        rect: Rect,
        data: &DataSet,
        selection: &Selection,
        preview: Option<&MovePreview>,
        hovered: Option<i64>,
        budget: &mut FrameBudget,
    ) -> bool {
        let timing = std::env::var_os("ROSM_PAINT_TIMING").is_some();
        let started = std::time::Instant::now();
        let mut stats = PaintStats::default();
        let center = self.center_projection();
        let mut world = self.world_bounds_at(rect, center);
        if let Some(preview) = preview {
            // A dragged node can move geometry into the viewport from outside.
            let max_offset = preview
                .offsets
                .iter()
                .map(|(_, offset)| offset.length())
                .fold(0.0, f32::max);
            world = world.expanded(max_offset as f64 / self.zoom);
        }

        let mut cache = self.cache.borrow_mut();
        cache.ensure_relations(data);

        let zoom = self.zoom_level();
        let revision = cache.revision();
        let mut multipolygon_members = HashSet::new();
        for relation in data.relations.values() {
            if !relation.deleted
                && matches!(
                    relation.tags.get("type"),
                    Some("multipolygon") | Some("boundary")
                )
            {
                for member in &relation.members {
                    if member.kind == "way" {
                        multipolygon_members.insert(member.id);
                    }
                }
            }
        }
        // Members of a selected relation are highlighted like selected
        // objects; the hovered relation editor row joins them.
        let relation_members =
            relation_member_highlights(data, selection, self.hover_highlight.get());

        // ---- gather: relation areas ----
        let mut areas = Vec::new();
        if self.show_ways {
            stats.ways = cache.way_count();
            areas = self.gather_relation_areas(
                rect,
                center,
                data,
                selection,
                &relation_members,
                preview,
                zoom,
                revision,
                &cache,
                &mut stats,
            );
        }
        let relations_done = started.elapsed();

        // ---- gather: ways ----
        let mut painted = Vec::new();
        // Selected ways are painted after the scene, at full detail and with
        // the selection accent merged into their style, so a filled area keeps
        // its fill instead of being reduced to an outline.
        let mut selected_ways = Vec::new();
        if self.show_ways {
            let mut visible = Vec::new();
            cache.query_ways(&world, &mut visible);
            // The grid reports ways in cell order; draw them in id order like
            // the old full iteration so overlapping ways keep their stacking.
            visible.sort_unstable();
            stats.ways_visible = visible.len();
            let depth = self.style.link_depth().clamp(1, 4);
            let needs_parents = self.style.needs_parent_links(PrimKind::Way);
            let needs_children = self.style.needs_child_links(PrimKind::Way);
            for &index in &visible {
                let way = cache.way(index);
                if self.hidden.contains(&PrimitiveRef::Way(way.id)) {
                    continue;
                }
                let disabled = self.disabled.contains(&PrimitiveRef::Way(way.id));
                let selected = selection.contains(PrimitiveRef::Way(way.id))
                    || relation_members.contains(&PrimitiveRef::Way(way.id));
                let screen_w = ((way.bounds.max_x - way.bounds.min_x) * self.zoom) as f32;
                let screen_h = ((way.bounds.max_y - way.bounds.min_y) * self.zoom) as f32;
                if screen_w.max(screen_h) < WAY_MIN_SCREEN_SIZE {
                    continue;
                }
                let Some(original) = data.way(way.id).filter(|way| !way.deleted) else {
                    continue;
                };
                // Every vertex is shown as a clickable node from z16 on, so
                // never merge or simplify way geometry at those zooms.
                let points = self.screen_way(rect, center, way, preview, zoom < NODE_DOT_HIDDEN_ZOOM);
                if points.len() < 2 {
                    continue;
                }
                let closed = way.points.len() >= 3
                    && way.points.first().map(|point| point.node)
                        == way.points.last().map(|point| point.node);
                let geometry = Geometry::for_tags(&original.tags, closed);
                let style = if let Some(style) =
                    self.style
                        .cached_style(PrimKind::Way, way.id, zoom, revision)
                {
                    style
                } else {
                    let parents = if needs_parents {
                        parent_links(data, &cache, PrimKind::Way, way.id, depth)
                    } else {
                        Vec::new()
                    };
                    let children = if needs_children {
                        child_links(data, &cache, PrimKind::Way, way.id, depth)
                    } else {
                        Vec::new()
                    };
                    self.style.style_for(
                        PrimKind::Way,
                        way.id,
                        &original.tags,
                        geometry,
                        zoom,
                        revision,
                        Links {
                            parents: &parents,
                            children: &children,
                        },
                    )
                };
                let style = if disabled {
                    Rc::new(style.dimmed())
                } else {
                    style
                };
                let label = style.label(&original.tags);
                let oneway = oneway_direction(&original.tags);
                let fill = closed && !multipolygon_members.contains(&way.id);
                let cost = way_cost(&points, &style, oneway, fill);
                let minor = way_is_minor(&style, &points);
                let style = if selected {
                    Rc::new(style.selected(self.selection_color))
                } else {
                    style
                };
                let entry = PaintedWay {
                    id: way.id,
                    points,
                    style,
                    label,
                    oneway,
                    closed: fill,
                    building: is_building(&original.tags),
                    cost,
                    minor,
                };
                if selected {
                    selected_ways.push(entry);
                } else {
                    painted.push(entry);
                }
            }
            // Line z-index is the MapCSS `z-index`/`major-z-index` cascade;
            // a stable id tie-break keeps overlapping ways deterministic.
            painted.sort_by(|a, b| {
                a.style
                    .z_index
                    .total_cmp(&b.style.z_index)
                    .then(a.id.cmp(&b.id))
            });
            selected_ways.sort_by(|a, b| {
                a.style
                    .z_index
                    .total_cmp(&b.style.z_index)
                    .then(a.id.cmp(&b.id))
            });
        }

        // ---- gather: nodes ----
        let level = self.adaptive_level();
        let mut nodes: Vec<PaintedNode> = Vec::new();
        // Labelled nodes kept for their text when the node LOD hides the dots.
        let mut label_nodes: Vec<PaintedNode> = Vec::new();
        let mut node_lod = false;
        if self.show_nodes {
            stats.nodes = cache.node_count();
            // Cell counts are an upper bound; only pay for exact positions when
            // the viewport could plausibly be under the cap. The adaptive level
            // never hides node dots: they are the editing primitives.
            let approximate = cache.count_nodes_in(&world);
            node_lod = approximate > NODE_DRAW_CAP * 2;
            if node_lod {
                stats.nodes_visible = approximate;
                // The dots are gone, but POI names are not dots: gather the
                // text of labelled nodes so a dense view keeps its names.
                label_nodes = gather_label_nodes(
                    &cache,
                    &self.style,
                    data,
                    rect,
                    center,
                    zoom,
                    revision,
                    &self.hidden,
                    selection,
                    &relation_members,
                    preview,
                );
            } else {
                let mut candidates = Vec::new();
                cache.query_nodes(&world, &mut candidates);
                candidates.sort_unstable();
                let mut visible = Vec::with_capacity(candidates.len());
                for index in candidates {
                    let node = cache.node(index);
                    if self.hidden.contains(&PrimitiveRef::Node(node.id))
                        || selection.contains(PrimitiveRef::Node(node.id))
                        || relation_members.contains(&PrimitiveRef::Node(node.id))
                    {
                        continue;
                    }
                    let mut pos = self.screen_from_world(rect, center, node.x, node.y);
                    if let Some(preview) = preview {
                        pos += preview.offset(node.id);
                    }
                    if rect.contains(pos) {
                        visible.push((node.id, pos));
                    }
                }
                stats.nodes_visible = visible.len();
                if visible.len() > NODE_DRAW_CAP {
                    node_lod = true;
                    label_nodes = gather_label_nodes(
                        &cache,
                        &self.style,
                        data,
                        rect,
                        center,
                        zoom,
                        revision,
                        &self.hidden,
                        selection,
                        &relation_members,
                        preview,
                    );
                } else {
                    let depth = self.style.link_depth().clamp(1, 4);
                    let needs_parents = self.style.needs_parent_links(PrimKind::Node);
                    let needs_children = self.style.needs_child_links(PrimKind::Node);
                    let empty_tags = rosm_core::model::Tags::new();
                    for (id, pos) in &visible {
                        let tags = data
                            .node(*id)
                            .map(|node| &node.tags)
                            .unwrap_or(&empty_tags);
                        let connection = cache.ways_using_node(*id).len() > 1;
                        let style = if let Some(style) =
                            self.style.cached_style(PrimKind::Node, *id, zoom, revision)
                        {
                            style
                        } else {
                            let parents = if needs_parents {
                                parent_links(data, &cache, PrimKind::Node, *id, depth)
                            } else {
                                Vec::new()
                            };
                            let children = if needs_children {
                                child_links(data, &cache, PrimKind::Node, *id, depth)
                            } else {
                                Vec::new()
                            };
                            self.style.style_for(
                                PrimKind::Node,
                                *id,
                                tags,
                                Geometry {
                                    closed: false,
                                    area_style: false,
                                    selected: false,
                                    connection,
                                },
                                zoom,
                                revision,
                                Links {
                                    parents: &parents,
                                    children: &children,
                                },
                            )
                        };
                        let style = if self.disabled.contains(&PrimitiveRef::Node(*id)) {
                            Rc::new(style.dimmed())
                        } else {
                            style
                        };
                        let label = style.label(tags);
                        let cost = node_symbol_cost(&style, zoom);
                        nodes.push(PaintedNode {
                            id: *id,
                            pos: *pos,
                            style,
                            label,
                            cost,
                            connection,
                        });
                    }
                }
            }
            stats.node_lod = node_lod;
        } else {
            stats.nodes = cache.node_count();
        }

        // ---- plan ----
        // The scene is every staged shape at full detail; the plan picks the
        // mildest degradation stage whose estimate fits what is left of the
        // frame budget.
        let mut scene = SceneCost::default();
        for area in &areas {
            scene.areas += area.cost;
            scene.area_count += 1;
            if area.minor {
                scene.minor_areas += area.cost;
            }
            if let Some(label) = &area.label {
                scene.area_labels += label_cost(&area.style, label);
            }
        }
        for way in &painted {
            scene.ways += way.cost;
            scene.way_count += 1;
            if way.minor {
                scene.minor_ways += way.cost;
            }
            if let Some(label) = &way.label {
                scene.way_labels += label_cost(&way.style, label);
            }
        }
        for node in &nodes {
            scene.nodes += node.cost;
            scene.node_count += 1;
            if let Some(label) = &node.label {
                scene.node_labels += label_cost(&node.style, label);
            }
        }
        for node in &label_nodes {
            if let Some(label) = &node.label {
                scene.node_labels += label_cost(&node.style, label);
            }
        }
        let plan = Plan::for_scene(&scene, budget.remaining());
        let mut charge = Charge::new(&plan, budget);
        let mut paint =
            BudgetedPainter::new(target, &mut charge, ctx, &self.icon_textures, Layer::WayFill);
        paint.area_fill_opacity = self.area_fill_opacity;
        stats.scene_vertices = scene.total();
        stats.plan_vertices = plan.allowance_total();

        // ---- paint: relation areas ----
        let mut drawn_areas = 0;
        for area in &areas {
            if !plan.draw_areas || drawn_areas >= plan.area_cap {
                break;
            }
            if area.minor && !plan.detail.draws_minor() {
                continue;
            }
            drawn_areas += 1;
            paint.begin_group(GroupMeta {
                geometry: GroupGeometry::Bounds(area.bounds),
                cost: area.cost,
                minor: area.minor,
                label_cost: area
                    .label
                    .as_ref()
                    .map(|label| label_cost(&area.style, label))
                    .unwrap_or(0),
                points: 0,
                rings: area.rings.len(),
                kind: GroupKind::Area,
            });
            paint.set_layer(Layer::AreaFill);
            if let Some(fill) = area.style.fill_color {
                let colour = with_opacity(
                    fill,
                    area_fill_alpha(&area.style, paint.area_fill_opacity, paint.overlay),
                );
                let views: Vec<(&[Pos2], bool)> = area
                    .rings
                    .iter()
                    .zip(&area.outer)
                    .map(|(ring, outer)| (ring.as_slice(), *outer))
                    .collect();
                paint_area_fill(&mut paint, &views, &area.style, colour, area.building);
            }
            paint.set_layer(Layer::AreaLine);
            for ring in &area.rings {
                let mut closed = ring.clone();
                if closed.first().is_some_and(|first| {
                    closed.last().is_some_and(|last| first.distance(*last) > 0.01)
                }) {
                    closed.push(closed[0]);
                }
                paint_styled_line(&mut paint, &closed, &area.style);
            }
            if plan.detail.draws_labels()
                && let Some(label) = &area.label
            {
                paint.set_layer(Layer::AreaLabel);
                let colour = area.style.text_color.unwrap_or(Color32::WHITE);
                paint_label(
                    &mut paint,
                    area.bounds.center(),
                    label,
                    area.style.font_size,
                    with_opacity(colour, area.style.opacity),
                    area.style.halo_color,
                    area.style.halo_radius,
                    Align2::CENTER_CENTER,
                    Vec2::new(area.style.text_offset.0, area.style.text_offset.1),
                );
            }
        }

        // ---- paint: ways ----
        // Simplification is a far/low-zoom optimization only. At z16 and
        // above the node markers are visible, so every way vertex stays as a
        // real point (the circular footway in footways.osm otherwise lost half
        // its points at z19 under the adaptive tolerance). The vertex budget
        // remains the hard cap at every zoom.
        let tolerance = if zoom >= NODE_DOT_HIDDEN_ZOOM {
            0.0
        } else {
            plan.detail
                .simplify_tolerance()
                .max(level.simplify_tolerance())
        };
        let mut kept: Vec<(&PaintedWay, Vec<Pos2>, usize)> = Vec::new();
        for way in &painted {
            if !plan.draw_ways || kept.len() >= plan.way_cap {
                break;
            }
            if way.minor && !plan.detail.draws_minor() {
                continue;
            }
            let points = if tolerance > 0.0 {
                budget::simplify_points(&way.points, tolerance)
            } else {
                way.points.clone()
            };
            if points.len() < 2 {
                continue;
            }
            let group = paint.begin_group(GroupMeta {
                geometry: GroupGeometry::Bounds(points_bounds(&points)),
                cost: way.cost,
                minor: way.minor,
                label_cost: way
                    .label
                    .as_ref()
                    .map(|label| label_cost(&way.style, label))
                    .unwrap_or(0),
                points: points.len(),
                rings: 0,
                kind: GroupKind::Way,
            });
            kept.push((way, points, group));
        }
        for (way, points, group) in &kept {
            paint.set_group(*group);
            paint_way(&mut paint, way, points, &mut stats);
        }
        // Labels sit above the lines they name.
        if plan.detail.draws_labels() {
            for (way, points, group) in &kept {
                paint.set_group(*group);
                if let Some(label) = &way.label {
                    let colour = way.style.text_color.unwrap_or(Color32::WHITE);
                    let anchor = points
                        .get(points.len() / 2)
                        .copied()
                        .unwrap_or_default();
                    paint.set_layer(Layer::WayLabel);
                    paint_label(
                        &mut paint,
                        anchor,
                        label,
                        way.style.font_size,
                        with_opacity(colour, way.style.opacity),
                        way.style.halo_color,
                        way.style.halo_radius,
                        Align2::CENTER_CENTER,
                        Vec2::new(way.style.text_offset.0, way.style.text_offset.1),
                    );
                }
            }
        }
        // Selected ways go on top of their neighbours, at full detail. Their
        // style already carries the selection accent (merged over the MapCSS
        // style), so a filled area is painted with its fill and the accent
        // outline instead of losing the fill.
        paint.set_overlay(true);
        for way in &selected_ways {
            paint.begin_group(GroupMeta {
                geometry: GroupGeometry::Bounds(points_bounds(&way.points)),
                cost: 0,
                minor: way.minor,
                label_cost: 0,
                points: way.points.len(),
                rings: 0,
                kind: GroupKind::SelectedWay,
            });
            paint_way(&mut paint, way, &way.points, &mut stats);
        }
        paint.set_overlay(false);

        let ways_done = started.elapsed();
        // ---- paint: nodes ----
        if self.show_nodes {
            let labels = plan.detail.draws_labels();
            let empty_tags = rosm_core::model::Tags::new();
            let mut drawn = 0;
            for node in &nodes {
                if drawn >= plan.node_cap {
                    break;
                }
                let tags = data
                    .node(node.id)
                    .map(|node| &node.tags)
                    .unwrap_or(&empty_tags);
                paint.set_layer(Layer::NodeSymbol);
                paint.begin_group(GroupMeta {
                    geometry: GroupGeometry::Point(node.pos),
                    cost: node.cost,
                    minor: false,
                    label_cost: node
                        .label
                        .as_ref()
                        .map(|label| label_cost(&node.style, label))
                        .unwrap_or(0),
                    points: 0,
                    rings: 0,
                    kind: GroupKind::Node,
                });
                paint_styled_node_with_style(
                    &mut paint,
                    node.pos,
                    tags,
                    &node.style,
                    zoom,
                    labels,
                    false,
                    node.connection,
                );
                drawn += 1;
            }
            stats.nodes_drawn += drawn;

            // Selected nodes (and members of a selected relation) are always
            // drawn, even when the LOD hides the rest.
            paint.set_overlay(true);
            let mut highlighted_nodes: Vec<i64> = selection
                .items()
                .iter()
                .filter_map(|primitive| match primitive {
                    PrimitiveRef::Node(id) => Some(*id),
                    _ => None,
                })
                .collect();
            for primitive in &relation_members {
                if let PrimitiveRef::Node(id) = primitive {
                    highlighted_nodes.push(*id);
                }
            }
            highlighted_nodes.sort_unstable();
            highlighted_nodes.dedup();
            for id in highlighted_nodes {
                let Some(node) = cache.node_by_id(id) else {
                    continue;
                };
                let mut pos = self.screen_from_world(rect, center, node.x, node.y);
                if let Some(preview) = preview {
                    pos += preview.offset(id);
                }
                paint.set_layer(Layer::NodeSymbol);
                paint.begin_group(GroupMeta {
                    geometry: GroupGeometry::Always,
                    cost: 0,
                    minor: false,
                    label_cost: 0,
                    points: 0,
                    rings: 0,
                    kind: GroupKind::HighlightedNode,
                });
                let directly_selected = selection.contains(PrimitiveRef::Node(id));
                if directly_selected && zoom >= NODE_DOT_FULL_ZOOM {
                    // Selected nodes keep the ordinary 5x5 / connection 7x7
                    // square size with a red fill. A tagged POI keeps its
                    // 16x16 icon and gets a red selection frame instead of a
                    // square over the artwork.
                    let connection = cache.ways_using_node(id).len() > 1;
                    let tags = data
                        .node(id)
                        .map(|node| &node.tags)
                        .unwrap_or(&empty_tags);
                    let node_style = if let Some(style) =
                        self.style.cached_style(PrimKind::Node, id, zoom, revision)
                    {
                        style
                    } else {
                        self.style.style_for(
                            PrimKind::Node,
                            id,
                            tags,
                            Geometry {
                                closed: false,
                                area_style: false,
                                selected: false,
                                connection,
                            },
                            zoom,
                            revision,
                            Links::default(),
                        )
                    };
                    if let Some(icon) = &node_style.icon {
                        paint_icon_marker(
                            &mut paint,
                            pos,
                            icon,
                            node_style.icon_opacity * node_style.opacity,
                        );
                        paint_rect_outline(
                            &mut paint,
                            Rect::from_center_size(pos, Vec2::splat(16.0)),
                            NODE_SELECTED_FILL,
                            1.0,
                            1.0,
                        );
                    } else if let Some(size) = node_marker_size(zoom, connection) {
                        let rect = Rect::from_center_size(pos, Vec2::splat(size));
                        paint.rect_filled(rect, 0.0, NODE_SELECTED_FILL);
                        paint_rect_outline(&mut paint, rect, NODE_SELECTED_FILL, 1.0, 1.0);
                    }
                } else {
                    paint.circle_filled(pos, 4.0, NODE_COLOR);
                    paint.circle_stroke(pos, 7.0, Stroke::new(2.0, self.selection_color));
                }
                stats.nodes_drawn += 1;
            }
            // The hovered node is highlighted only when the LOD hid the regular
            // dots; otherwise it is already drawn. It follows the pointer, so
            // the recording leaves it out and the replay draws it live.
            if !paint.recording()
                && node_lod
                && let Some(id) = hovered
                && !selection.contains(PrimitiveRef::Node(id))
                && !self.filtered_out(PrimitiveRef::Node(id))
                && let Some(node) = cache.node_by_id(id)
            {
                let mut pos = self.screen_from_world(rect, center, node.x, node.y);
                if let Some(preview) = preview {
                    pos += preview.offset(id);
                }
                paint.set_layer(Layer::NodeSymbol);
                paint.begin_group(GroupMeta {
                    geometry: GroupGeometry::Always,
                    cost: 0,
                    minor: false,
                    label_cost: 0,
                    points: 0,
                    rings: 0,
                    kind: GroupKind::HighlightedNode,
                });
                paint.circle_filled(pos, 3.0, NODE_COLOR);
                paint.circle_stroke(pos, 6.0, Stroke::new(1.5, SNAP_COLOR));
                stats.nodes_drawn += 1;
            }
            paint.set_overlay(false);
            // Text of the nodes whose dots the LOD hid. Only the label is
            // painted; the gather already capped and ranked the list.
            if plan.detail.draws_labels() && zoom >= NODE_DOT_HIDDEN_ZOOM {
                for node in &label_nodes {
                    let Some(label) = &node.label else {
                        continue;
                    };
                    let colour = node.style.text_color.unwrap_or(Color32::WHITE);
                    paint.set_layer(Layer::NodeLabel);
                    paint.begin_group(GroupMeta {
                        geometry: GroupGeometry::Point(node.pos),
                        cost: 0,
                        minor: false,
                        label_cost: label_cost(&node.style, label),
                        points: 0,
                        rings: 0,
                        kind: GroupKind::NodeLabel,
                    });
                    paint_label(
                        &mut paint,
                        node.pos,
                        label,
                        node.style.font_size,
                        with_opacity(colour, node.style.opacity),
                        node.style.halo_color,
                        node.style.halo_radius,
                        Align2::LEFT_CENTER,
                        Vec2::new(6.0 + node.style.text_offset.0, -node.style.text_offset.1),
                    );
                }
            }
        }
        stats.vertices = paint.charge.stats();
        stats.dropped = paint.charge.dropped();
        stats.vertex_budget = paint.charge.limit();
        stats.detail = plan.detail;
        stats.adaptive = level;
        let cacheable = plan.detail == Detail::Full && paint.charge.dropped().is_empty();
        if timing {
            let total = started.elapsed();
            eprintln!(
                "paint timing: relations {:.1} ms ({} areas, {} rings), ways {:.1} ms, nodes {:.1} ms, total {:.1} ms; detail {}",
                relations_done.as_secs_f64() * 1000.0,
                stats.relation_areas,
                stats.relation_rings,
                (ways_done - relations_done).as_secs_f64() * 1000.0,
                (total - ways_done).as_secs_f64() * 1000.0,
                total.as_secs_f64() * 1000.0,
                plan.detail.label(),
            );
        }
        self.stats.set(stats);
        cacheable
    }

    /// What the last [`MapView::paint`] drew.
    pub fn last_stats(&self) -> PaintStats {
        self.stats.get()
    }

    /// Draws OSM notes as markers: open notes amber circles, closed ones grey
    /// squares. The selected note is larger, gets a ring and its newest
    /// comment.
    pub fn paint_notes(
        &self,
        painter: &Painter,
        rect: Rect,
        notes: &[rosm_core::api::Note],
        selected: Option<i64>,
    ) {
        for note in notes {
            let pos = self.screen_pos(rect, note.lat, note.lon);
            if !rect.contains(pos) {
                continue;
            }
            let marker = note_marker(note, selected);
            let frame = Rect::from_center_size(pos, Vec2::splat(marker.radius * 2.0));
            let outline = Stroke::new(1.5, Color32::from_black_alpha(180));
            match marker.shape {
                NoteMarkerShape::Circle => {
                    painter.circle_filled(pos, marker.radius, marker.color);
                    painter.circle_stroke(pos, marker.radius, outline);
                }
                NoteMarkerShape::Square => {
                    painter.rect_filled(frame, 1.0, marker.color);
                    painter.rect_stroke(frame, 1.0, outline, egui::StrokeKind::Inside);
                }
            }
            if marker.selected {
                painter.circle_stroke(
                    pos,
                    marker.radius + 4.0,
                    Stroke::new(2.0, self.selection_color),
                );
                painter.text(
                    pos + Vec2::new(12.0, -10.0),
                    Align2::LEFT_BOTTOM,
                    truncate(note.last_text(), 48),
                    FontId::proportional(12.0),
                    Color32::WHITE,
                );
            }
        }
    }

    /// Draws a GPX layer: tracks coloured by the layer's mode as one mesh per
    /// segment, routes as polylines, waypoints as dots and the profile's
    /// hovered point as a marker.
    pub fn paint_gpx(&self, painter: &Painter, rect: Rect, layer: &crate::layers::GpxLayer) {
        let range = crate::gpx::value_range(&layer.gpx, layer.color_mode);
        let mode = layer.color_mode;
        let mut budget = crate::gpx::GPX_MESH_VERTEX_BUDGET;
        for track in &layer.gpx.tracks {
            for segment in &track.segments {
                budget = self.paint_gpx_line(
                    painter,
                    rect,
                    segment,
                    |index| {
                        let previous = index.checked_sub(1).map(|i| &segment[i]);
                        crate::gpx::color_for(
                            mode,
                            crate::gpx::point_value(mode, previous, &segment[index]),
                            range,
                        )
                    },
                    budget,
                );
            }
        }
        for route in &layer.gpx.routes {
            budget = self.paint_gpx_line(
                painter,
                rect,
                &route.points,
                |_| GPX_COLOR,
                budget,
            );
        }
        let _ = budget;
        for waypoint in &layer.gpx.waypoints {
            let pos = self.screen_pos(rect, waypoint.lat, waypoint.lon);
            if !rect.contains(pos) {
                continue;
            }
            painter.circle_filled(pos, 3.5, GPX_COLOR);
            if let Some(name) = &waypoint.name {
                painter.text(
                    pos + Vec2::new(6.0, -6.0),
                    Align2::LEFT_BOTTOM,
                    name,
                    FontId::proportional(12.0),
                    Color32::WHITE,
                );
            }
        }
        if let Some(hovered) = layer.profile.hovered_point() {
            let pos = self.screen_pos(rect, hovered.lat, hovered.lon);
            if rect.contains(pos) {
                painter.circle_stroke(pos, 8.0, Stroke::new(2.0, Color32::WHITE));
                painter.circle_filled(pos, 3.0, Color32::WHITE);
                painter.text(
                    pos + Vec2::new(11.0, -9.0),
                    Align2::LEFT_BOTTOM,
                    format!("{:.0} m", hovered.elevation),
                    FontId::proportional(12.0),
                    Color32::WHITE,
                );
            }
        }
    }

    /// Appends one GPX segment as a thick mesh, decimating it to stay within
    /// `budget` vertices. Returns the remaining budget.
    fn paint_gpx_line(
        &self,
        painter: &Painter,
        rect: Rect,
        segment: &[rosm_core::gpx::GpxPoint],
        color_at: impl Fn(usize) -> Color32,
        budget: usize,
    ) -> usize {
        if segment.len() < 2 || budget < 8 {
            return budget;
        }
        let max_points = (budget / 4).max(2);
        let stride = segment.len().div_ceil(max_points);
        let mut indices: Vec<usize> = (0..segment.len()).step_by(stride).collect();
        if indices.last() != Some(&(segment.len() - 1)) {
            indices.push(segment.len() - 1);
        }
        let points: Vec<Pos2> = indices
            .iter()
            .map(|index| self.screen_pos(rect, segment[*index].lat, segment[*index].lon))
            .collect();
        let colors: Vec<Color32> = indices.iter().map(|index| color_at(*index)).collect();
        let mut mesh = egui::Mesh::default();
        crate::waymesh::append_thick_polyline_colored(
            &mut mesh,
            &points,
            &colors,
            crate::gpx::GPX_LINE_WIDTH,
        );
        if mesh.vertices.len() > budget {
            return budget;
        }
        let used = mesh.vertices.len();
        painter.add(egui::Shape::mesh(mesh));
        budget - used
    }

    /// Draws photo and audio markers: a filled dot for each entry with a
    /// position, a ring around the selected one and its file name. Photos with
    /// a decoded thumbnail also draw it above the marker.
    pub fn paint_media(
        &self,
        painter: &Painter,
        rect: Rect,
        entries: &[crate::media::MediaEntry],
        selected: Option<usize>,
        thumbnails: &[crate::media::Thumbnail],
        playhead: Option<(f64, f64)>,
    ) {
        for (index, entry) in entries.iter().enumerate() {
            let Some((lat, lon)) = entry.marker() else {
                continue;
            };
            let pos = self.screen_pos(rect, lat, lon);
            if !rect.contains(pos) {
                continue;
            }
            let color = match entry.kind {
                crate::media::MediaKind::Photo => PHOTO_COLOR,
                crate::media::MediaKind::Audio => AUDIO_COLOR,
            };
            if entry.kind == crate::media::MediaKind::Photo
                && let Some(crate::media::Thumbnail::Ready(texture)) = thumbnails.get(index)
            {
                let size = texture.resolution_vec2();
                let scale = (44.0 / size.x).min(34.0 / size.y).min(1.0);
                let size = size * scale;
                let thumb = Rect::from_center_size(
                    pos - Vec2::new(0.0, size.y / 2.0 + 9.0),
                    size,
                );
                painter.rect_filled(
                    thumb.expand(1.5),
                    1.0,
                    Color32::from_black_alpha(190),
                );
                painter.image(
                    texture.id(),
                    thumb,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            painter.circle_filled(pos, 4.5, color);
            painter.circle_stroke(pos, 6.5, Stroke::new(1.0, Color32::from_black_alpha(160)));
            if entry.kind == crate::media::MediaKind::Audio {
                paint_speaker(painter, pos, Color32::from_black_alpha(220));
            }
            if selected == Some(index) {
                painter.circle_stroke(pos, 10.0, Stroke::new(2.0, self.selection_color));
                painter.text(
                    pos + Vec2::new(12.0, -10.0),
                    Align2::LEFT_BOTTOM,
                    entry.name(),
                    FontId::proportional(12.0),
                    Color32::WHITE,
                );
            }
        }
        if let Some((lat, lon)) = playhead {
            let color = self.playhead_color;
            let pos = self.screen_pos(rect, lat, lon);
            if rect.contains(pos) {
                painter.circle_stroke(pos, 9.0, Stroke::new(2.0, color));
                painter.circle_filled(pos, 2.5, color);
                painter.line_segment(
                    [pos - Vec2::new(0.0, 16.0), pos - Vec2::new(0.0, 8.0)],
                    Stroke::new(1.5, color),
                );
                painter.text(
                    pos + Vec2::new(0.0, 16.0),
                    Align2::CENTER_TOP,
                    "play head",
                    FontId::proportional(10.0),
                    color,
                );
            }
        }
    }

    /// Draws the in-progress way: its nodes, the rubber band to the pointer and
    /// a ring around a node the next click would snap to.
    pub fn paint_draft(
        &self,
        painter: &Painter,
        rect: Rect,
        data: &DataSet,
        draft: &DrawState,
        pointer: Option<Pos2>,
        snap_node: Option<i64>,
    ) {
        let points: Vec<Pos2> = draft
            .nodes
            .iter()
            .filter_map(|id| data.node(*id))
            .map(|node| self.screen_pos(rect, node.lat, node.lon))
            .collect();
        if points.is_empty() {
            return;
        }
        painter.add(egui::Shape::line(
            points.clone(),
            Stroke::new(2.5, DRAFT_COLOR),
        ));
        for point in &points {
            painter.circle_filled(*point, 3.0, DRAFT_COLOR);
        }
        if let (Some(last), Some(pointer)) = (points.last(), pointer) {
            painter.line_segment([*last, pointer], Stroke::new(1.5, DRAFT_COLOR));
        }
        if let Some(id) = snap_node {
            if let Some(node) = data.node(id) {
                let pos = self.screen_pos(rect, node.lat, node.lon);
                painter.circle_stroke(pos, 9.0, Stroke::new(2.0, SNAP_COLOR));
            }
        }
    }
}

#[cfg(test)]
fn node_pos(
    view: &MapView,
    rect: Rect,
    node: &crate::osm::Node,
    preview: Option<&MovePreview>,
) -> Pos2 {
    let pos = view.screen_pos(rect, node.lat, node.lon);
    match preview {
        Some(preview) => pos + preview.offset(node.id),
        _ => pos,
    }
}

/// Draws a tiny speaker glyph (body, cone and two sound arcs).
fn paint_speaker(painter: &Painter, center: Pos2, color: Color32) {
    painter.rect_filled(
        Rect::from_center_size(center + Vec2::new(-2.6, 0.0), Vec2::new(2.2, 3.6)),
        0.5,
        color,
    );
    painter.add(egui::Shape::convex_polygon(
        vec![
            center + Vec2::new(-1.4, -1.8),
            center + Vec2::new(1.6, -4.6),
            center + Vec2::new(1.6, 4.6),
            center + Vec2::new(-1.4, 1.8),
        ],
        color,
        Stroke::NONE,
    ));
    for radius in [3.6_f32, 6.4] {
        let arc: Vec<Pos2> = (0..=6)
            .map(|step| {
                let angle = -0.6 + 1.2 * (step as f32 / 6.0);
                center
                    + Vec2::new(1.6, 0.0)
                    + Vec2::new(angle.cos() * radius, angle.sin() * radius)
            })
            .collect();
        painter.add(egui::Shape::line(arc, Stroke::new(1.0, color)));
    }
}

/// Clips a label to `max` characters with an ellipsis.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

/// Distance from `point` to the segment `a`-`b`.
fn dist_point_segment(point: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let len_sq = ab.length_sq();
    if len_sq <= f32::EPSILON {
        return point.distance(a);
    }
    let t = ((point - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    point.distance(a + ab * t)
}

/// Even-odd point-in-polygon test on plain coordinates.
/// Absolute shoelace area of a projected ring.
fn polygon_area(polygon: &[(f64, f64)]) -> f64 {
    if polygon.len() < 3 {
        return 0.0;
    }
    let mut area = 0.0;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let (xi, yi) = polygon[i];
        let (xj, yj) = polygon[j];
        area += xj * yi - xi * yj;
        j = i;
    }
    (area / 2.0).abs()
}

pub fn point_in_polygon(point: (f64, f64), polygon: &[(f64, f64)]) -> bool {
    if polygon.len() < 3 {
        return false;
    }
    let (px, py) = point;
    let mut inside = false;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let (xi, yi) = polygon[i];
        let (xj, yj) = polygon[j];
        if (yi > py) != (yj > py)
            && px < (xj - xi) * (py - yi) / (yj - yi) + xi
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;
    use rosm_core::xml::parse_str;
    use std::path::Path;

    fn rect() -> Rect {
        Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(800.0, 600.0))
    }

    fn painter() -> Painter {
        let ctx = egui::Context::default();
        Painter::new(ctx, egui::LayerId::background(), rect())
    }

    #[test]
    fn cjk_map_labels_wrap_at_break_opportunities() {
        // A long Chinese name is split into several lines; a short or Latin
        // label stays one line.
        let label = "北京市朝阳区建国路88号院";
        let lines = wrap_cjk_label(label, 20.0);
        assert!(lines.len() > 1, "{lines:?}");
        assert_eq!(lines.concat(), label);
        assert_eq!(
            wrap_cjk_label("Hauptstraße 12", 20.0),
            vec!["Hauptstraße 12".to_owned()]
        );
        assert_eq!(
            wrap_cjk_label("北京市", 20.0),
            vec!["北京市".to_owned()]
        );
    }

    #[test]
    fn cjk_map_labels_never_start_a_line_with_closing_punctuation() {
        let label = "一二三四五六七八九十。十一二三四";
        for size in [8.0, 10.0, 14.0, 20.0, 40.0] {
            let lines = wrap_cjk_label(label, size);
            for line in &lines {
                let first = line.chars().next().unwrap();
                assert!(
                    crate::ui::cjk::may_start_line(first),
                    "{first:?} starts a line at size {size}: {lines:?}"
                );
            }
        }
    }

    #[test]
    fn note_markers_differ_by_status_and_selection() {
        let note = |id: i64, status: &str| rosm_core::api::Note {
            id,
            lat: 1.0,
            lon: 2.0,
            status: status.to_owned(),
            comments: Vec::new(),
        };
        let open = note(1, "open");
        let closed = note(2, "closed");
        assert_eq!(note_marker(&open, None).color, NOTE_OPEN_COLOR);
        assert_eq!(note_marker(&open, None).shape, NoteMarkerShape::Circle);
        assert_eq!(note_marker(&closed, None).color, NOTE_CLOSED_COLOR);
        assert_eq!(note_marker(&closed, None).shape, NoteMarkerShape::Square);
        assert!(!note_marker(&open, Some(2)).selected);
        assert!(note_marker(&open, Some(1)).selected);
        assert!(note_marker(&open, Some(1)).radius > note_marker(&open, None).radius);
    }

    #[test]
    fn dash_cost_saturates_instead_of_overflowing() {
        let points = [
            Pos2::new(0.0, 0.0),
            Pos2::new(f32::MAX, 0.0),
            Pos2::new(0.0, 0.0),
        ];
        // A degenerate period makes one segment's dash count saturate the
        // usize cast; the total must not overflow.
        let cost = dash_cost(&points, Some(&[1e-30, 1e-30]));
        assert!(cost > 0);
        assert!(cost < usize::MAX);
    }

    #[test]
    fn projection_round_trips() {
        for (lat, lon) in [(0.0, 0.0), (52.5, 13.4), (-33.9, 151.2), (60.0, -120.0)] {
            let (x, y) = project(lat, lon);
            let (lat2, lon2) = unproject(x, y);
            assert!((lat - lat2).abs() < 1e-9, "{lat} vs {lat2}");
            assert!((lon - lon2).abs() < 1e-9, "{lon} vs {lon2}");
        }
    }

    #[test]
    fn wgs84_is_plain_longitude_latitude() {
        let (x, y) = Projection::Wgs84.project(52.5, 13.4);
        assert_eq!((x, y), (13.4, 52.5));
        assert_eq!(Projection::Wgs84.unproject(x, y), (52.5, 13.4));
        assert_eq!(Projection::Mercator.id(), "mercator");
        assert_eq!(Projection::Wgs84.id(), "wgs84");
        assert_eq!(Projection::from_id("EPSG:4326"), None);
        assert_eq!(Projection::from_id("4326"), Some(Projection::Wgs84));
        assert_eq!(Projection::from_id("mercator"), Some(Projection::Mercator));
        assert_eq!(Projection::from_id("nope"), None);
    }

    #[test]
    fn switching_the_projection_keeps_the_centre_and_reprojects() {
        let mut view = MapView::default();
        view.center_lat = 52.9;
        view.center_lon = 8.4;
        view.zoom = 10_000.0;
        let mercator = view.screen_pos(rect(), 52.901, 8.406);
        view.set_projection(Projection::Wgs84);
        assert_eq!(view.projection, Projection::Wgs84);
        let wgs84 = view.screen_pos(rect(), 52.901, 8.406);
        assert!(
            (mercator - wgs84).length() > 1e-6,
            "the same point projects differently"
        );
        let (lat, lon) = view.lat_lon_at(rect(), wgs84);
        assert!((lat - 52.901).abs() < 1e-9);
        assert!((lon - 8.406).abs() < 1e-9);
        assert_eq!((view.center_lat, view.center_lon), (52.9, 8.4));
    }

    #[test]
    fn imagery_offset_screen_and_metres_are_inverse() {
        for projection in Projection::ALL {
            let mut view = MapView::default();
            view.projection = projection;
            view.center_lat = 52.9;
            view.center_lon = 8.4;
            view.zoom = 512.0;
            let delta = egui::vec2(37.5, -21.0);
            let (east, north) = view.imagery_offset_metres(delta);
            let back = view.imagery_offset_screen(east, north);
            assert!((back.x - delta.x).abs() < 1e-3, "{projection:?}: {back:?}");
            assert!((back.y - delta.y).abs() < 1e-3, "{projection:?}: {back:?}");
            // Dragging right moves the imagery east, dragging up moves it north.
            assert!(east > 0.0 && north > 0.0);
        }
    }

    #[test]
    fn screen_round_trips() {
        let mut view = MapView::default();
        view.center_lat = 52.9;
        view.center_lon = 8.4;
        view.zoom = 10_000.0;
        let pos = view.screen_pos(rect(), 52.901, 8.406);
        let (lat, lon) = view.lat_lon_at(rect(), pos);
        assert!((lat - 52.901).abs() < 1e-9);
        assert!((lon - 8.406).abs() < 1e-9);
    }

    #[test]
    fn pan_moves_content_with_the_pointer() {
        let mut view = MapView::default();
        view.center_lat = 52.9;
        view.center_lon = 8.4;
        view.zoom = 10_000.0;
        let before = view.screen_pos(rect(), 52.9, 8.4);
        view.pan(Vec2::new(50.0, -25.0));
        let after = view.screen_pos(rect(), 52.9, 8.4);
        assert!((after.x - before.x - 50.0).abs() < 1e-3);
        assert!((after.y - before.y + 25.0).abs() < 1e-3);
    }

    #[test]
    fn zoom_keeps_the_anchor_fixed() {
        let mut view = MapView::default();
        view.center_lat = 52.9;
        view.center_lon = 8.4;
        view.zoom = 10_000.0;
        let anchor = Pos2::new(620.0, 180.0);
        let before = view.lat_lon_at(rect(), anchor);
        view.zoom_at(rect(), anchor, 2.5);
        let after = view.lat_lon_at(rect(), anchor);
        assert!((before.0 - after.0).abs() < 1e-9, "{before:?} vs {after:?}");
        assert!((before.1 - after.1).abs() < 1e-9, "{before:?} vs {after:?}");
        assert!((view.zoom - 25_000.0).abs() < 1e-6);
    }

    #[test]
    fn zoom_to_screen_rect_frames_the_dragged_box() {
        let mut view = MapView::default();
        view.center_lat = 52.9;
        view.center_lon = 8.4;
        view.zoom = 10_000.0;
        let r = rect();
        // A half-size box around the centre doubles the scale and keeps the
        // centre fixed.
        let target = Rect::from_center_size(r.center(), Vec2::new(400.0, 300.0));
        view.zoom_to_screen_rect(r, target);
        assert!((view.zoom - 20_000.0).abs() < 1e-6);
        assert!((view.center_lat - 52.9).abs() < 1e-9);
        assert!((view.center_lon - 8.4).abs() < 1e-9);

        // An off-centre box recentres the view on its middle.
        let mut view = MapView::default();
        view.center_lat = 52.9;
        view.center_lon = 8.4;
        view.zoom = 10_000.0;
        let box_rect = Rect::from_min_max(Pos2::new(500.0, 300.0), Pos2::new(700.0, 450.0));
        let expected = view.lat_lon_at(r, box_rect.center());
        view.zoom_to_screen_rect(r, box_rect);
        assert!((view.center_lat - expected.0).abs() < 1e-9);
        assert!((view.center_lon - expected.1).abs() < 1e-9);
        assert!((view.zoom - 40_000.0).abs() < 1e-6);

        // A plain click does nothing.
        let before = (view.center_lat, view.center_lon, view.zoom);
        view.zoom_to_screen_rect(r, Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(2.0, 2.0)));
        assert_eq!((view.center_lat, view.center_lon, view.zoom), before);
    }

    #[test]
    fn zoom_in_and_out_use_the_viewport_centre() {
        let mut view = MapView::default();
        view.center_lat = 52.9;
        view.center_lon = 8.4;
        view.zoom = 1_000.0;
        view.zoom_in(rect(), 2.0);
        assert!((view.zoom - 2_000.0).abs() < 1e-6);
        assert!((view.center_lat - 52.9).abs() < 1e-9);
        view.zoom_out(rect(), 2.0);
        assert!((view.zoom - 1_000.0).abs() < 1e-6);
        assert!((view.center_lat - 52.9).abs() < 1e-9);
    }

    #[test]
    fn fit_bounds_contains_every_corner() {
        let data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'/>
              <node id='2' lat='52.91' lon='8.41'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
            </osm>"#,
        );
        let (min_lat, min_lon, max_lat, max_lon) = data_bounds(&data).unwrap();
        let r = rect();
        let mut view = MapView::default();
        view.fit_bounds(r, min_lat, min_lon, max_lat, max_lon);
        for node in data.nodes.values() {
            let pos = view.screen_pos(r, node.lat, node.lon);
            assert!(r.contains(pos), "{pos:?} escaped {r:?}");
        }
    }

    #[test]
    fn filter_marks_make_primitives_unpickable() {
        let data = parse_str(
            "<osm version='0.6'>
               <node id='1' lat='52.900' lon='8.400'/>
               <node id='2' lat='52.902' lon='8.402'/>
               <way id='10'><nd ref='1'/><nd ref='2'/></way>
             </osm>",
        );
        let r = rect();
        let mut view = MapView::default();
        view.fit_bounds(r, 52.899, 8.399, 52.903, 8.403);
        let node_pos = view.screen_pos(r, 52.900, 8.400);
        assert_eq!(
            view.hit_test(r, node_pos, &data),
            Some(PrimitiveRef::Node(1))
        );
        view.set_filter_marks(HashSet::from([PrimitiveRef::Node(1)]), HashSet::new());
        assert!(
            !matches!(
                view.hit_test(r, node_pos, &data),
                Some(PrimitiveRef::Node(1))
            ),
            "the filtered node must not be picked"
        );
        assert!(view.lasso_selection(
            &data,
            &[(52.899, 8.399), (52.903, 8.399), (52.903, 8.403), (52.899, 8.403)]
        )
        .iter()
        .all(|primitive| *primitive != PrimitiveRef::Node(1)));

        view.set_filter_marks(HashSet::new(), HashSet::from([PrimitiveRef::Way(10)]));
        let middle = view.screen_pos(r, 52.901, 8.401);
        assert_eq!(view.hit_test_segment(r, middle, &data), None);
    }

    #[test]
    fn zoom_is_clamped() {
        let mut view = MapView::default();
        view.zoom = MapView::MAX_ZOOM;
        view.zoom_at(rect(), rect().center(), 10.0);
        assert_eq!(view.zoom, MapView::MAX_ZOOM);
        view.zoom = MapView::MIN_ZOOM;
        view.zoom_at(rect(), rect().center(), 0.1);
        assert_eq!(view.zoom, MapView::MIN_ZOOM);
    }

    #[test]
    fn a_large_synthetic_download_stays_inside_the_vertex_budget() {
        // 200k nodes and 20k ways: a download far larger than Liechtenstein.
        let data = crate::bench::synthetic_dataset(200_000, 20_000);
        let r = rect();
        let (min_lat, min_lon, max_lat, max_lon) = data_bounds(&data).unwrap();
        let (center_lat, center_lon) = ((min_lat + max_lat) / 2.0, (min_lon + max_lon) / 2.0);
        let mut view = MapView::default();
        for zoom in 4..=19 {
            view.center_lat = center_lat;
            view.center_lon = center_lon;
            view.zoom = 2f64.powi(zoom) * 256.0 / 360.0;
            view.paint(&painter(), r, &data, &Selection::default(), None, None);
            let stats = view.last_stats();
            assert_eq!(stats.vertex_budget, FRAME_VERTEX_BUDGET);
            assert!(
                stats.estimated_vertices() <= stats.vertex_budget,
                "zoom {zoom}: {} vertices over the {} budget ({:?})",
                stats.estimated_vertices(),
                stats.vertex_budget,
                stats.detail
            );
        }
    }

    #[test]
    fn a_small_vertex_budget_is_a_hard_cap() {
        let data = crate::bench::synthetic_dataset(200_000, 20_000);
        let r = rect();
        let (min_lat, min_lon, max_lat, max_lon) = data_bounds(&data).unwrap();
        let mut view = MapView::default();
        view.center_lat = (min_lat + max_lat) / 2.0;
        view.center_lon = (min_lon + max_lon) / 2.0;
        view.zoom = 2f64.powi(6) * 256.0 / 360.0;
        view.set_vertex_budget(50_000);
        view.paint(&painter(), r, &data, &Selection::default(), None, None);
        let stats = view.last_stats();
        assert_eq!(stats.vertex_budget, 50_000);
        assert!(
            stats.estimated_vertices() <= 50_000,
            "{} vertices over the 50k cap",
            stats.estimated_vertices()
        );
        assert!(
            stats.detail != Detail::Full || stats.dropped.shapes > 0,
            "a 50k cap must degrade or drop something"
        );

        // A generous cap keeps the frame at full detail.
        view.set_vertex_budget(FRAME_VERTEX_BUDGET);
        view.paint(&painter(), r, &data, &Selection::default(), None, None);
        assert_eq!(view.last_stats().detail, Detail::Full);
        assert!(view.last_stats().dropped.is_empty());
    }

    /// Tessellated vertices inside `rect`, sorted canonically: the actual
    /// raster input of a paint, independent of shape order.
    fn painted_vertices(
        view: &MapView,
        data: &DataSet,
        selection: &Selection,
        rect: Rect,
    ) -> Vec<(Pos2, egui::Color32)> {
        let context = egui::Context::default();
        context.begin_pass(egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        });
        let painter = context.layer_painter(egui::LayerId::background());
        view.paint(&painter, rect, data, selection, None, None);
        let mut output = context.end_pass();
        output.textures_delta.clear();
        let mut vertices = Vec::new();
        for primitive in context.tessellate(output.shapes, 1.0) {
            if let egui::epaint::Primitive::Mesh(mesh) = primitive.primitive {
                for vertex in mesh.vertices {
                    if rect.expand(0.5).contains(vertex.pos) {
                        vertices.push((vertex.pos, vertex.color));
                    }
                }
            }
        }
        let key = |vertex: &(Pos2, egui::Color32)| {
            (
                (vertex.0.x * 100.0).round() as i32,
                (vertex.0.y * 100.0).round() as i32,
                vertex.1.to_array(),
            )
        };
        vertices.sort_by_key(key);
        vertices
    }

    /// The furthest a painted vertex near `lat, lon` reaches from the node,
    /// separately in x and y.
    fn icon_box(
        vertices: &[(Pos2, egui::Color32)],
        view: &MapView,
        rect: Rect,
        lat: f64,
        lon: f64,
    ) -> (f32, f32) {
        let center = view.screen_pos(rect, lat, lon);
        let near: Vec<Pos2> = vertices
            .iter()
            .filter(|(_, color)| color.a() > 0)
            .map(|(pos, _)| *pos)
            .filter(|pos| pos.distance(center) <= 40.0)
            .collect();
        assert!(!near.is_empty(), "no icon geometry painted at {center:?}");
        near.iter().fold((0.0_f32, 0.0_f32), |(dx, dy), pos| {
            (dx.max((pos.x - center.x).abs()), dy.max((pos.y - center.y).abs()))
        })
    }

    #[test]
    fn poi_icons_keep_their_fixed_sixteen_pixel_size_at_high_zoom() {
        // kiosk.svg is sized in millimetres without a viewBox. Parsed as bare
        // numbers its artwork overflowed the 16x16 icon box by ~3.8x.
        let data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='47.0' lon='8.5'><tag k='shop' v='kiosk'/></node>
              <node id='2' lat='47.0' lon='8.5002'><tag k='shop' v='convenience'/></node>
            </osm>"#,
        );
        let r = rect();
        let mut view = MapView::default();
        view.center_lat = 47.0;
        view.center_lon = 8.5;
        view.zoom = 2f64.powi(19) * 256.0 / 360.0;
        assert!(view.zoom_level() >= NODE_DOT_FULL_ZOOM);
        let vertices = painted_vertices(&view, &data, &Selection::default(), r);
        let kiosk = icon_box(&vertices, &view, r, 47.0, 8.5);
        let normal = icon_box(&vertices, &view, r, 47.0, 8.5002);
        // The baked icon is one 16x16 quad: 8 points from the node on each
        // axis, plus half a point for rounding.
        const BOX: f32 = 8.5;
        for (name, (dx, dy)) in [("kiosk", kiosk), ("convenience", normal)] {
            assert!(dx <= BOX && dy <= BOX, "the {name} icon escaped its 16x16 box: {dx} x {dy}");
        }
        assert!(
            kiosk.0 <= normal.0 * 1.15 && kiosk.1 <= normal.1 * 1.15,
            "the kiosk icon ({kiosk:?}) is much larger than a normal icon ({normal:?})"
        );
        // The quad really is a full-size icon, not a collapsed dot.
        assert!(normal.0 >= 7.5 && normal.1 >= 7.5, "icon too small: {normal:?}");
    }

    #[test]
    fn milestone_icon_stays_inside_its_fixed_sixteen_pixel_box() {
        // milestone.svg declares a 10x16 viewBox but carries stray Inkscape
        // shapes at x~657, y~1187 (a huge red "0"), which used to paint far
        // outside the node's 16x16 icon box.
        let data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='47.0' lon='8.5'><tag k='highway' v='milestone'/></node>
              <node id='2' lat='47.0' lon='8.5002'><tag k='amenity' v='bench'/></node>
            </osm>"#,
        );
        let r = rect();
        let mut view = MapView::default();
        view.center_lat = 47.0;
        view.center_lon = 8.5;
        view.zoom = 2f64.powi(19) * 256.0 / 360.0;
        assert!(view.zoom_level() >= NODE_DOT_FULL_ZOOM);
        let vertices = painted_vertices(&view, &data, &Selection::default(), r);
        let milestone = icon_box(&vertices, &view, r, 47.0, 8.5);
        let normal = icon_box(&vertices, &view, r, 47.0, 8.5002);
        const BOX: f32 = 8.5;
        for (name, (dx, dy)) in [("milestone", milestone), ("bench", normal)] {
            assert!(dx <= BOX && dy <= BOX, "the {name} icon escaped its 16x16 box: {dx} x {dy}");
        }
    }

    #[test]
    fn dense_high_zoom_scenes_keep_their_poi_icons_and_labels() {
        // The real-data bug: at high zoom the ways filled the frame budget
        // first, borrowing the node allowance, so every POI icon vanished.
        let mut xml = String::from("<osm version='0.6'>");
        // A grid of dense, long ways around the centre.
        let mut id = 1;
        for line in 0..24 {
            let lat = 47.0 + line as f64 * 0.0001;
            xml.push_str(&format!("<way id='{id}'>"));
            for step in 0..40 {
                let node = id * 1000 + step;
                let lon = 8.5 + step as f64 * 0.00005;
                xml.push_str(&format!(
                    "<nd ref='{node}'/>"
                ));
                xml.push_str(&format!(
                    "<node id='{node}' lat='{lat}' lon='{lon}'/>"
                ));
            }
            xml.push_str("<tag k='highway' v='residential'/></way>");
            id += 1;
        }
        // Street lamps and named shops on top of them. The vector lamp used
        // to cost over 7,000 vertices, so this many nodes alone exceeded the
        // frame budget and starved the whole node layer.
        let mut lamp_ids = Vec::new();
        let mut shop_ids = Vec::new();
        for index in 0..1400 {
            let node = 900_000 + index;
            let lat = 47.0 + (index % 30) as f64 * 0.00002;
            let lon = 8.5 + (index / 30 % 30) as f64 * 0.00002;
            if index < 1300 {
                xml.push_str(&format!(
                    "<node id='{node}' lat='{lat}' lon='{lon}'><tag k='highway' v='street_lamp'/></node>"
                ));
                lamp_ids.push(node);
            } else {
                xml.push_str(&format!(
                    "<node id='{node}' lat='{lat}' lon='{lon}'><tag k='shop' v='convenience'/><tag k='name' v='Shop {index}'/></node>"
                ));
                shop_ids.push(node);
            }
        }
        xml.push_str("</osm>");
        let data = parse_str(&xml);
        let r = rect();
        let mut view = MapView::default();
        view.center_lat = 47.0003;
        view.center_lon = 8.5003;
        view.zoom = 2f64.powi(19) * 256.0 / 360.0;
        view.paint(&painter(), r, &data, &Selection::default(), None, None);
        let stats = view.last_stats();
        assert_eq!(stats.detail, Detail::Full);
        assert!(
            stats.vertices.get(Layer::NodeSymbol).shapes >= lamp_ids.len() + shop_ids.len(),
            "every POI icon must be painted, got {:?}",
            stats.vertices.get(Layer::NodeSymbol)
        );
        assert!(
            stats.vertices.get(Layer::NodeLabel).vertices > 0,
            "named POIs must keep their text labels"
        );
    }

    #[test]
    fn node_lod_keeps_the_labels_of_named_pois() {
        // More than twice NODE_DRAW_CAP plain nodes: the gather takes the LOD
        // branch and skips every dot. The named POIs must still get their
        // text, which is the live-build bug this guards.
        let mut xml = String::from("<osm version='0.6'>");
        for index in 0..(NODE_DRAW_CAP * 2 + 100) {
            let lat = 47.0 + (index % 100) as f64 * 0.00001;
            let lon = 8.5 + (index / 100) as f64 * 0.00001;
            xml.push_str(&format!(
                "<node id='{}' lat='{lat}' lon='{lon}'/>",
                10_000 + index
            ));
        }
        for index in 0..20 {
            let lat = 47.0 + index as f64 * 0.00002;
            let lon = 8.5005 + index as f64 * 0.00002;
            xml.push_str(&format!(
                "<node id='{}' lat='{lat}' lon='{lon}'><tag k='amenity' v='cafe'/><tag k='name' v='POI {index}'/></node>",
                100_000 + index
            ));
        }
        xml.push_str("</osm>");
        let data = parse_str(&xml);
        let r = rect();
        let mut view = MapView::default();
        view.center_lat = 47.0;
        view.center_lon = 8.5;
        // The default style keeps node text from z18 on.
        view.zoom = 2f64.powi(18) * 256.0 / 360.0;
        view.paint(&painter(), r, &data, &Selection::default(), None, None);
        let stats = view.last_stats();
        assert!(stats.node_lod, "the test needs the node LOD on");
        assert_eq!(stats.nodes_drawn, 0, "the LOD hides every node dot");
        assert!(
            stats.vertices.get(Layer::NodeLabel).vertices > 0,
            "named POIs must keep their labels under the node LOD: {:?}",
            stats.vertices
        );
    }

    #[test]
    fn labels_survive_a_degraded_vertex_plan() {
        // A scene that cannot fit at full detail is simplified before its
        // labels are touched: labels have their own pool.
        let mut xml = String::from("<osm version='0.6'>");
        for line in 0..200 {
            xml.push_str(&format!("<way id='{}'>", 1_000 + line));
            for step in 0..20 {
                let node = (line * 100 + step) as i64;
                xml.push_str(&format!("<nd ref='{node}'/>"));
                let lat = 47.0 + line as f64 * 0.00002 + step as f64 * 0.000001;
                let lon = 8.5 + step as f64 * 0.00005;
                xml.push_str(&format!("<node id='{node}' lat='{lat}' lon='{lon}'/>"));
            }
            xml.push_str("<tag k='highway' v='residential'/><tag k='name' v='Street'/>");
            xml.push_str("</way>");
        }
        xml.push_str("</osm>");
        let data = parse_str(&xml);
        let r = rect();
        let mut view = MapView::default();
        view.center_lat = 47.001;
        view.center_lon = 8.5005;
        // Street labels start at z18 in the default style.
        view.zoom = 2f64.powi(18) * 256.0 / 360.0;
        // Tight enough that full detail cannot fit, loose enough that a
        // simplified stage can.
        view.set_vertex_budget(60_000);
        view.paint(&painter(), r, &data, &Selection::default(), None, None);
        let stats = view.last_stats();
        assert!(
            stats.detail >= Detail::Half,
            "the test needs a degraded plan, got {}",
            stats.detail.label()
        );
        assert!(
            stats.vertices.get(Layer::WayLabel).vertices > 0
                || stats.vertices.get(Layer::NodeLabel).vertices > 0,
            "labels must survive geometry degradation: {:?}",
            stats.vertices
        );
    }

    #[test]
    fn the_area_fill_opacity_scales_fills_but_not_overlays() {
        let style = crate::mappaint::Style {
            fill_opacity: 0.5,
            opacity: 0.8,
            ..crate::mappaint::Style::default()
        };
        // 1.0 is the identity: the pre-setting alpha.
        assert!((area_fill_alpha(&style, 1.0, false) - 0.4).abs() < 1e-6);
        assert!((area_fill_alpha(&style, 0.6, false) - 0.24).abs() < 1e-6);
        assert!(
            (area_fill_alpha(&style, 0.6, true) - 0.4).abs() < 1e-6,
            "selection overlays keep full strength"
        );
        assert!(area_fill_alpha(&style, 0.0, false).abs() < 1e-6);
    }

    #[test]
    fn a_cached_pan_tessellates_like_a_fresh_view() {
        let data = crate::bench::synthetic_dataset(40, 8);
        let (min_lat, min_lon, max_lat, max_lon) = data_bounds(&data).unwrap();
        let mut view = MapView::default();
        view.fit_bounds(rect(), min_lat, min_lon, max_lat, max_lon);
        let selection = Selection::default();
        painted_vertices(&view, &data, &selection, rect());
        view.pan(Vec2::new(100.0, 50.0));
        let cached = painted_vertices(&view, &data, &selection, rect());
        let mut fresh = MapView::default();
        fresh.center_lat = view.center_lat;
        fresh.center_lon = view.center_lon;
        fresh.zoom = view.zoom;
        let reference = painted_vertices(&fresh, &data, &selection, rect());
        assert_vertices_match(&cached, &reference);

        // The two egui passes can lay the canvas out a few pixels apart; the
        // replay translates for that too.
        let shifted = rect().translate(Vec2::new(0.0, 6.0));
        let cached = painted_vertices(&view, &data, &selection, shifted);
        let reference = painted_vertices(&fresh, &data, &selection, shifted);
        assert_vertices_match(&cached, &reference);
    }

    fn assert_vertices_match(
        cached: &[(Pos2, egui::Color32)],
        reference: &[(Pos2, egui::Color32)],
    ) {
        assert_eq!(cached.len(), reference.len());
        let mut worst = 0.0f32;
        let mut colour_mismatches = 0;
        for (a, b) in cached.iter().zip(reference) {
            worst = worst.max((a.0 - b.0).length());
            if a.1 != b.1 {
                colour_mismatches += 1;
            }
        }
        assert!(worst < 0.05, "worst vertex moved {worst} px");
        assert_eq!(colour_mismatches, 0, "vertex colours changed");
    }

    #[test]
    fn the_pan_shape_cache_reuses_the_view_and_rebuilds_when_it_leaves() {
        let data = crate::bench::synthetic_dataset(800, 80);
        let (min_lat, min_lon, max_lat, max_lon) = data_bounds(&data).unwrap();
        let mut view = MapView::default();
        view.fit_bounds(rect(), min_lat, min_lon, max_lat, max_lon);
        let painter = painter();
        let selection = Selection::default();
        view.paint(&painter, rect(), &data, &selection, None, None);
        let builds = view.shape_cache_builds();
        let hits = view.shape_cache_hits();
        assert!(builds >= 1, "the first paint records the scene");

        // A pan inside the 25% margin replays the recorded shapes.
        view.pan(Vec2::new(rect().width() * 0.1, rect().height() * 0.05));
        view.paint(&painter, rect(), &data, &selection, None, None);
        assert_eq!(
            view.shape_cache_builds(),
            builds,
            "a pan inside the margin must not rebuild"
        );
        assert_eq!(view.shape_cache_hits(), hits + 1);

        // Leaving the margin rebuilds exactly once (and the rebuilt scene is
        // replayed for this frame).
        view.pan(Vec2::new(rect().width(), 0.0));
        view.paint(&painter, rect(), &data, &selection, None, None);
        assert_eq!(view.shape_cache_builds(), builds + 1);
        assert_eq!(view.shape_cache_hits(), hits + 2);

        // A zoom change invalidates the recording.
        view.zoom *= 2.0;
        view.paint(&painter, rect(), &data, &selection, None, None);
        assert_eq!(view.shape_cache_builds(), builds + 2);
        assert_eq!(view.shape_cache_hits(), hits + 3);
    }

    #[test]
    fn an_adaptive_level_change_rebuilds_the_pan_cache_exactly_once() {
        let data = crate::bench::synthetic_dataset(800, 80);
        let (min_lat, min_lon, max_lat, max_lon) = data_bounds(&data).unwrap();
        let mut view = MapView::default();
        view.fit_bounds(rect(), min_lat, min_lon, max_lat, max_lon);
        let painter = painter();
        let selection = Selection::default();
        view.paint(&painter, rect(), &data, &selection, None, None);
        let builds = view.shape_cache_builds();
        assert!(builds >= 1);
        view.paint(&painter, rect(), &data, &selection, None, None);
        assert_eq!(view.shape_cache_builds(), builds, "an unchanged view replays");

        view.set_adaptive_level(crate::adaptive::Level::Coarse);
        view.paint(&painter, rect(), &data, &selection, None, None);
        assert_eq!(
            view.shape_cache_builds(),
            builds + 1,
            "a level change rebuilds once"
        );
        view.paint(&painter, rect(), &data, &selection, None, None);
        assert_eq!(
            view.shape_cache_builds(),
            builds + 1,
            "the next frame replays the rebuilt scene"
        );

        view.set_adaptive_level(crate::adaptive::Level::Simplified);
        view.paint(&painter, rect(), &data, &selection, None, None);
        assert_eq!(view.shape_cache_builds(), builds + 2);
        view.paint(&painter, rect(), &data, &selection, None, None);
        assert_eq!(view.shape_cache_builds(), builds + 2);
    }

    #[test]
    fn the_coarse_adaptive_level_simplifies_without_hiding_ways_or_nodes() {
        // A tiny extent framed in the viewport lands above the node-dot zoom,
        // so the regular node symbols are painted at full level.
        let data = parse_str(
            "<osm version='0.6'>
               <node id='1' lat='52.90000' lon='8.40000'/>
               <node id='2' lat='52.90005' lon='8.40005'/>
               <node id='3' lat='52.90010' lon='8.40000'/>
               <node id='4' lat='52.90015' lon='8.40005'/>
               <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/></way>
             </osm>",
        );
        let mut view = MapView::default();
        view.fit_bounds(rect(), 52.8999, 8.3999, 52.9002, 8.4002);
        assert!(view.zoom_level() >= NODE_DOT_FULL_ZOOM);
        let painter = painter();
        let selection = Selection::default();
        view.set_adaptive_level(crate::adaptive::Level::Full);
        view.paint(&painter, rect(), &data, &selection, None, None);
        let full = view.last_stats();
        assert_eq!(full.adaptive, crate::adaptive::Level::Full);
        assert!(full.vertices.get(Layer::NodeSymbol).shapes > 0);
        assert!(full.vertices.get(Layer::WayLine).shapes > 0);

        view.set_adaptive_level(crate::adaptive::Level::Coarse);
        view.paint(&painter, rect(), &data, &selection, None, None);
        let coarse = view.last_stats();
        assert_eq!(coarse.adaptive, crate::adaptive::Level::Coarse);
        // Coarse geometry only simplifies the way path: every way and node
        // symbol stays drawn, and the geometry never costs more vertices.
        assert_eq!(coarse.ways_drawn, full.ways_drawn);
        assert_eq!(coarse.ways_drawn, 1);
        assert_eq!(
            coarse.vertices.get(Layer::WayLine).shapes,
            full.vertices.get(Layer::WayLine).shapes
        );
        assert_eq!(
            coarse.vertices.get(Layer::NodeSymbol).shapes,
            full.vertices.get(Layer::NodeSymbol).shapes
        );
        assert!(coarse.estimated_vertices() <= full.estimated_vertices());
        assert!(coarse.estimated_vertices() <= coarse.vertex_budget);

        // The vertex budget stays the hard cap at the lowest level.
        view.set_vertex_budget(500);
        view.paint(&painter, rect(), &data, &selection, None, None);
        let capped = view.last_stats();
        assert_eq!(capped.adaptive, crate::adaptive::Level::Coarse);
        assert!(capped.estimated_vertices() <= 500);
    }

    /// Every text string painted by one frame.
    fn painted_texts(
        view: &MapView,
        data: &DataSet,
        selection: &Selection,
        rect: Rect,
    ) -> Vec<String> {
        let context = egui::Context::default();
        context.begin_pass(egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        });
        let painter = context.layer_painter(egui::LayerId::background());
        view.paint(&painter, rect, data, selection, None, None);
        let mut output = context.end_pass();
        output.textures_delta.clear();
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        walk(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut texts);
        }
        texts
    }

    #[test]
    fn footway_middle_fixture_draws_every_way_and_label_at_coarse_adaptive() {
        // Regression for footways.osm: the closed footway ring, short footway
        // connectors and service ways in the middle vanished once the adaptive
        // controller reached its lowest level, and the POI label vanished with
        // them. This subset carries the original coordinates and ways.
        let text = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/footway-middle.osm"),
        )
        .expect("footway fixture reads");
        let data = parse_str(&text);
        let mut view = MapView::default();
        view.center_lat = 47.01830775;
        view.center_lon = 28.8393785;
        view.zoom = 2f64.powi(18) * 256.0 / 360.0;
        let selection = Selection::default();
        let rect = rect();

        view.set_adaptive_level(crate::adaptive::Level::Full);
        let full_texts = painted_texts(&view, &data, &selection, rect);
        let full = view.last_stats();
        assert_eq!(full.ways_drawn, 6, "all six fixture ways draw at full level");
        assert!(
            full.vertices.get(Layer::WayLine).shapes >= 5,
            "the five linear ways draw strokes: {:?}",
            full.vertices
        );
        assert!(full_texts.iter().any(|text| text == "Business Lunch"));

        view.set_adaptive_level(crate::adaptive::Level::Coarse);
        let coarse_texts = painted_texts(&view, &data, &selection, rect);
        let coarse = view.last_stats();
        assert_eq!(
            coarse.ways_drawn, 6,
            "every footway and service way stays drawn at coarse level"
        );
        assert!(
            coarse.vertices.get(Layer::WayLine).shapes >= 5,
            "the way line layer is not starved: {:?}",
            coarse.vertices
        );
        assert!(
            coarse_texts.iter().any(|text| text == "Business Lunch"),
            "the POI label stays at the lowest adaptive level: {coarse_texts:?}"
        );
        assert!(coarse.dropped.is_empty());
        assert!(coarse.estimated_vertices() <= coarse.vertex_budget);
    }

    #[test]
    fn slow_frames_never_hide_node_dots_at_medium_or_full_zoom() {
        // The adaptive controller at 100 ms per frame reaches its lowest
        // level; the node layer must still draw at the zoom table's sizes.
        let policy = crate::adaptive::Policy::default();
        let mut state = crate::adaptive::FrameState::default();
        for _ in 0..120 {
            state.sample(100.0, &policy);
        }
        assert_eq!(state.level(), crate::adaptive::Level::Coarse);

        let data = parse_str(
            "<osm version='0.6'>
               <node id='1' lat='52.9000' lon='8.4000'/>
               <node id='2' lat='52.9002' lon='8.4002'/>
               <node id='3' lat='52.9004' lon='8.4000'/>
               <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/></way>
             </osm>",
        );
        let painter = painter();
        let selection = Selection::default();
        let mut view = MapView::default();
        view.center_lat = 52.9002;
        view.center_lon = 8.4001;
        for zoom in [16.0, 17.0] {
            view.zoom = 2f64.powf(zoom) * 256.0 / 360.0;
            view.set_adaptive_level(state.level());
            view.paint(&painter, rect(), &data, &selection, None, None);
            let stats = view.last_stats();
            assert_eq!(
                stats.adaptive,
                crate::adaptive::Level::Coarse,
                "zoom {zoom}"
            );
            assert!(
                stats.vertices.get(Layer::NodeSymbol).shapes > 0,
                "node dots vanished at zoom {zoom} under a slow frame time"
            );
            assert!(stats.nodes_drawn > 0, "zoom {zoom}");
        }
    }

    #[test]
    fn stepping_the_adaptive_level_back_restores_the_same_render() {
        let data = crate::bench::synthetic_dataset(40, 8);
        let (min_lat, min_lon, max_lat, max_lon) = data_bounds(&data).unwrap();
        let mut view = MapView::default();
        view.fit_bounds(rect(), min_lat, min_lon, max_lat, max_lon);
        let selection = Selection::default();
        let full = painted_vertices(&view, &data, &selection, rect());
        for level in [
            crate::adaptive::Level::Coarse,
            crate::adaptive::Level::Simplified,
            crate::adaptive::Level::Full,
        ] {
            view.set_adaptive_level(level);
            painted_vertices(&view, &data, &selection, rect());
        }
        // With adaptation back at Full (the Off policy's level) the picture is
        // the one from before any level change.
        let restored = painted_vertices(&view, &data, &selection, rect());
        assert_vertices_match(&full, &restored);
    }

    #[test]
    fn selecting_a_relation_highlights_its_members() {
        let data = parse_str(
            "<osm version='0.6'>
               <node id='1' lat='0' lon='0'/>
               <way id='10'><nd ref='1'/></way>
               <relation id='20'>
                 <member type='node' ref='1' role=''/>
                 <member type='way' ref='10' role='outer'/>
                 <member type='relation' ref='21' role='sub'/>
               </relation>
             </osm>",
        );
        let mut selection = Selection::default();
        selection.set(PrimitiveRef::Relation(20));
        let members = selected_relation_members(&data, &selection);
        assert!(members.contains(&PrimitiveRef::Node(1)));
        assert!(members.contains(&PrimitiveRef::Way(10)));
        assert!(members.contains(&PrimitiveRef::Relation(21)));
        // A non-relation selection highlights nothing extra.
        let mut selection = Selection::default();
        selection.set(PrimitiveRef::Way(10));
        assert!(selected_relation_members(&data, &selection).is_empty());
    }

    #[test]
    fn the_hovered_member_joins_the_highlight_set() {
        let data = parse_str(
            "<osm version='0.6'>
               <node id='1' lat='0' lon='0'/>
               <node id='2' lat='1' lon='1'/>
               <way id='10'><nd ref='1'/></way>
               <relation id='20'><member type='way' ref='10' role='outer'/></relation>
             </osm>",
        );
        // Hover alone highlights, with no selection at all.
        let highlighted =
            relation_member_highlights(&data, &Selection::default(), Some(PrimitiveRef::Node(2)));
        assert_eq!(highlighted, HashSet::from([PrimitiveRef::Node(2)]));
        // Hover adds to the selected relation's members.
        let mut selection = Selection::default();
        selection.set(PrimitiveRef::Relation(20));
        let highlighted =
            relation_member_highlights(&data, &selection, Some(PrimitiveRef::Node(2)));
        assert!(highlighted.contains(&PrimitiveRef::Node(2)));
        assert!(highlighted.contains(&PrimitiveRef::Way(10)));
        assert_eq!(highlighted.len(), 2);
        // The view keeps the hover between frames.
        let view = MapView::default();
        assert_eq!(view.hover_highlight(), None);
        view.set_hover_highlight(Some(PrimitiveRef::Node(2)));
        assert_eq!(view.hover_highlight(), Some(PrimitiveRef::Node(2)));
        view.set_hover_highlight(None);
        assert_eq!(view.hover_highlight(), None);
    }

    #[test]
    fn a_selection_still_draws_on_an_empty_scene() {
        // The selected way is excluded from the staged scene, so its overlay
        // must not be starved by an empty way pool.
        let data = parse_str(
            "<osm version='0.6'>
               <node id='1' lat='52.900' lon='8.400'/>
               <node id='2' lat='52.902' lon='8.402'/>
               <way id='10'><nd ref='1'/><nd ref='2'/></way>
             </osm>",
        );
        let mut view = MapView::default();
        let r = rect();
        view.fit_bounds(r, 52.899, 8.399, 52.903, 8.403);
        let mut selection = Selection::default();
        selection.set(PrimitiveRef::Way(10));
        view.paint(&painter(), r, &data, &selection, None, None);
        let stats = view.last_stats();
        assert_eq!(stats.ways_drawn, 1);
        assert!(
            stats.vertices.get(Layer::WayLine).shapes > 0,
            "the selected way overlay was dropped"
        );
        assert!(stats.estimated_vertices() <= stats.vertex_budget);
    }

    #[test]
    fn zoom_level_tracks_zoom() {
        let mut view = MapView::default();
        let level = view.zoom_level();
        view.zoom *= 2.0;
        assert!((view.zoom_level() - level - 1.0).abs() < 1e-9);
    }

    #[test]
    fn outside_bands_cover_exactly_the_area_outside_the_extent() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(100.0, 80.0));
        let extent = Rect::from_min_size(pos2(20.0, 10.0), Vec2::new(50.0, 40.0));
        let bands = outside_bands(rect, extent);
        let area: f32 = bands.iter().map(|band| band.width() * band.height()).sum();
        assert!(
            (area - (100.0 * 80.0 - 50.0 * 40.0)).abs() < 1e-3,
            "{area}"
        );
        // An extent covering the whole canvas leaves nothing to hatch.
        assert!(
            outside_bands(rect, rect)
                .iter()
                .all(|band| !(band.width() > 0.0 && band.height() > 0.0))
        );
        // No intersection at all: the whole canvas is outside.
        let far = Rect::from_min_size(pos2(200.0, 200.0), Vec2::new(10.0, 10.0));
        assert_eq!(outside_bands(rect, far)[0], rect);
    }

    #[test]
    fn outside_union_bands_leave_every_area_unhatched() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), Vec2::new(100.0, 80.0));
        let a = Rect::from_min_size(pos2(10.0, 10.0), Vec2::new(30.0, 20.0));
        let b = Rect::from_min_size(pos2(50.0, 30.0), Vec2::new(20.0, 20.0));
        let covered = |bands: &[Rect], point: Pos2| bands.iter().any(|band| band.contains(point));
        let bands = outside_union_bands(rect, &[a, b]);
        assert!(!covered(&bands, a.center()));
        assert!(!covered(&bands, b.center()));
        // The gap between two disjoint areas is outside the union.
        assert!(covered(&bands, pos2(40.0, 40.0)));
        let area: f32 = bands.iter().map(|band| band.width() * band.height()).sum();
        assert!(
            (area - (100.0 * 80.0 - 30.0 * 20.0 - 20.0 * 20.0)).abs() < 1e-3,
            "{area} {bands:?}"
        );
        // Overlapping areas count their intersection once.
        let c = Rect::from_min_size(pos2(20.0, 20.0), Vec2::new(20.0, 20.0));
        let bands = outside_union_bands(rect, &[a, c]);
        let area: f32 = bands.iter().map(|band| band.width() * band.height()).sum();
        let union = 30.0 * 20.0 + 20.0 * 20.0 - 20.0 * 10.0;
        assert!((area - (100.0 * 80.0 - union)).abs() < 1e-3, "{area}");
        // An area covering the canvas leaves nothing to hatch.
        assert!(outside_union_bands(rect, &[rect]).is_empty());
    }

    #[test]
    fn node_dot_size_follows_the_zoom_table() {
        let normal = 4.0;
        // (zoom, diameter in px, drawn?)
        let table = [
            (14.0, 0.0, false),
            (15.0, 0.0, false),
            (16.0, 2.0, true),
            (16.9, 2.0, true),
            (17.0, 8.0, true),
            (18.0, 8.0, true),
            (19.0, 8.0, true),
        ];
        for (zoom, diameter, drawn) in table {
            let radius = node_dot_radius(zoom, normal);
            assert_eq!(radius.is_some(), drawn, "drawn at zoom {zoom}");
            let size = radius.map(|radius| radius * 2.0).unwrap_or(0.0);
            assert!(
                (size - diameter).abs() < 1e-4,
                "zoom {zoom}: expected {diameter} px, got {size} px"
            );
        }
        // Tagged nodes (a style size of 6) obey the same table.
        assert_eq!(node_dot_radius(16.9, 6.0), Some(NODE_DOT_MEDIUM_RADIUS));
        assert_eq!(node_dot_radius(17.0, 6.0), Some(6.0));
        assert_eq!(node_dot_radius(19.0, 6.0), Some(6.0));
        assert_eq!(node_dot_radius(f64::NAN, normal), None);
    }

    #[test]
    fn node_dot_size_is_monotonic_with_zoom() {
        let normal = 4.0;
        let mut previous: Option<f32> = None;
        for step in 0..=200 {
            let zoom = step as f64 * 0.1;
            let radius = node_dot_radius(zoom, normal);
            match (previous, radius) {
                (None, None) => {}
                (None, Some(radius)) => {
                    assert!(radius > 0.0);
                    previous = Some(radius);
                }
                (Some(_), None) => panic!("dots hidden again at zoom {zoom}"),
                (Some(last), Some(radius)) => {
                    assert!(
                        radius >= last,
                        "radius shrank from {last} to {radius} at zoom {zoom}"
                    );
                    previous = Some(radius);
                }
            }
        }
    }

    #[test]
    fn open_member_ways_are_assembled_into_rings() {
        let point = |node| CachedPoint {
            node,
            x: node as f64,
            y: node as f64,
        };
        // Two ways that only close when joined: 1-2-3 and 3-4-1.
        let segments = vec![
            (true, vec![point(1), point(2), point(3)]),
            (true, vec![point(3), point(4), point(1)]),
        ];
        let rings = assemble_rings(segments);
        assert_eq!(rings.len(), 1);
        assert_eq!(rings[0].points.len(), 4);
        assert!(rings[0].outer);
    }

    #[test]
    fn a_closed_way_is_already_a_ring() {
        let point = |node| CachedPoint {
            node,
            x: node as f64,
            y: node as f64,
        };
        let rings = assemble_rings(vec![(false, vec![
            point(1),
            point(2),
            point(3),
            point(1),
        ])]);
        assert_eq!(rings.len(), 1);
        assert_eq!(rings[0].points.len(), 3);
        assert!(!rings[0].outer);
    }

    #[test]
    fn nested_link_summaries_reach_the_second_level() {
        let data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.5000' lon='13.4000'/>
              <node id='2' lat='52.5000' lon='13.4100'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
              <relation id='30'>
                <member type='way' ref='10' role='outer'/>
                <tag k='boundary' v='protected_area'/>
              </relation>
            </osm>"#,
        );
        let mut cache = MapCache::default();
        cache.ensure(&data);
        let parents = parent_links(&data, &cache, PrimKind::Node, 1, 2);
        assert_eq!(parents.len(), 1);
        assert_eq!(parents[0].kind, PrimKind::Way);
        assert!(
            parents[0]
                .parents
                .iter()
                .any(|parent| parent.kind == PrimKind::Relation
                    && parent.tags.get("boundary") == Some("protected_area")),
            "the node's parent way carries its own relation parent"
        );
        let children = child_links(&data, &cache, PrimKind::Way, 10, 3);
        assert_eq!(children.len(), 2);
        assert!(
            children[0].parents.iter().any(|parent| parent.kind == PrimKind::Way
                && parent
                    .parents
                    .iter()
                    .any(|grandparent| grandparent.kind == PrimKind::Relation))
        );
    }

    #[test]
    fn multipolygon_fill_counts_outer_and_inner_rings() {
        let data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.5000' lon='13.4000'/>
              <node id='2' lat='52.5000' lon='13.4100'/>
              <node id='3' lat='52.5100' lon='13.4100'/>
              <node id='4' lat='52.5100' lon='13.4000'/>
              <node id='5' lat='52.5020' lon='13.4030'/>
              <node id='6' lat='52.5020' lon='13.4070'/>
              <node id='7' lat='52.5080' lon='13.4070'/>
              <node id='8' lat='52.5080' lon='13.4030'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='1'/></way>
              <way id='11'><nd ref='5'/><nd ref='6'/><nd ref='7'/><nd ref='8'/><nd ref='5'/></way>
              <relation id='20'>
                <member type='way' ref='10' role='outer'/>
                <member type='way' ref='11' role='inner'/>
                <tag k='type' v='multipolygon'/>
                <tag k='natural' v='water'/>
              </relation>
            </osm>"#,
        );
        let mut view = MapView::default();
        let (min_lat, min_lon, max_lat, max_lon) = data_bounds(&data).unwrap();
        view.fit_bounds(rect(), min_lat, min_lon, max_lat, max_lon);
        view.zoom *= 2.0;
        let context = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(rect()),
            ..Default::default()
        };
        context.begin_pass(input);
        let painter = context.layer_painter(egui::LayerId::background());
        view.paint_data(
            &painter,
            rect(),
            &data,
            &Selection::default(),
            None,
            None,
        );
        let mut output = context.end_pass();
        output.textures_delta.clear();
        let stats = view.last_stats();
        assert_eq!(stats.relation_areas, 1);
        assert_eq!(stats.relation_rings, 2);
    }

    #[test]
    fn partial_fill_is_used_while_the_band_is_small() {
        let square = vec![
            Pos2::new(0.0, 0.0),
            Pos2::new(100.0, 0.0),
            Pos2::new(100.0, 100.0),
            Pos2::new(0.0, 100.0),
        ];
        let rings = [(&square[..], true)];
        // Perimeter 400: a 5 point band covers 20% of the area.
        assert!(should_use_partial_fill(&rings, 5.0, 0.5));
        // A 30 point band covers more than half and falls back to a plain fill.
        assert!(!should_use_partial_fill(&rings, 30.0, 0.5));
        assert!(!should_use_partial_fill(&rings, 0.0, 0.5));
    }

    #[test]
    fn repeat_positions_walk_a_line() {
        let points = [Pos2::new(0.0, 0.0), Pos2::new(30.0, 0.0)];
        let tiles = repeat_positions(&points, 10.0, 0.0);
        assert_eq!(tiles.len(), 3);
        assert!((tiles[0].0.x - 5.0).abs() < 1e-4);
        assert!((tiles[1].0.x - 15.0).abs() < 1e-4);
        assert!((tiles[2].0.x - 25.0).abs() < 1e-4);
        // A phase shifts the tiling by half the spacing (5 + 5 wraps to 0).
        let phased = repeat_positions(&points, 10.0, 0.5);
        assert!((phased[0].0.x - 0.0).abs() < 1e-4);
    }

    #[test]
    fn distance_to_segment() {
        let a = Pos2::new(0.0, 0.0);
        let b = Pos2::new(10.0, 0.0);
        assert!((dist_point_segment(Pos2::new(5.0, 3.0), a, b) - 3.0).abs() < 1e-6);
        assert!((dist_point_segment(Pos2::new(-2.0, 0.0), a, b) - 2.0).abs() < 1e-6);
        assert!((dist_point_segment(a, a, b)).abs() < 1e-6);
    }

    #[test]
    fn closest_point_on_segment_clamps_to_the_endpoints() {
        // Segment along latitude 0 from longitude 0 to 10.
        let a = (0.0, 0.0);
        let b = (0.0, 10.0);
        let mid = closest_point_on_segment(a, b, (2.0, 4.0));
        assert!((mid.0 - 0.0).abs() < 1e-9, "{mid:?}");
        assert!((mid.1 - 4.0).abs() < 1e-9, "{mid:?}");
        let outside = closest_point_on_segment(a, b, (2.0, 40.0));
        assert!((outside.0 - 0.0).abs() < 1e-9, "{outside:?}");
        assert!((outside.1 - 10.0).abs() < 1e-9, "{outside:?}");
    }

    #[test]
    fn lasso_selects_nodes_inside_and_ways_fully_inside() {
        let data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'/>
              <node id='2' lat='52.91' lon='8.41'/>
              <node id='3' lat='52.905' lon='8.405'/>
              <node id='4' lat='52.93' lon='8.43'/>
              <way id='10'><nd ref='1'/><nd ref='3'/></way>
              <way id='11'><nd ref='1'/><nd ref='4'/></way>
            </osm>"#,
        );
        let view = MapView::default();
        let polygon = [
            (52.895, 8.395),
            (52.895, 8.415),
            (52.915, 8.415),
            (52.915, 8.395),
        ];
        assert!(point_in_polygon((52.905, 8.405), &polygon));
        assert!(!point_in_polygon((52.93, 8.43), &polygon));

        let selection = view.lasso_selection(&data, &polygon);
        assert_eq!(
            selection,
            vec![
                PrimitiveRef::Node(1),
                PrimitiveRef::Node(2),
                PrimitiveRef::Node(3),
                PrimitiveRef::Way(10)
            ],
            "way 11 leaves the polygon through node 4"
        );
        assert!(view.lasso_selection(&data, &polygon[..2]).is_empty());
    }

    #[test]
    fn internal_point_finds_the_smallest_area_and_prefers_multipolygons() {
        let data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='0.000' lon='0.000'/>
              <node id='2' lat='0.000' lon='0.004'/>
              <node id='3' lat='0.004' lon='0.004'/>
              <node id='4' lat='0.004' lon='0.000'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='1'/></way>
              <node id='5' lat='0.001' lon='0.001'/>
              <node id='6' lat='0.001' lon='0.003'/>
              <node id='7' lat='0.003' lon='0.003'/>
              <node id='8' lat='0.003' lon='0.001'/>
              <way id='11'><nd ref='5'/><nd ref='6'/><nd ref='7'/><nd ref='8'/><nd ref='5'/></way>
              <node id='9' lat='-0.001' lon='-0.001'/>
              <node id='12' lat='-0.001' lon='0.005'/>
              <node id='13' lat='0.005' lon='0.005'/>
              <node id='14' lat='0.005' lon='-0.001'/>
              <way id='15'><nd ref='9'/><nd ref='12'/><nd ref='13'/><nd ref='14'/><nd ref='9'/></way>
              <relation id='20'>
                <member type='way' ref='10' role='outer'/>
                <member type='way' ref='11' role='inner'/>
                <tag k='type' v='multipolygon'/>
              </relation>
            </osm>"#,
        );
        let view = MapView::default();
        assert_eq!(
            view.surrounding_objects(&data, 0.0005, 0.0005),
            vec![PrimitiveRef::Relation(20), PrimitiveRef::Way(15)],
            "the outer member way is replaced by its containing multipolygon"
        );
        assert_eq!(
            view.surrounding_objects(&data, 0.002, 0.002),
            vec![
                PrimitiveRef::Way(11),
                PrimitiveRef::Way(10),
                PrimitiveRef::Way(15)
            ],
            "the hole is not part of the multipolygon, so the inner ring wins"
        );
        assert!(view.surrounding_objects(&data, 0.010, 0.010).is_empty());
    }

    #[test]
    fn nearest_segment_can_be_restricted_and_skips_a_node() {
        let data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'/>
              <node id='2' lat='52.91' lon='8.40'/>
              <node id='3' lat='52.905' lon='8.44'/>
              <node id='4' lat='52.92' lon='8.44'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
              <way id='11'><nd ref='3'/><nd ref='4'/></way>
            </osm>"#,
        );
        let view = MapView::default();
        // Right next to the middle of way 10's only segment.
        let point = (52.905, 8.4005);
        let (way, index, _) = view.nearest_segment_to(point, &data, None, None).unwrap();
        assert_eq!((way, index), (10, 0));

        let (way, _, _) = view
            .nearest_segment_to(point, &data, Some(11), None)
            .unwrap();
        assert_eq!(way, 11, "restricted to the selected way");

        // Way 10's segment ends at node 2, so excluding node 2 skips it.
        let (way, _, _) = view
            .nearest_segment_to((52.91, 8.40), &data, None, Some(2))
            .unwrap();
        assert_eq!(way, 11);
    }

    #[test]
    fn nearest_segment_grows_its_search_and_finds_far_ways() {
        // Many short ways spread over a wide area; the target is far from the
        // first grid cell around the queried point.
        let mut text = String::from("<osm version='0.6'>");
        for index in 0..400 {
            let lat = 47.0 + index as f64 * 0.01;
            text.push_str(&format!(
                "<node id='{}' lat='{lat}' lon='9.0'/><node id='{}' lat='{lat}' lon='9.001'/>",
                index * 2 + 1,
                index * 2 + 2
            ));
            text.push_str(&format!(
                "<way id='{}'><nd ref='{}'/><nd ref='{}'/></way>",
                1000 + index,
                index * 2 + 1,
                index * 2 + 2
            ));
        }
        text.push_str("</osm>");
        let data = parse_str(&text);
        let view = MapView::default();
        // Exactly on way 300's segment.
        let (way, segment, _) = view
            .nearest_segment_to((47.0 + 300.0 * 0.01, 9.0005), &data, None, None)
            .unwrap();
        assert_eq!((way, segment), (1300, 0));
        let cache = view.cache.borrow();
        assert!(
            cache.last_way_query() < cache.way_count(),
            "the grid narrowed the search to {} of {} ways",
            cache.last_way_query(),
            cache.way_count()
        );
    }

    #[test]
    fn lasso_queries_only_the_polygon_bounding_box() {
        // 200 short ways a hundredth of a degree apart; the lasso hugs one.
        let mut text = String::from("<osm version='0.6'>");
        for index in 0..200 {
            let lat = 47.0 + index as f64 * 0.01;
            text.push_str(&format!(
                "<node id='{}' lat='{lat}' lon='9.0'/><node id='{}' lat='{lat}' lon='9.001'/>",
                index * 2 + 1,
                index * 2 + 2
            ));
            text.push_str(&format!(
                "<way id='{}'><nd ref='{}'/><nd ref='{}'/></way>",
                1000 + index,
                index * 2 + 1,
                index * 2 + 2
            ));
        }
        text.push_str("</osm>");
        let data = parse_str(&text);
        let view = MapView::default();
        let lat = 47.0 + 150.0 * 0.01;
        let polygon = [
            (lat - 0.002, 8.999),
            (lat - 0.002, 9.002),
            (lat + 0.002, 9.002),
            (lat + 0.002, 8.999),
        ];
        let selection = view.lasso_selection(&data, &polygon);
        assert_eq!(
            selection,
            vec![
                PrimitiveRef::Node(301),
                PrimitiveRef::Node(302),
                PrimitiveRef::Way(1150)
            ]
        );
        let cache = view.cache.borrow();
        assert!(
            cache.last_way_query() < cache.way_count(),
            "the lasso queried {} of {} ways",
            cache.last_way_query(),
            cache.way_count()
        );
    }

    #[test]
    fn hit_test_finds_nodes_then_ways() {
        let data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'/>
              <node id='2' lat='52.91' lon='8.41'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
            </osm>"#,
        );
        let r = rect();
        let mut view = MapView::default();
        let (min_lat, min_lon, max_lat, max_lon) = data_bounds(&data).unwrap();
        view.fit_bounds(r, min_lat, min_lon, max_lat, max_lon);

        let node_pos = view.screen_pos(r, 52.90, 8.40);
        assert_eq!(
            view.hit_test(r, node_pos, &data),
            Some(PrimitiveRef::Node(1))
        );
        assert_eq!(view.hit_test_node(r, node_pos, &data), Some(1));

        // Mid-way between the two nodes, on the way segment but away from both.
        let mid = view.screen_pos(r, 52.905, 8.405);
        assert_eq!(view.hit_test(r, mid, &data), Some(PrimitiveRef::Way(10)));
        assert_eq!(view.hit_test_node(r, mid, &data), None);
        assert_eq!(view.hit_test_segment(r, mid, &data), Some((10, 0)));

        // Hidden layers are not pickable.
        view.show_nodes = false;
        assert_eq!(
            view.hit_test(r, node_pos, &data),
            Some(PrimitiveRef::Way(10))
        );
        view.show_ways = false;
        assert_eq!(view.hit_test(r, mid, &data), None);

        // Far outside the data.
        assert_eq!(view.hit_test(r, Pos2::new(1.0, 1.0), &data), None);
    }

    #[test]
    fn node_hit_radius_is_forgiving_and_follows_the_dot() {
        let data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'/>
              <node id='2' lat='52.91' lon='8.41'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
            </osm>"#,
        );
        let r = rect();
        let mut view = MapView::default();
        let (min_lat, min_lon, max_lat, max_lon) = data_bounds(&data).unwrap();
        view.fit_bounds(r, min_lat, min_lon, max_lat, max_lon);
        let node_pos = view.screen_pos(r, 52.90, 8.40);
        // 5 px away is still the hovered node, not the way or empty space.
        assert_eq!(
            view.hit_test_node(r, node_pos + Vec2::new(5.0, 0.0), &data),
            Some(1)
        );
        let radius = view.node_hit_radius();
        assert!(
            view.hit_test_node(r, node_pos + Vec2::new(radius + 1.0, 0.0), &data)
                .is_none()
        );
        // A way is grabbed within its 6 px tolerance as well.
        let mid = view.screen_pos(r, 52.905, 8.405);
        assert_eq!(view.hit_test_segment(r, mid + Vec2::new(0.0, 5.0), &data), Some((10, 0)));
        // The tolerance is the documented formula, never below 8 px.
        let dot = node_dot_radius(view.zoom_level(), NODE_DOT_RADIUS).unwrap_or(0.0);
        assert_eq!(radius, (dot + 4.0).max(8.0));
    }

    #[test]
    fn hit_test_ignores_deleted_primitives() {
        let mut data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'/>
              <node id='2' lat='52.91' lon='8.41'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
            </osm>"#,
        );
        data.nodes.get_mut(&1).unwrap().deleted = true;
        data.ways.get_mut(&10).unwrap().deleted = true;
        let r = rect();
        let mut view = MapView::default();
        let (min_lat, min_lon, max_lat, max_lon) = data_bounds(&data).unwrap();
        view.fit_bounds(r, min_lat, min_lon, max_lat, max_lon);
        let node_pos = view.screen_pos(r, 52.90, 8.40);
        assert_eq!(view.hit_test(r, node_pos, &data), None);
        assert_eq!(view.hit_test_node(r, node_pos, &data), None);
    }

    #[test]
    fn data_bounds_skips_deleted_nodes() {
        let mut data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='10' lon='10'/>
              <node id='2' lat='20' lon='20'/>
            </osm>"#,
        );
        data.nodes.get_mut(&2).unwrap().deleted = true;
        assert_eq!(data_bounds(&data), Some((10.0, 10.0, 10.0, 10.0)));
    }

    #[test]
    fn move_preview_offsets_the_dragged_node_and_its_ways() {
        let data = parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='52.90' lon='8.40'/>
              <node id='2' lat='52.91' lon='8.41'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
            </osm>"#,
        );
        let r = rect();
        let mut view = MapView::default();
        let (min_lat, min_lon, max_lat, max_lon) = data_bounds(&data).unwrap();
        view.fit_bounds(r, min_lat, min_lon, max_lat, max_lon);
        let before = view.screen_pos(r, 52.90, 8.40);
        let preview = MovePreview {
            offsets: vec![(1, Vec2::new(12.0, -5.0))],
        };
        let node = data.node(1).unwrap();
        assert_eq!(
            node_pos(&view, r, node, Some(&preview)),
            before + Vec2::new(12.0, -5.0)
        );
        let way = view.way_points(r, data.way(10).unwrap(), &data, Some(&preview));
        assert_eq!(way[0], before + Vec2::new(12.0, -5.0));
    }

    #[test]
    fn untagged_ways_get_a_visible_fallback_line() {
        assert_eq!(MAP_BACKGROUND, Color32::BLACK);
        let mut style = crate::mappaint::Style::default();
        assert!(is_unstyled(&style));
        style.line_color = Some(Color32::RED);
        assert!(!is_unstyled(&style));
        let mut area = crate::mappaint::Style::default();
        area.fill_color = Some(Color32::RED);
        assert!(!is_unstyled(&area));
    }

    #[test]
    fn oneway_tags_pick_the_arrow_direction() {
        let mut tags = Tags::new();
        assert_eq!(oneway_direction(&tags), 0);
        tags.put("oneway", "yes");
        assert_eq!(oneway_direction(&tags), 1);
        tags.put("oneway", "-1");
        assert_eq!(oneway_direction(&tags), -1);
        tags.put("oneway", "no");
        assert_eq!(oneway_direction(&tags), 0);
        let mut roundabout = Tags::new();
        roundabout.put("junction", "roundabout");
        assert_eq!(oneway_direction(&roundabout), 1);
        roundabout.put("oneway", "no");
        assert_eq!(oneway_direction(&roundabout), 0);
        let mut motorway = Tags::new();
        motorway.put("highway", "motorway");
        assert_eq!(oneway_direction(&motorway), 1);
    }

    #[test]
    fn oneway_arrows_walk_the_line_and_can_reverse() {
        let line = vec![Pos2::new(0.0, 0.0), Pos2::new(200.0, 0.0)];
        let arrows = oneway_arrows(&line, 50.0, false);
        assert_eq!(arrows.len(), 4);
        assert!((arrows[0].0.x - 25.0).abs() < 1e-4);
        assert!((arrows[0].1.x - 1.0).abs() < 1e-4);
        let reversed = oneway_arrows(&line, 50.0, true);
        assert!((reversed[0].1.x + 1.0).abs() < 1e-4);
        assert!(oneway_arrows(&[Pos2::ZERO], 50.0, false).is_empty());
    }

    #[test]
    fn building_areas_always_use_a_full_fill() {
        let outer = vec![
            Pos2::new(0.0, 0.0),
            Pos2::new(500.0, 0.0),
            Pos2::new(500.0, 500.0),
            Pos2::new(0.0, 500.0),
        ];
        let inner = vec![
            Pos2::new(150.0, 150.0),
            Pos2::new(350.0, 150.0),
            Pos2::new(350.0, 350.0),
            Pos2::new(150.0, 350.0),
        ];
        let rings = [(&outer[..], true), (&inner[..], false)];
        let mut style = crate::mappaint::Style {
            fill_extent: 25.0,
            fill_extent_threshold: 0.5,
            ..Default::default()
        };
        assert!(
            use_partial_fill(&rings, &style, false),
            "a 150 px ring keeps a partial band"
        );
        assert!(
            !use_partial_fill(&rings, &style, true),
            "building rings are filled completely"
        );
        style.fill_extent = 0.0;
        assert!(!use_partial_fill(&rings, &style, false));

        let mut tags = Tags::new();
        assert!(!is_building(&tags));
        tags.put("building", "yes");
        assert!(is_building(&tags));
        let mut part = Tags::new();
        part.put("building:part", "roof");
        assert!(is_building(&part));
    }

    #[test]
    fn footways_circular_way_keeps_every_point_at_z19_under_slow_frames() {
        // Regression for the owner's circular footway in footways.osm: the
        // slow-frame adaptive level used to Douglas-Peucker-simplify the
        // 20-point circle at z19, dropping half its points even though every
        // way node is visible as an editing marker at that zoom.
        let text = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/footway-middle.osm"),
        )
        .expect("footway fixture reads");
        let data = parse_str(&text);
        let policy = crate::adaptive::Policy::default();
        let mut state = crate::adaptive::FrameState::default();
        for _ in 0..120 {
            state.sample(100.0, &policy);
        }
        assert_eq!(state.level(), crate::adaptive::Level::Coarse);

        let mut view = MapView::default();
        view.center_lat = 47.01830775;
        view.center_lon = 28.8393785;
        view.zoom = 2f64.powi(19) * 256.0 / 360.0;
        view.set_adaptive_level(state.level());
        let selection = Selection::default();
        view.paint(&painter(), rect(), &data, &selection, None, None);
        let stats = view.last_stats();
        assert_eq!(stats.adaptive, crate::adaptive::Level::Coarse);
        assert_eq!(stats.ways_drawn, 6, "all six fixture ways draw at z19");
        // Sum of all way node counts in the fixture: the 20-point closed
        // circular footway plus 2 + 8 + 4 + 3 + 5 points from the other ways.
        assert_eq!(
            stats.way_points, 42,
            "every fixture way vertex, including all 20 circle points, stays at z19"
        );
        assert!(
            stats.vertices.get(Layer::WayLine).shapes >= 5,
            "the way lines stay painted: {:?}",
            stats.vertices
        );
        assert!(stats.nodes_drawn > 0, "the fixture nodes stay visible");
    }

    #[test]
    fn node_marker_size_table_stops_growing_after_z17() {
        assert_eq!(node_marker_size(15.9, false), None);
        assert_eq!(node_marker_size(16.0, false), Some(2.0));
        assert_eq!(node_marker_size(16.9, false), Some(2.0));
        for zoom in [17.0, 18.0, 19.0, 20.0, 30.0] {
            assert_eq!(node_marker_size(zoom, false), Some(NODE_MARKER_SIZE));
            assert_eq!(
                node_marker_size(zoom, true),
                Some(NODE_CONNECTION_MARKER_SIZE)
            );
        }
        assert_eq!(node_marker_size(f64::NAN, false), None);
    }

    #[test]
    fn node_outlines_snap_to_pixels_and_stay_one_logical_pixel_wide() {
        // A marker centred on a fractional position gets snapped so its 1 px
        // bars land on whole physical pixels.
        let rect = Rect::from_center_size(pos2(100.4, 50.7), Vec2::splat(5.0));
        let (snapped, width) = crisp_outline(rect, 1.0, 1.0);
        assert_eq!(snapped.width(), 5.0);
        assert_eq!(snapped.height(), 5.0);
        assert_eq!(snapped.min.x, snapped.min.x.round());
        assert_eq!(snapped.min.y, snapped.min.y.round());
        assert_eq!(width, 1.0);
        // At 2x one logical pixel is two physical pixels, still on the grid.
        let (snapped, width) = crisp_outline(rect, 1.0, 2.0);
        assert_eq!(width, 1.0);
        assert_eq!((snapped.min.x * 2.0).fract(), 0.0);
        assert_eq!((snapped.min.y * 2.0).fract(), 0.0);
        // A fractional display scale rounds the bar to whole physical pixels
        // instead of leaving a half-covered edge.
        let (_, width) = crisp_outline(rect, 1.0, 1.5);
        assert!((width * 1.5 - 2.0).abs() < 1e-6, "{width}");
        // Degenerate rects and scales fall back safely.
        let (_, width) = crisp_outline(Rect::NOTHING, 1.0, 0.0);
        assert_eq!(width, 0.0);
    }

    /// Bounding box of the vertices of `color` within `radius` of `center`.
    fn marker_extent(
        vertices: &[(Pos2, Color32)],
        center: Pos2,
        color: Color32,
        radius: f32,
    ) -> Option<(f32, f32)> {
        let near: Vec<Pos2> = vertices
            .iter()
            .filter(|(_, vertex_color)| {
                vertex_color.a() > 0
                    && (i32::from(vertex_color.r()) - i32::from(color.r())).abs() <= 4
                    && (i32::from(vertex_color.g()) - i32::from(color.g())).abs() <= 4
                    && (i32::from(vertex_color.b()) - i32::from(color.b())).abs() <= 4
            })
            .map(|(pos, _)| *pos)
            .filter(|pos| pos.distance(center) <= radius)
            .collect();
        if near.is_empty() {
            return None;
        }
        Some(near.iter().fold((0.0_f32, 0.0_f32), |(dx, dy), pos| {
            (dx.max((pos.x - center.x).abs()), dy.max((pos.y - center.y).abs()))
        }))
    }

    #[test]
    fn node_markers_follow_zoom_sizes_fills_and_multiway_membership() {
        let r = rect();
        for zoom in [17.0_f64, 18.0, 19.0, 20.0] {
            let mut view = MapView::default();
            view.center_lat = 47.0;
            view.center_lon = 8.5;
            view.zoom = 2f64.powf(zoom) * 256.0 / 360.0;
            // Lay the test nodes out in fixed screen positions, so the same
            // fixture checks every zoom from 17 through 20.
            let ll = |x: f32, y: f32| view.lat_lon_at(r, pos2(x, y));
            let positions = [
                (160.0_f32, 180.0_f32),
                (320.0, 180.0),
                (480.0, 180.0),
                (640.0, 180.0),
                (160.0, 420.0),
                (320.0, 420.0),
                (480.0, 420.0),
                (640.0, 420.0),
                (110.0, 1200.0),
                (210.0, 1200.0),
                (270.0, 1200.0),
                (370.0, 1200.0),
                (430.0, 1200.0),
                (530.0, 1200.0),
            ];
            let mut xml = String::from("<osm version='0.6'>");
            for (index, (x, y)) in positions.iter().enumerate() {
                let id = index + 1;
                let (lat, lon) = ll(*x, *y);
                let tags = match id {
                    // 2: tagged but no POI icon. 3: POI with a rendered icon.
                    2 => "<tag k='foo' v='bar'/>",
                    3 => "<tag k='amenity' v='cafe'/>",
                    // 7: tagged multiway. 8: tagged selected.
                    7 | 8 => "<tag k='foo' v='bar'/>",
                    _ => "",
                };
                xml.push_str(&format!(
                    "<node id='{id}' lat='{lat:.10}' lon='{lon:.10}'>{tags}</node>"
                ));
            }
            let mut way_id = 100;
            for node in [5, 6, 7] {
                for dummy in [if node == 5 { 9 } else if node == 6 { 11 } else { 13 },
                              if node == 5 { 10 } else if node == 6 { 12 } else { 14 }] {
                    xml.push_str(&format!(
                        "<way id='{way_id}'><nd ref='{node}'/><nd ref='{dummy}'/><tag k='highway' v='footway'/></way>"
                    ));
                    way_id += 1;
                }
            }
            xml.push_str("</osm>");
            let data = parse_str(&xml);
            let mut selection = Selection::default();
            selection.set_many([
                PrimitiveRef::Node(4),
                PrimitiveRef::Node(6),
                PrimitiveRef::Node(8),
            ]);
            let vertices = painted_vertices(&view, &data, &selection, r);
            let center = |x: f32, y: f32| view.lat_lon_at(r, pos2(x, y));
            let screen = |x: f32, y: f32| {
                let (lat, lon) = center(x, y);
                view.screen_pos(r, lat, lon)
            };
            let assert_extent = |x: f32, y: f32, color: Color32, expected: f32, label: &str| {
                let pos = screen(x, y);
                let (dx, dy) = marker_extent(&vertices, pos, color, 20.0)
                    .unwrap_or_else(|| panic!("zoom {zoom}: no {label} marker at {pos:?}"));
                // Both axes are the full outer square size / 2 (no growth
                // beyond z17).
                assert!(
                    (dx - expected / 2.0).abs() <= 0.35
                        && (dy - expected / 2.0).abs() <= 0.35,
                    "zoom {zoom}: {label} is {:.2}x{:.2}, expected {expected}x{expected}",
                    dx * 2.0,
                    dy * 2.0
                );
            };
            // 1: untagged ordinary -> unfilled 5x5 yellow outline.
            assert_extent(160.0, 180.0, NODE_STROKE_COLOR, 5.0, "untagged");
            // 2: tagged no POI -> cyan filled 5x5.
            assert_extent(320.0, 180.0, Color32::from_rgb(0, 255, 255), 5.0, "tagged");
            assert!(
                marker_extent(&vertices, screen(320.0, 180.0), NODE_STROKE_COLOR, 20.0).is_none(),
                "zoom {zoom}: a tagged node is filled cyan, not outlined yellow"
            );
            // 3: POI -> fixed 16x16 icon and no cyan marker square.
            let poi = screen(480.0, 180.0);
            let (dx, dy) = icon_box(&vertices, &view, r, center(480.0, 180.0).0, center(480.0, 180.0).1);
            assert!(
                dx <= 8.5 && dy <= 8.5 && dx >= 7.0 && dy >= 7.0,
                "zoom {zoom}: POI icon escaped its fixed 16x16 box: {dx} x {dy}"
            );
            assert!(
                marker_extent(&vertices, poi, Color32::from_rgb(0, 255, 255), 20.0).is_none(),
                "zoom {zoom}: a POI must not get a cyan square"
            );
            // 4: selected -> red fill + outline, ordinary 5x5 size.
            assert_extent(640.0, 180.0, NODE_SELECTED_FILL, 5.0, "selected red fill");
            assert!(
                marker_extent(&vertices, screen(640.0, 180.0), NODE_STROKE_COLOR, 20.0).is_none(),
                "zoom {zoom}: selection replaces the yellow outline with the red selected fill"
            );
            // 5: multiway -> 7x7 unfilled outline.
            assert_extent(160.0, 420.0, NODE_STROKE_COLOR, 7.0, "multiway");
            // 6: selected + multiway -> 7x7 red fill + outline.
            assert_extent(320.0, 420.0, NODE_SELECTED_FILL, 7.0, "selected multiway red fill");
            // 7: tagged + multiway -> 7x7 cyan fill.
            assert_extent(480.0, 420.0, Color32::from_rgb(0, 255, 255), 7.0, "tagged multiway");
            // 8: tagged + selected -> selected red wins over cyan, 5x5.
            assert_extent(640.0, 420.0, NODE_SELECTED_FILL, 5.0, "tagged selected red fill");
            assert!(
                marker_extent(&vertices, screen(640.0, 420.0), Color32::from_rgb(0, 255, 255), 20.0)
                    .is_none(),
                "zoom {zoom}: selection overrides the cyan tagged fill"
            );
        }
    }

    #[test]
    fn way_simplification_is_disabled_where_nodes_are_visible() {
        // The distance-merge in screen_way and Douglas-Peucker both stay off
        // from z16 up; below z16 the far-zoom budget optimization still runs.
        assert!(NODE_DOT_HIDDEN_ZOOM == 16.0);
        let way = "<osm version='0.6'>
               <node id='1' lat='0' lon='0'/>
               <node id='2' lat='0' lon='0.000001'/>
               <node id='3' lat='0' lon='0.002'/>
               <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/></way>
             </osm>";
        let data = parse_str(way);
        let mut view = MapView::default();
        let r = rect();
        view.center_lat = 0.0;
        view.center_lon = 0.001;
        for (zoom, expected_points) in [(14.0, 2), (15.0, 2), (16.0, 3), (17.0, 3), (19.0, 3), (20.0, 3)] {
            view.zoom = 2f64.powf(zoom) * 256.0 / 360.0;
            view.set_adaptive_level(crate::adaptive::Level::Coarse);
            view.paint(&painter(), r, &data, &Selection::default(), None, None);
            let stats = view.last_stats();
            assert_eq!(
                stats.way_points, expected_points,
                "zoom {zoom}: way vertices must be simplified only below z16"
            );
        }
    }
}
