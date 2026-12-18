//! Per-frame vertex budget for the map paint path.
//!
//! egui aggregates every shape of a frame into one vertex buffer, so a frame
//! that draws a whole large download at once can exceed wgpu's 256 MiB buffer
//! limit (the owner crash: ~273 MB of `egui_vertex_buffer`). This module keeps
//! the map paint path bounded by design:
//!
//! - [`VERTEX_BYTES`] is the real stride of [`egui::epaint::Vertex`], so the
//!   vertex budget is derived from the buffer limit instead of guessed.
//! - The `*_cost` functions are conservative over-estimates of what the
//!   tessellator emits for the shapes the map paints (unit-tested against a
//!   real egui tessellation); the map charges them before handing a shape to
//!   egui.
//! - [`Plan`] degrades a frame in a fixed priority order (geometry
//!   simplification, then minor primitives, then caps, then whole categories)
//!   until the estimated cost fits. Labels have their own pool and survive
//!   every stage that still draws their primitive: text is what makes the map
//!   readable, so it is not the first thing sacrificed.
//! - [`FrameBudget`] is the hard stop: nothing is drawn past it even when the
//!   estimate was wrong.

/// Bytes per egui vertex: `pos` (8) + `uv` (8) + `color` (4).
pub const VERTEX_BYTES: usize = std::mem::size_of::<egui::epaint::Vertex>();

/// The wgpu buffer limit that produced the owner crash (256 MiB).
pub const MAX_BUFFER_BYTES: usize = 256 * 1024 * 1024;

/// Vertices the 256 MiB vertex buffer can hold at [`VERTEX_BYTES`] each.
#[cfg(test)]
pub const MAX_BUFFER_VERTICES: usize = MAX_BUFFER_BYTES / VERTEX_BYTES;

/// The map's share of one frame: 8 M vertices = 160 MB, leaving ~96 MiB of
/// the 256 MiB buffer for the rest of the egui frame (docks, text, menus) and
/// for the index buffer.
pub const FRAME_VERTEX_BUDGET: usize = 8_000_000;

// ---------------------------------------------------------------------------
// Cost model
// ---------------------------------------------------------------------------

/// Conservative vertex count of an open polyline with `points` points.
///
/// epaint expands each point into two stroke sides with feathering, so a
/// closed loop costs about 4 vertices per point; open lines add caps.
pub fn line_cost(points: usize) -> usize {
    if points < 2 {
        0
    } else {
        4 * points + 8
    }
}

/// Number of segments epaint uses for a circle of `radius`.
pub fn circle_segments(radius: f32) -> usize {
    if radius <= 2.0 {
        8
    } else if radius <= 5.0 {
        16
    } else if radius < 18.0 {
        32
    } else if radius < 50.0 {
        64
    } else {
        128
    }
}

/// Conservative vertex count of a circle (fill plus an optional stroke).
pub fn circle_cost(radius: f32) -> usize {
    6 * circle_segments(radius) + 8
}

/// Conservative vertex count of one text run: a quad per non-whitespace
/// glyph.
pub fn text_cost(text: &str) -> usize {
    4 * text.chars().filter(|c| !c.is_whitespace()).count()
}

/// Conservative vertex count of a convex polygon (fill plus stroke).
pub fn polygon_cost(points: usize) -> usize {
    if points < 3 {
        0
    } else {
        4 * points + 8
    }
}

/// Vertex count of an already-built mesh.
pub fn mesh_cost(vertices: usize) -> usize {
    vertices
}

/// Conservative vertex count of one parsed SVG icon.
pub fn icon_cost(shape: &crate::svg::IconShape) -> usize {
    let strokes: usize = shape
        .strokes
        .iter()
        .map(|stroke| line_cost(stroke.points.len()))
        .sum();
    let texts: usize = shape.texts.iter().map(|text| text_cost(&text.text)).sum();
    shape.mesh.vertices.len() + strokes + texts
}

// ---------------------------------------------------------------------------
// Per-layer accounting
// ---------------------------------------------------------------------------

/// Which kind of map layer a shape belongs to, for the `--bench-vertices`
/// report and the per-pool budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    AreaFill,
    AreaLine,
    AreaLabel,
    WayFill,
    WayLine,
    WayLabel,
    NodeSymbol,
    NodeLabel,
}

impl Layer {
    pub const ALL: [Self; 8] = [
        Self::AreaFill,
        Self::AreaLine,
        Self::AreaLabel,
        Self::WayFill,
        Self::WayLine,
        Self::WayLabel,
        Self::NodeSymbol,
        Self::NodeLabel,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::AreaFill => "areas",
            Self::AreaLine => "area-lines",
            Self::AreaLabel => "area-labels",
            Self::WayFill => "way-fills",
            Self::WayLine => "way-lines",
            Self::WayLabel => "way-labels",
            Self::NodeSymbol => "nodes",
            Self::NodeLabel => "node-labels",
        }
    }

    /// The budget pool this layer draws from.
    pub fn pool(self) -> Pool {
        match self {
            Self::AreaFill | Self::AreaLine => Pool::Areas,
            Self::WayFill | Self::WayLine => Pool::Ways,
            Self::NodeSymbol => Pool::Nodes,
            Self::AreaLabel | Self::WayLabel | Self::NodeLabel => Pool::Labels,
        }
    }
}

/// The four independent allowances of one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pool {
    Areas,
    Ways,
    Nodes,
    Labels,
}

impl Pool {
    const COUNT: usize = 4;
}

/// Shapes and vertices emitted for one layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayerCost {
    pub shapes: usize,
    pub vertices: usize,
}

impl LayerCost {
    pub fn add(&mut self, shapes: usize, vertices: usize) {
        self.shapes += shapes;
        self.vertices += vertices;
    }
}

/// The per-layer vertex breakdown of one painted frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VertexStats {
    layers: [LayerCost; Layer::ALL.len()],
}

impl VertexStats {
    pub fn get(&self, layer: Layer) -> LayerCost {
        self.layers[layer as usize]
    }

    pub fn record(&mut self, layer: Layer, shapes: usize, vertices: usize) {
        self.layers[layer as usize].add(shapes, vertices);
    }

    pub fn total(&self) -> LayerCost {
        self.layers.iter().fold(LayerCost::default(), |mut total, cost| {
            total.add(cost.shapes, cost.vertices);
            total
        })
    }

    pub fn vertices(&self) -> usize {
        self.layers.iter().map(|cost| cost.vertices).sum()
    }

}

/// What the budget refused to draw.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Dropped {
    pub shapes: usize,
    pub vertices: usize,
}

impl Dropped {
    pub fn add(&mut self, shapes: usize, vertices: usize) {
        self.shapes += shapes;
        self.vertices += vertices;
    }

    pub fn is_empty(&self) -> bool {
        self.shapes == 0
    }
}

/// One frame's hard vertex allowance, shared by every data layer painted in
/// the frame.
#[derive(Clone, Copy, Debug)]
pub struct FrameBudget {
    pub limit: usize,
    pub used: usize,
}

impl FrameBudget {
    pub fn new(limit: usize) -> Self {
        Self { limit, used: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.limit.saturating_sub(self.used)
    }
}

impl Default for FrameBudget {
    fn default() -> Self {
        Self::new(FRAME_VERTEX_BUDGET)
    }
}

/// Pools a pool may borrow unused allowance from, in preference order.
///
/// Areas are painted first and get no donors. Ways may use the area slack and,
/// when that is gone, the node reserve (a road is worth more than a decoration).
/// Nodes may use whatever areas and ways left. Labels stay hard.
fn donor_pools(pool: Pool) -> &'static [Pool] {
    match pool {
        Pool::Ways => &[Pool::Areas, Pool::Nodes],
        Pool::Nodes => &[Pool::Areas, Pool::Ways],
        Pool::Areas | Pool::Labels => &[],
    }
}

/// Per-pool bookkeeping inside one painted layer.
struct PoolUse {
    limit: usize,
    used: usize,
    /// Allowance handed to a later pool that ran short.
    lent: usize,
    dropped: Dropped,
}

/// Charges one layer's shapes against the plan's pools and the shared frame
/// budget. A charge that does not fit is refused (and counted) so the caller
/// can skip the whole shape instead of overflowing the vertex buffer.
pub struct Charge<'a> {
    shared: &'a mut FrameBudget,
    pools: [PoolUse; Pool::COUNT],
    stats: VertexStats,
    /// At full detail the whole scene was planned to fit, so a pool is a
    /// planning target rather than a hard cap: a shape whose estimate was a
    /// few vertices short may borrow from the shared frame budget. Degraded
    /// plans keep the pools hard so their degradation order holds.
    soft_pools: bool,
}

impl<'a> Charge<'a> {
    pub fn new(plan: &Plan, shared: &'a mut FrameBudget) -> Self {
        let pool = |limit: usize| PoolUse {
            limit,
            used: 0,
            lent: 0,
            dropped: Dropped::default(),
        };
        Self {
            shared,
            pools: [
                pool(plan.area_allowance),
                pool(plan.way_allowance),
                pool(plan.node_allowance),
                pool(plan.label_allowance),
            ],
            stats: VertexStats::default(),
            soft_pools: plan.detail == Detail::Full,
        }
    }

    /// Charges `vertices` for a shape of `layer`; returns whether it fits.
    ///
    /// The pools are a priority split, not a fence: a dense node layer must
    /// not starve the ways while the area or node allowance sits idle, so a
    /// way may borrow slack from the area and node pools. Borrowed slack is
    /// marked as lent and cannot be spent twice. Labels keep their hard
    /// allowance because they are painted per category and a zero label
    /// allowance means the plan turned labels off.
    pub fn charge(&mut self, layer: Layer, vertices: usize) -> bool {
        let index = layer.pool() as usize;
        let own_slack = self.pools[index]
            .limit
            .saturating_sub(self.pools[index].used + self.pools[index].lent);
        let donor_slack: usize = donor_pools(layer.pool())
            .iter()
            .map(|&donor| {
                let pool = &self.pools[donor as usize];
                pool.limit.saturating_sub(pool.used + pool.lent)
            })
            .sum();
        let over_pool = vertices > own_slack + donor_slack;
        if (over_pool && !self.soft_pools) || self.shared.remaining() < vertices {
            self.pools[index].dropped.add(1, vertices);
            return false;
        }
        if vertices > own_slack {
            let mut needed = vertices - own_slack;
            for &donor in donor_pools(layer.pool()) {
                let pool = &mut self.pools[donor as usize];
                let slack = pool.limit.saturating_sub(pool.used + pool.lent);
                let take = needed.min(slack);
                pool.lent += take;
                needed -= take;
                if needed == 0 {
                    break;
                }
            }
        }
        self.pools[index].used += vertices;
        self.shared.used += vertices;
        self.stats.record(layer, 1, vertices);
        true
    }

    /// Charges against the shared frame budget only. Selection and hover
    /// overlays are not part of the data scene, so the category pools must not
    /// starve them; the frame limit still applies.
    pub fn charge_overlay(&mut self, layer: Layer, vertices: usize) -> bool {
        if self.shared.remaining() < vertices {
            let pool = &mut self.pools[layer.pool() as usize];
            pool.dropped.add(1, vertices);
            return false;
        }
        self.shared.used += vertices;
        self.stats.record(layer, 1, vertices);
        true
    }

    pub fn stats(&self) -> VertexStats {
        self.stats
    }

    /// The shared frame limit this charge draws from.
    pub fn limit(&self) -> usize {
        self.shared.limit
    }

    pub fn dropped(&self) -> Dropped {
        self.pools.iter().fold(Dropped::default(), |mut total, pool| {
            total.add(pool.dropped.shapes, pool.dropped.vertices);
            total
        })
    }

}

// ---------------------------------------------------------------------------
// Level of detail
// ---------------------------------------------------------------------------

/// What a frame's scene would cost at full detail, plus counts and the share
/// that belongs to minor primitives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SceneCost {
    pub areas: usize,
    pub area_count: usize,
    pub minor_areas: usize,
    pub area_labels: usize,
    pub ways: usize,
    pub way_count: usize,
    pub minor_ways: usize,
    pub way_labels: usize,
    pub nodes: usize,
    pub node_count: usize,
    pub node_labels: usize,
}

impl SceneCost {
    pub fn total(&self) -> usize {
        self.areas + self.area_labels + self.ways + self.way_labels + self.nodes + self.node_labels
    }

    /// The estimated cost when the frame is degraded to `detail`.
    pub fn estimate(&self, detail: Detail) -> usize {
        let mut total = 0;
        if detail.draws_areas() {
            let mut areas = self.areas;
            if !detail.draws_minor() {
                areas = areas.saturating_sub(self.minor_areas);
            }
            total += areas;
            total += self.area_labels;
        }
        if detail.draws_ways() {
            let mut ways = self.ways;
            if !detail.draws_minor() {
                ways = ways.saturating_sub(self.minor_ways);
            }
            ways = ways * detail.way_fraction() / 100;
            total += ways;
            total += self.way_labels;
        }
        if detail.draws_nodes() {
            total += self.nodes;
            total += self.node_labels;
        }
        total
    }
}

/// The degradation stage of a frame, in fixed priority order: each stage
/// applies everything the earlier ones did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Detail {
    /// Everything at full detail.
    #[default]
    Full,
    /// Way geometry simplified with a 2 px tolerance.
    Half,
    /// Way geometry simplified with a 4 px tolerance.
    Quarter,
    /// Minor ways and areas dropped.
    Major,
    /// Primitive counts capped by the per-pool allowances.
    Capped,
    /// Whole areas category dropped.
    AreasOff,
    /// Whole nodes category dropped (ways only).
    NodesOff,
    /// Nothing drawn.
    Nothing,
}

impl Detail {
    pub const LADDER: [Self; 5] =
        [Self::Full, Self::Half, Self::Quarter, Self::Major, Self::Capped];

    pub fn label(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Half => "half",
            Self::Quarter => "quarter",
            Self::Major => "major",
            Self::Capped => "capped",
            Self::AreasOff => "areas-off",
            Self::NodesOff => "nodes-off",
            Self::Nothing => "nothing",
        }
    }

    /// Labels have their own pool, so every stage that draws a primitive also
    /// draws its label when the pool allows it. Only `nothing` draws none.
    pub fn draws_labels(self) -> bool {
        self != Self::Nothing
    }

    pub fn draws_minor(self) -> bool {
        self < Self::Major
    }

    pub fn draws_areas(self) -> bool {
        self < Self::AreasOff
    }

    pub fn draws_nodes(self) -> bool {
        self < Self::NodesOff
    }

    pub fn draws_ways(self) -> bool {
        self != Self::Nothing
    }

    /// How much of the way geometry survives, in percent of its points.
    pub fn way_fraction(self) -> usize {
        match self {
            Self::Half | Self::Capped | Self::AreasOff | Self::NodesOff => 50,
            Self::Quarter | Self::Major => 25,
            Self::Full => 100,
            Self::Nothing => 0,
        }
    }

    /// Douglas-Peucker tolerance in screen points; zero keeps every point.
    pub fn simplify_tolerance(self) -> f32 {
        match self {
            Self::Half => 2.0,
            Self::Quarter | Self::Major | Self::Capped | Self::AreasOff | Self::NodesOff => 4.0,
            Self::Full | Self::Nothing => 0.0,
        }
    }
}

/// Per-pool shares of the budget at the [`Detail::Capped`] stage.
const CAPPED_SHARES: [(Pool, usize); 4] =
    [(Pool::Areas, 26), (Pool::Ways, 56), (Pool::Nodes, 10), (Pool::Labels, 8)];

/// The concrete decisions taken for one painted layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub detail: Detail,
    pub area_allowance: usize,
    pub way_allowance: usize,
    pub node_allowance: usize,
    pub label_allowance: usize,
    pub area_cap: usize,
    pub way_cap: usize,
    pub node_cap: usize,
    pub draw_areas: bool,
    pub draw_ways: bool,
    pub draw_nodes: bool,
}

impl Plan {
    /// Chooses the mildest [`Detail`] whose estimate fits `budget`.
    pub fn for_scene(scene: &SceneCost, budget: usize) -> Self {
        for detail in Detail::LADDER {
            if detail == Detail::Capped {
                break;
            }
            if scene.estimate(detail) <= budget {
                return Self::at(detail, scene, budget);
            }
        }
        Self::capped(scene, budget)
    }

    fn at(detail: Detail, scene: &SceneCost, budget: usize) -> Self {
        let mut area = 0;
        let mut way = 0;
        let mut node = 0;
        let mut label = 0;
        if detail.draws_areas() {
            area = if detail.draws_minor() {
                scene.areas
            } else {
                scene.areas.saturating_sub(scene.minor_areas)
            };
            label += scene.area_labels;
        }
        if detail.draws_ways() {
            let mut ways = scene.ways;
            if !detail.draws_minor() {
                ways = ways.saturating_sub(scene.minor_ways);
            }
            way = ways * detail.way_fraction() / 100;
            label += scene.way_labels;
        }
        if detail.draws_nodes() {
            node = scene.nodes;
            label += scene.node_labels;
        }
        let plan = Self {
            detail,
            area_allowance: area,
            way_allowance: way,
            node_allowance: node,
            label_allowance: label,
            area_cap: scene.area_count,
            way_cap: scene.way_count,
            node_cap: scene.node_count,
            draw_areas: detail.draws_areas(),
            draw_ways: detail.draws_ways(),
            draw_nodes: detail.draws_nodes(),
        };
        debug_assert!(
            plan.allowance_total() <= budget,
            "a fitting plan over-allocates the budget"
        );
        plan
    }

    /// The last resort: split the budget by pool share and cap every category.
    /// A category whose share cannot hold even its average primitive is
    /// dropped whole rather than drawn partially forever.
    fn capped(scene: &SceneCost, budget: usize) -> Self {
        let mut plan = Self {
            detail: Detail::Capped,
            area_allowance: 0,
            way_allowance: 0,
            node_allowance: 0,
            label_allowance: 0,
            area_cap: 0,
            way_cap: 0,
            node_cap: 0,
            draw_areas: true,
            draw_ways: true,
            draw_nodes: true,
        };
        for (pool, share) in CAPPED_SHARES {
            let allowance = budget * share / 100;
            match pool {
                Pool::Areas => plan.area_allowance = allowance,
                Pool::Ways => plan.way_allowance = allowance,
                Pool::Nodes => plan.node_allowance = allowance,
                Pool::Labels => plan.label_allowance = allowance,
            }
        }
        // Caps are how many average primitives fit in each allowance. Ways are
        // simplified at this stage, so cap against the simplified cost.
        let average = |cost: usize, count: usize| if count == 0 { 0 } else { cost / count };
        let simplified_way =
            scene.ways * Detail::Capped.way_fraction() / 100;
        plan.area_cap = plan.area_allowance / average(scene.areas, scene.area_count).max(1);
        plan.way_cap = plan.way_allowance / average(simplified_way, scene.way_count).max(1);
        plan.node_cap = plan.node_allowance / average(scene.nodes, scene.node_count).max(1);
        // Drop a whole category when its share cannot hold even one average
        // primitive: a partial sliver of a category is not worth the budget.
        if scene.area_count > 0 && plan.area_cap == 0 {
            plan.draw_areas = false;
            plan.area_allowance = 0;
        }
        if scene.node_count > 0 && plan.node_cap == 0 {
            plan.draw_nodes = false;
            plan.node_allowance = 0;
        }
        if scene.way_count > 0 && plan.way_cap == 0 {
            plan.draw_ways = false;
            plan.way_allowance = 0;
        }
        if !plan.draw_ways && !plan.draw_areas && !plan.draw_nodes {
            plan.detail = Detail::Nothing;
            plan.label_allowance = 0;
        }
        plan
    }

    pub fn allowance_total(&self) -> usize {
        self.area_allowance + self.way_allowance + self.node_allowance + self.label_allowance
    }

    /// Tightens this plan to the adaptive detail level. The level can only
    /// remove allowance, never add it, so the vertex budget stays the hard
    /// cap; the paint path also skips the corresponding shapes. Node dots are
    /// never removed: they are the editing primitives.
    pub fn apply_adaptive(&mut self, level: crate::adaptive::Level) {
        if level.hides_labels() {
            self.label_allowance = 0;
        }
    }
}

/// Douglas-Peucker simplification of a screen-space polyline: keeps the
/// endpoints and every point further than `tolerance` from the simplified
/// chord. `tolerance <= 0` returns the input unchanged.
pub fn simplify_points(points: &[egui::Pos2], tolerance: f32) -> Vec<egui::Pos2> {
    if tolerance <= 0.0 || points.len() <= 2 {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0usize, points.len() - 1)];
    while let Some((first, last)) = stack.pop() {
        if last <= first + 1 {
            continue;
        }
        let (a, b) = (points[first], points[last]);
        let mut farthest = 0.0f32;
        let mut index = first;
        for (offset, point) in points[first + 1..last].iter().enumerate() {
            let distance = distance_to_segment(*point, a, b);
            if distance > farthest {
                farthest = distance;
                index = first + 1 + offset;
            }
        }
        if farthest > tolerance {
            keep[index] = true;
            stack.push((first, index));
            stack.push((index, last));
        }
    }
    points
        .iter()
        .zip(keep)
        .filter_map(|(point, keep)| keep.then_some(*point))
        .collect()
}

fn distance_to_segment(point: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let length_sq = ab.length_sq();
    if length_sq <= f32::EPSILON {
        return point.distance(a);
    }
    let t = ((point - a).dot(ab) / length_sq).clamp(0.0, 1.0);
    point.distance(a + ab * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene() -> SceneCost {
        SceneCost {
            areas: 1_000,
            area_count: 10,
            minor_areas: 200,
            area_labels: 100,
            ways: 4_000,
            way_count: 100,
            minor_ways: 1_000,
            way_labels: 1_000,
            nodes: 1_000,
            node_count: 100,
            node_labels: 500,
        }
    }

    #[test]
    fn vertex_stride_is_twenty_bytes() {
        assert_eq!(VERTEX_BYTES, 20);
        assert_eq!(MAX_BUFFER_VERTICES, 13_421_772);
        assert!(FRAME_VERTEX_BUDGET < MAX_BUFFER_VERTICES);
        assert!(FRAME_VERTEX_BUDGET * VERTEX_BYTES <= MAX_BUFFER_BYTES * 3 / 5);
    }

    /// Tessellates whatever `draw` paints through a real egui context and
    /// returns the vertex count of the produced meshes.
    fn tessellated_vertices(draw: impl FnOnce(&egui::Painter)) -> usize {
        let ctx = egui::Context::default();
        let mut draw = Some(draw);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            if let Some(draw) = draw.take() {
                draw(&ui.painter().clone());
            }
        });
        // The headless context has no renderer to upload the font atlas to.
        output.textures_delta.clear();
        ctx.tessellate(output.shapes, 1.0)
            .iter()
            .map(|primitive| match &primitive.primitive {
                egui::epaint::Primitive::Mesh(mesh) => mesh.vertices.len(),
                egui::epaint::Primitive::Callback(_) | egui::epaint::Primitive::Clear(_) => 0,
            })
            .sum()
    }

    #[test]
    fn line_estimate_covers_the_tessellator() {
        for points in [2usize, 3, 8, 50] {
            let line: Vec<egui::Pos2> = (0..points)
                .map(|i| egui::pos2(i as f32 * 3.0, (i as f32 * 7.0).sin() * 4.0))
                .collect();
            let actual = tessellated_vertices(|painter| {
                painter.add(egui::Shape::line(
                    line,
                    egui::Stroke::new(2.0, egui::Color32::RED),
                ));
            });
            assert!(
                line_cost(points) >= actual,
                "line of {points} points: estimate {} < actual {actual}",
                line_cost(points)
            );
        }
    }

    #[test]
    fn circle_estimate_covers_the_tessellator() {
        for radius in [1.0f32, 2.5, 4.0, 7.5, 20.0] {
            let actual = tessellated_vertices(|painter| {
                painter.circle_filled(egui::pos2(20.0, 20.0), radius, egui::Color32::RED);
            });
            assert!(
                circle_cost(radius) >= actual,
                "circle r {radius}: estimate {} < actual {actual}",
                circle_cost(radius)
            );
        }
    }

    #[test]
    fn text_estimate_covers_the_tessellator() {
        for text in ["A", "Hallo Welt", "Liechtenstein"] {
            let actual = tessellated_vertices(|painter| {
                painter.text(
                    egui::pos2(10.0, 20.0),
                    egui::Align2::LEFT_TOP,
                    text,
                    egui::FontId::proportional(12.0),
                    egui::Color32::WHITE,
                );
            });
            assert!(
                text_cost(text) >= actual,
                "text {text:?}: estimate {} < actual {actual}",
                text_cost(text)
            );
        }
    }

    #[test]
    fn polygon_estimate_covers_the_tessellator() {
        for points in [3usize, 5, 12] {
            let polygon: Vec<egui::Pos2> = (0..points)
                .map(|i| {
                    let angle = i as f32 / points as f32 * std::f32::consts::TAU;
                    egui::pos2(20.0 + angle.cos() * 10.0, 20.0 + angle.sin() * 10.0)
                })
                .collect();
            let actual = tessellated_vertices(|painter| {
                painter.add(egui::Shape::convex_polygon(
                    polygon,
                    egui::Color32::RED,
                    egui::Stroke::new(1.0, egui::Color32::BLACK),
                ));
            });
            assert!(
                polygon_cost(points) >= actual,
                "polygon of {points}: estimate {} < actual {actual}",
                polygon_cost(points)
            );
        }
    }

    #[test]
    fn the_ladder_degrades_in_the_documented_order() {
        let scene = scene();
        assert_eq!(scene.total(), 7_600);
        // Just over the full cost: geometry is simplified; the labels stay.
        let half = Plan::for_scene(&scene, 7_500);
        assert_eq!(half.detail, Detail::Half);
        assert_eq!(half.label_allowance, 1_600, "every label survives");
        assert_eq!(Plan::for_scene(&scene, 5_600).detail, Detail::Half);
        assert_eq!(Plan::for_scene(&scene, 5_500).detail, Detail::Quarter);
        assert_eq!(Plan::for_scene(&scene, 4_600).detail, Detail::Quarter);
        assert_eq!(Plan::for_scene(&scene, 4_500).detail, Detail::Major);
        assert_eq!(Plan::for_scene(&scene, 4_150).detail, Detail::Major);
        // Nothing left but the caps, then whole categories.
        let capped = Plan::for_scene(&scene, 4_000);
        assert_eq!(capped.detail, Detail::Capped);
        assert!(capped.label_allowance > 0, "capped still reserves labels");
        assert_eq!(Plan::for_scene(&scene, 0).detail, Detail::Nothing);
    }

    #[test]
    fn adaptive_levels_tighten_the_plan_but_never_widen_it() {
        let scene = scene();
        let full = Plan::for_scene(&scene, 1_000_000);
        assert_eq!(full.detail, Detail::Full);
        for level in [
            crate::adaptive::Level::NoLabels,
            crate::adaptive::Level::NoMinor,
        ] {
            let mut plan = full;
            plan.apply_adaptive(level);
            assert!(plan.allowance_total() <= full.allowance_total());
            assert!(plan.area_allowance <= full.area_allowance);
            assert!(plan.way_allowance <= full.way_allowance);
            assert!(plan.node_allowance <= full.node_allowance);
            assert!(plan.label_allowance <= full.label_allowance);
            // Node dots are editing primitives: no level removes them.
            assert_eq!(plan.node_allowance, full.node_allowance);
            assert_eq!(plan.node_cap, full.node_cap);
            assert!(plan.draw_nodes);
        }
        let mut labels = full;
        labels.apply_adaptive(crate::adaptive::Level::NoLabels);
        assert_eq!(labels.label_allowance, 0);
        assert_eq!(labels.node_allowance, full.node_allowance);
        // The budget plan itself is unchanged by the adaptive level: the
        // hard cap still comes from the vertex budget.
        let mut lowest = full;
        lowest.apply_adaptive(crate::adaptive::Level::NoMinor);
        assert_eq!(lowest.detail, full.detail);
    }

    #[test]
    fn degradation_is_monotonic_in_the_budget() {
        let scene = scene();
        let mut last = Detail::Full;
        for budget in (0..=8_000).rev().step_by(250) {
            let plan = Plan::for_scene(&scene, budget);
            assert!(
                plan.detail >= last,
                "budget {budget}: {} went backwards from {}",
                plan.detail.label(),
                last.label()
            );
            last = plan.detail;
            assert!(
                plan.allowance_total() <= budget.max(scene.total()),
                "budget {budget}: allowances {} exceed the budget",
                plan.allowance_total()
            );
        }
    }

    #[test]
    fn labels_survive_geometry_degradation_and_minor_goes_before_caps() {
        let scene = scene();
        let plan = Plan::for_scene(&scene, 7_500);
        assert!(plan.detail.draws_labels());
        assert_eq!(plan.label_allowance, 1_600);
        assert!(plan.detail.draws_ways());
        assert!(plan.detail.draws_minor(), "minor goes after simplification");
        let plan = Plan::for_scene(&scene, 4_500);
        assert!(plan.detail.draws_labels());
        assert_eq!(plan.detail.simplify_tolerance(), 4.0);
        assert!(!plan.detail.draws_minor());
        let plan = Plan::for_scene(&scene, 4_000);
        assert_eq!(plan.detail, Detail::Capped);
        assert!(plan.allowance_total() <= 4_000);
    }

    #[test]
    fn the_capped_stage_drops_whole_categories_rather_than_overflowing() {
        // One enormous area: even a quarter of it cannot fit the area share,
        // so the whole category goes instead of painting a sliver forever.
        let scene = SceneCost {
            areas: 10_000_000,
            area_count: 1,
            ..Default::default()
        };
        let plan = Plan::for_scene(&scene, 1_000);
        assert_eq!(plan.detail, Detail::Capped);
        assert!(!plan.draw_areas);
        assert_eq!(plan.area_allowance, 0);
        assert!(plan.allowance_total() <= 1_000);

        // Every category too big for its share: nothing is left to draw.
        let scene = SceneCost {
            areas: 10_000_000,
            area_count: 1,
            ways: 10_000_000,
            way_count: 1,
            nodes: 10_000_000,
            node_count: 1,
            ..Default::default()
        };
        let plan = Plan::for_scene(&scene, 1_000);
        assert_eq!(plan.detail, Detail::Nothing);
        assert!(!plan.draw_areas && !plan.draw_ways && !plan.draw_nodes);
        assert_eq!(plan.allowance_total(), 0);
    }

    #[test]
    fn charge_refuses_shapes_past_the_pool_and_the_frame() {
        let plan = Plan {
            detail: Detail::Capped,
            area_allowance: 100,
            way_allowance: 200,
            node_allowance: 50,
            label_allowance: 0,
            area_cap: 1,
            way_cap: 2,
            node_cap: 1,
            draw_areas: true,
            draw_ways: true,
            draw_nodes: true,
        };
        let mut frame = FrameBudget::new(400);
        let mut charge = Charge::new(&plan, &mut frame);
        assert!(charge.charge(Layer::AreaFill, 100));
        assert!(!charge.charge(Layer::AreaFill, 1), "area pool is full");
        assert!(charge.charge(Layer::WayLine, 120));
        assert!(charge.charge(Layer::WayLine, 80));
        // The node reserve is the last thing a way may borrow.
        assert!(charge.charge(Layer::WayLine, 50), "ways borrow node slack");
        assert!(!charge.charge(Layer::WayLine, 1), "way pool is full");
        assert!(!charge.charge(Layer::NodeLabel, 10), "no label allowance");
        assert!(!charge.charge(Layer::NodeSymbol, 1), "node reserve was lent");
        assert_eq!(charge.stats().vertices(), 350);
        assert_eq!(charge.dropped().shapes, 4);
        // The frame is the final cut even when a pool would allow more.
        assert!(!charge.charge(Layer::AreaLine, 51));
        drop(charge);
        assert_eq!(frame.used, 350);
        assert_eq!(frame.remaining(), 50);
    }

    #[test]
    fn a_full_plan_lets_a_short_pool_borrow_from_the_frame() {
        // At full detail the scene was planned to fit, so a pool estimate
        // that was a few vertices short may borrow from the frame budget.
        let scene = scene();
        let mut frame = FrameBudget::new(100_000);
        let plan = Plan::for_scene(&scene, 100_000);
        assert_eq!(plan.detail, Detail::Full);
        let mut charge = Charge::new(&plan, &mut frame);
        assert!(charge.charge(Layer::WayLine, plan.way_allowance + 1));
        assert_eq!(charge.dropped().shapes, 0);
        // The frame stays the hard stop.
        assert!(!charge.charge(Layer::WayLine, 100_000));
        drop(charge);

        // A degraded plan still lets a way use slack the area pool did not
        // need, but the frame budget remains the final stop.
        let mut frame = FrameBudget::new(2_900);
        let plan = Plan::for_scene(&scene, 2_900);
        assert_ne!(plan.detail, Detail::Full);
        let mut charge = Charge::new(&plan, &mut frame);
        assert!(charge.charge(Layer::AreaFill, plan.area_allowance));
        assert!(charge.charge(Layer::WayLine, plan.way_allowance));
        assert!(!charge.charge(Layer::WayLine, usize::MAX / 2));
    }

    #[test]
    fn ways_borrow_area_then_node_slack() {
        let plan = Plan {
            detail: Detail::Capped,
            area_allowance: 100,
            way_allowance: 10,
            node_allowance: 10,
            label_allowance: 0,
            area_cap: 1,
            way_cap: 2,
            node_cap: 1,
            draw_areas: true,
            draw_ways: true,
            draw_nodes: true,
        };
        let mut frame = FrameBudget::new(1_000);
        let mut charge = Charge::new(&plan, &mut frame);
        // The area pool is painted first but uses nothing.
        assert!(charge.charge(Layer::WayLine, 50), "ways borrow area slack");
        assert!(charge.charge(Layer::WayLine, 60), "the rest of the slack");
        // Area slack is spent; the way may still use the node reserve.
        assert!(charge.charge(Layer::WayLine, 5), "then the node reserve");
        // The node pool keeps what was not lent.
        assert!(charge.charge(Layer::NodeSymbol, 5));
        assert!(!charge.charge(Layer::NodeSymbol, 1));
        assert_eq!(charge.stats().vertices(), 120);
        assert_eq!(charge.dropped().shapes, 1);
    }

    #[test]
    fn simplify_keeps_the_shape_within_the_tolerance() {
        let points = vec![
            egui::pos2(0.0, 0.0),
            egui::pos2(1.0, 0.2),
            egui::pos2(2.0, 0.1),
            egui::pos2(3.0, 3.0),
            egui::pos2(4.0, 0.0),
        ];
        assert_eq!(simplify_points(&points, 0.0), points);
        let simplified = simplify_points(&points, 1.0);
        assert_eq!(simplified.len(), 4, "{simplified:?}");
        assert_eq!(simplified[0], points[0]);
        assert_eq!(*simplified.last().unwrap(), *points.last().unwrap());
        assert!(simplify_points(&points, 10.0).len() == 2);
    }
}
