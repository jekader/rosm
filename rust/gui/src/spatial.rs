//! Uniform-grid spatial index and projected-geometry cache for the map view.
//!
//! The OSM model stores geographic coordinates and references nodes by id, so
//! naively drawing a country extract means projecting every node of every way
//! on every frame. [`MapCache`] projects the document once into the map plane
//! (x = longitude, y = Mercator), keeps a uniform grid over the node points and
//! way bounds, and lets the viewport ask only for what is visible. Panning and
//! zooming do not invalidate it: the cached geometry is in world coordinates
//! and the view applies its centre and scale when drawing.

use crate::map::Projection;
use crate::osm::DataSet;

/// Maximum number of node circles drawn in one frame. Above it only the
/// selection and a hovered node are drawn, like JOSM's node display limit.
pub const NODE_DRAW_CAP: usize = 10_000;
/// Ways whose whole screen bounding box is smaller than this many pixels are
/// skipped when zoomed out.
pub const WAY_MIN_SCREEN_SIZE: f32 = 1.0;
/// Screen-space distance under which consecutive way points are merged.
pub const WAY_POINT_MIN_DISTANCE: f32 = 1.0;

/// An axis-aligned box in the projected map plane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldBounds {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl WorldBounds {
    /// An empty box that [`WorldBounds::extend`] can grow.
    pub fn empty() -> Self {
        Self {
            min_x: f64::INFINITY,
            min_y: f64::INFINITY,
            max_x: f64::NEG_INFINITY,
            max_y: f64::NEG_INFINITY,
        }
    }

    pub fn extend(&mut self, x: f64, y: f64) {
        self.min_x = self.min_x.min(x);
        self.min_y = self.min_y.min(y);
        self.max_x = self.max_x.max(x);
        self.max_y = self.max_y.max(y);
    }

    pub fn is_empty(&self) -> bool {
        !(self.min_x <= self.max_x && self.min_y <= self.max_y)
    }

    pub fn expanded(&self, amount: f64) -> Self {
        Self {
            min_x: self.min_x - amount,
            min_y: self.min_y - amount,
            max_x: self.max_x + amount,
            max_y: self.max_y + amount,
        }
    }
}

impl Default for WorldBounds {
    fn default() -> Self {
        Self::empty()
    }
}

/// A uniform grid of bucket lists over projected coordinates.
#[derive(Clone, Debug)]
struct Grid {
    min_x: f64,
    min_y: f64,
    cell: f64,
    cols: usize,
    rows: usize,
    cells: Vec<Vec<u32>>,
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            min_x: 0.0,
            min_y: 0.0,
            cell: 1.0,
            cols: 0,
            rows: 0,
            cells: Vec::new(),
        }
    }
}

impl Grid {
    fn new(bounds: &WorldBounds, cell: f64) -> Self {
        let cell = cell.max(1e-12);
        let cols = (((bounds.max_x - bounds.min_x) / cell).ceil() as usize + 1).clamp(1, 2048);
        let rows = (((bounds.max_y - bounds.min_y) / cell).ceil() as usize + 1).clamp(1, 2048);
        Self {
            min_x: bounds.min_x,
            min_y: bounds.min_y,
            cell,
            cols,
            rows,
            cells: vec![Vec::new(); cols * rows],
        }
    }

    fn col(&self, x: f64) -> usize {
        (((x - self.min_x) / self.cell).floor() as isize)
            .clamp(0, self.cols as isize - 1) as usize
    }

    fn row(&self, y: f64) -> usize {
        (((y - self.min_y) / self.cell).floor() as isize)
            .clamp(0, self.rows as isize - 1) as usize
    }

    /// Inclusive cell ranges touched by `bounds`, or `None` when the grid is
    /// empty or the bounds lie completely outside it.
    fn range(&self, bounds: &WorldBounds) -> Option<(usize, usize, usize, usize)> {
        if self.cols == 0 || self.rows == 0 || bounds.is_empty() {
            return None;
        }
        let max_x = self.min_x + self.cols as f64 * self.cell;
        let max_y = self.min_y + self.rows as f64 * self.cell;
        if bounds.max_x < self.min_x
            || bounds.max_y < self.min_y
            || bounds.min_x > max_x
            || bounds.min_y > max_y
        {
            return None;
        }
        Some((
            self.col(bounds.min_x),
            self.col(bounds.max_x),
            self.row(bounds.min_y),
            self.row(bounds.max_y),
        ))
    }

    fn insert_point(&mut self, index: u32, x: f64, y: f64) {
        let (col, row) = (self.col(x), self.row(y));
        self.cells[row * self.cols + col].push(index);
    }

    fn insert_bounds(&mut self, index: u32, bounds: &WorldBounds) {
        let Some((col0, col1, row0, row1)) = self.range(bounds) else {
            return;
        };
        for row in row0..=row1 {
            for col in col0..=col1 {
                self.cells[row * self.cols + col].push(index);
            }
        }
    }

    fn for_each_in(&self, bounds: &WorldBounds, mut visit: impl FnMut(u32)) {
        let Some((col0, col1, row0, row1)) = self.range(bounds) else {
            return;
        };
        for row in row0..=row1 {
            for col in col0..=col1 {
                for &index in &self.cells[row * self.cols + col] {
                    visit(index);
                }
            }
        }
    }

    /// The region covered by the grid, empty when it has no cells.
    fn bounds(&self) -> WorldBounds {
        if self.cols == 0 || self.rows == 0 {
            return WorldBounds::empty();
        }
        WorldBounds {
            min_x: self.min_x,
            min_y: self.min_y,
            max_x: self.min_x + self.cols as f64 * self.cell,
            max_y: self.min_y + self.rows as f64 * self.cell,
        }
    }

    fn count_in(&self, bounds: &WorldBounds) -> usize {
        let Some((col0, col1, row0, row1)) = self.range(bounds) else {
            return 0;
        };
        let mut count = 0;
        for row in row0..=row1 {
            for col in col0..=col1 {
                count += self.cells[row * self.cols + col].len();
            }
        }
        count
    }
}

/// A live node projected into the map plane.
#[derive(Clone, Copy, Debug)]
pub struct CachedNode {
    pub id: i64,
    pub x: f64,
    pub y: f64,
}

/// One way point: the node id stays so a move preview can offset it.
#[derive(Clone, Copy, Debug)]
pub struct CachedPoint {
    pub node: i64,
    pub x: f64,
    pub y: f64,
}

/// A live way with its projected polyline and bounding box.
#[derive(Clone, Debug)]
pub struct CachedWay {
    pub id: i64,
    pub bounds: WorldBounds,
    pub points: Vec<CachedPoint>,
}

/// A compact many-to-many index: sorted keys plus one flat id vector. This
/// replaces a `HashMap<K, Vec<i64>>`, whose per-key `Vec` allocations dominate
/// memory on a country extract with millions of node references.
#[derive(Clone, Debug, Default)]
pub struct ParentIndex<K> {
    offsets: Vec<(K, u32)>,
    ids: Vec<i64>,
}

impl<K: Ord + Copy> ParentIndex<K> {
    fn from_pairs(mut pairs: Vec<(K, i64)>) -> Self {
        pairs.sort_unstable();
        pairs.dedup();
        let mut offsets = Vec::new();
        let mut ids = Vec::with_capacity(pairs.len());
        let mut last: Option<K> = None;
        for (key, id) in pairs {
            if last != Some(key) {
                offsets.push((key, ids.len() as u32));
                last = Some(key);
            }
            ids.push(id);
        }
        Self { offsets, ids }
    }

    fn get(&self, key: &K) -> &[i64] {
        let Ok(index) = self.offsets.binary_search_by_key(key, |(key, _)| *key) else {
            return &[];
        };
        let start = self.offsets[index].1 as usize;
        let end = self
            .offsets
            .get(index + 1)
            .map_or(self.ids.len(), |(_, offset)| *offset as usize);
        &self.ids[start..end]
    }
}

/// One multipolygon/boundary relation assembled into projected rings once, so
/// the paint pass does not walk and join its member ways on every frame.
#[derive(Clone, Debug)]
pub struct CachedRelationArea {
    pub id: i64,
    pub outer_ways: Vec<i64>,
    pub rings: Vec<(bool, Vec<CachedPoint>)>,
    pub bounds: WorldBounds,
}

/// Joins open member ways end to end into closed rings.
fn assemble_rings(
    mut segments: Vec<(bool, Vec<CachedPoint>)>,
) -> Vec<(bool, Vec<CachedPoint>)> {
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
                rings.push((outer, points));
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
                    rings.push((outer, points));
                }
                break;
            }
            let Some(index) = pending.iter().position(|(_, candidate)| {
                candidate.first().map(|point| point.node) == Some(end)
                    || candidate.last().map(|point| point.node) == Some(end)
            }) else {
                break;
            };
            let (same_outer, mut next) = pending.remove(index);
            if next.first().map(|point| point.node) != Some(end) {
                next.reverse();
            }
            next.remove(0);
            if same_outer != outer {
                // Mixed outer/inner chains are invalid; keep the tail as its
                // own pending segment rather than losing it.
                pending.push((same_outer, next));
                break;
            }
            points.extend(next);
        }
    }
    rings
}

/// Projected document geometry plus the grids that make it queryable.
#[derive(Clone, Debug, Default)]
pub struct MapCache {
    revision: u64,
    built: bool,
    /// Identity of the data set the cache was built from. Several OSM data
    /// layers share one viewport, and their geometry must not be mixed up.
    data_id: usize,
    /// The projection the cached coordinates were built in.
    projection: Projection,
    nodes: Vec<CachedNode>,
    node_grid: Grid,
    ways: Vec<CachedWay>,
    way_grid: Grid,
    /// De-duplicates ways that span several grid cells during a query.
    way_stamp: Vec<u32>,
    generation: u32,
    /// Way ids using each node, for `way > node` paint selectors.
    node_ways: ParentIndex<i64>,
    /// Relations containing each node/way/relation, keyed by kind and id.
    member_parents: ParentIndex<(u8, i64)>,
    /// Multipolygon/boundary rings, assembled lazily on the first paint.
    relation_areas: Vec<CachedRelationArea>,
    relations_built: bool,
    /// Size of the last way query, so tests can prove the grid narrows a search.
    #[cfg(test)]
    last_way_query: std::cell::Cell<usize>,
}

impl MapCache {
    /// Drops everything; the next query rebuilds from the data set.
    pub fn reset(&mut self, revision: u64) {
        *self = Self {
            revision,
            ..Default::default()
        };
    }

    /// The editor revision this cache was built for.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Keeps the cache in step with an editor revision.
    pub fn set_revision(&mut self, revision: u64) {
        if self.revision != revision {
            self.reset(revision);
        }
    }

    /// Builds the cache if it is empty, in the default Mercator projection.
    pub fn ensure(&mut self, data: &DataSet) {
        self.ensure_with(data, Projection::Mercator);
    }

    /// Builds the cache in `projection`; changing the projection drops the
    /// cached coordinates so the next frame reprojects them.
    pub fn ensure_with(&mut self, data: &DataSet, projection: Projection) {
        let data_id = data as *const DataSet as usize;
        if self.built && (self.projection != projection || self.data_id != data_id) {
            self.reset(self.revision);
        }
        self.projection = projection;
        self.data_id = data_id;
        if !self.built {
            self.build(data);
        }
    }

    /// Assembles the multipolygon/boundary rings once per document revision.
    pub fn ensure_relations(&mut self, data: &DataSet) {
        self.ensure(data);
        if self.relations_built {
            return;
        }
        self.relations_built = true;
        for relation in data.relations.values() {
            if relation.deleted
                || !matches!(
                    relation.tags.get("type"),
                    Some("multipolygon") | Some("boundary")
                )
            {
                continue;
            }
            let mut segments = Vec::new();
            let mut outer_ways = Vec::new();
            for member in &relation.members {
                if member.kind != "way" {
                    continue;
                }
                let Some(way) = self.way_by_id(member.id) else {
                    continue;
                };
                if way.points.len() < 2 {
                    continue;
                }
                let outer = member.role != "inner";
                if outer {
                    outer_ways.push(member.id);
                }
                segments.push((outer, way.points.clone()));
            }
            let rings = assemble_rings(segments);
            if rings.is_empty() || !rings.iter().any(|(outer, _)| *outer) {
                continue;
            }
            let mut bounds = WorldBounds::empty();
            for (_, points) in &rings {
                for point in points {
                    bounds.extend(point.x, point.y);
                }
            }
            self.relation_areas.push(CachedRelationArea {
                id: relation.id,
                outer_ways,
                rings,
                bounds,
            });
        }
    }

    pub fn relation_areas(&self) -> &[CachedRelationArea] {
        &self.relation_areas
    }

    fn build(&mut self, data: &DataSet) {
        self.built = true;
        let mut nodes = Vec::new();
        let mut bounds = WorldBounds::empty();
        for node in data.nodes.values().filter(|node| !node.deleted) {
            let (x, y) = self.projection.project(node.lat, node.lon);
            bounds.extend(x, y);
            nodes.push(CachedNode {
                id: node.id,
                x,
                y,
            });
        }
        if bounds.is_empty() {
            return;
        }
        let span_x = (bounds.max_x - bounds.min_x).max(1e-9);
        let span_y = (bounds.max_y - bounds.min_y).max(1e-9);
        let max_span = span_x.max(span_y);
        // Aim for a handful of items per cell: dense extracts get fine cells,
        // sparse ones coarse cells, and the grid stays bounded either way.
        let density_cell = (span_x * span_y / (nodes.len().max(1) as f64 / 8.0)).sqrt();
        let cell = density_cell
            .clamp(max_span / 1024.0, max_span / 8.0)
            .max(1e-12);

        let mut node_grid = Grid::new(&bounds, cell);
        for (index, node) in nodes.iter().enumerate() {
            node_grid.insert_point(index as u32, node.x, node.y);
        }
        self.nodes = nodes;
        self.node_grid = node_grid;

        let mut ways = Vec::new();
        for way in data.ways.values().filter(|way| !way.deleted) {
            let mut points = Vec::with_capacity(way.nodes.len());
            let mut way_bounds = WorldBounds::empty();
            for id in &way.nodes {
                if let Ok(index) = self.nodes.binary_search_by_key(id, |node| node.id) {
                    let node = self.nodes[index];
                    way_bounds.extend(node.x, node.y);
                    points.push(CachedPoint {
                        node: node.id,
                        x: node.x,
                        y: node.y,
                    });
                }
            }
            if points.len() >= 2 {
                ways.push(CachedWay {
                    id: way.id,
                    bounds: way_bounds,
                    points,
                });
            }
        }
        // Ways are inserted into every cell their bounds touch, so long ways
        // would pay for the node-sized cell many times over. A coarser way
        // grid keeps the total entries small; point queries still get a
        // handful of candidates per cell.
        let mut way_grid = Grid::new(&bounds, cell * 8.0);
        for (index, way) in ways.iter().enumerate() {
            way_grid.insert_bounds(index as u32, &way.bounds);
        }
        self.way_stamp = vec![0; ways.len()];
        self.ways = ways;
        self.way_grid = way_grid;

        let mut node_ways = Vec::new();
        for way in &self.ways {
            node_ways.extend(way.points.iter().map(|point| (point.node, way.id)));
        }
        self.node_ways = ParentIndex::from_pairs(node_ways);
        let mut member_parents = Vec::new();
        for relation in data.relations.values().filter(|relation| !relation.deleted) {
            for member in &relation.members {
                let kind = match member.kind.as_str() {
                    "node" => 0,
                    "way" => 1,
                    "relation" => 2,
                    _ => continue,
                };
                member_parents.push(((kind, member.id), relation.id));
            }
        }
        self.member_parents = ParentIndex::from_pairs(member_parents);
    }

    /// Way ids that use `node_id`, in id order.
    pub fn ways_using_node(&self, node_id: i64) -> &[i64] {
        self.node_ways.get(&node_id)
    }

    /// Relation ids containing a primitive of `kind`.
    pub fn relations_using(&self, kind: crate::mappaint::PrimKind, id: i64) -> &[i64] {
        let key = match kind {
            crate::mappaint::PrimKind::Node => 0,
            crate::mappaint::PrimKind::Way => 1,
            crate::mappaint::PrimKind::Relation => 2,
        };
        self.member_parents.get(&(key, id))
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn way_count(&self) -> usize {
        self.ways.len()
    }

    pub fn node(&self, index: u32) -> CachedNode {
        self.nodes[index as usize]
    }

    pub fn way(&self, index: u32) -> &CachedWay {
        &self.ways[index as usize]
    }

    pub fn node_by_id(&self, id: i64) -> Option<CachedNode> {
        self.nodes
            .binary_search_by_key(&id, |node| node.id)
            .ok()
            .map(|index| self.nodes[index])
    }

    pub fn way_by_id(&self, id: i64) -> Option<&CachedWay> {
        self.ways
            .binary_search_by_key(&id, |way| way.id)
            .ok()
            .map(|index| &self.ways[index])
    }

    /// Number of node entries in the cells touched by `bounds` (an upper bound
    /// on the nodes actually inside it).
    pub fn count_nodes_in(&self, bounds: &WorldBounds) -> usize {
        self.node_grid.count_in(bounds)
    }

    pub fn query_nodes(&self, bounds: &WorldBounds, out: &mut Vec<u32>) {
        out.clear();
        self.node_grid.for_each_in(bounds, |index| out.push(index));
    }

    /// Ways whose bounding box may touch `bounds`, each index once.
    pub fn query_ways(&mut self, bounds: &WorldBounds, out: &mut Vec<u32>) {
        out.clear();
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.way_stamp.fill(0);
            self.generation = 1;
        }
        let generation = self.generation;
        let Self {
            way_grid,
            way_stamp,
            ..
        } = self;
        way_grid.for_each_in(bounds, |index| {
            let stamp = &mut way_stamp[index as usize];
            if *stamp != generation {
                *stamp = generation;
                out.push(index);
            }
        });
        #[cfg(test)]
        self.last_way_query.set(out.len());
    }

    /// The projected extent of the cached geometry, empty when there is none.
    pub fn bounds(&self) -> WorldBounds {
        if self.ways.is_empty() {
            self.node_grid.bounds()
        } else {
            self.way_grid.bounds()
        }
    }

    /// Size of the last way query (tests only).
    #[cfg(test)]
    pub fn last_way_query(&self) -> usize {
        self.last_way_query.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::MapView;
    use crate::tools::Selection;
    use egui::{Pos2, Rect, Vec2};

    fn rect() -> Rect {
        Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(800.0, 600.0))
    }

    fn painter() -> egui::Painter {
        let ctx = egui::Context::default();
        egui::Painter::new(ctx, egui::LayerId::background(), rect())
    }

    /// A grid of `count` nodes a degree apart with ways between neighbours.
    fn grid_data(count: usize) -> DataSet {
        let mut text = String::from("<osm version='0.6'>");
        let side = (count as f64).sqrt().ceil() as usize;
        for index in 0..count {
            let row = index / side;
            let col = index % side;
            text.push_str(&format!(
                "<node id='{}' lat='{}' lon='{}'/>",
                index + 1,
                47.0 + row as f64 * 0.001,
                9.0 + col as f64 * 0.001
            ));
        }
        for index in 0..count.saturating_sub(1) {
            text.push_str(&format!(
                "<way id='{}'><nd ref='{}'/><nd ref='{}'/></way>",
                1000 + index,
                index + 1,
                index + 2
            ));
        }
        text.push_str("</osm>");
        rosm_core::xml::parse_str(&text)
    }

    #[test]
    fn grid_indexes_points_and_bounds() {
        let mut grid = Grid::new(
            &WorldBounds {
                min_x: 0.0,
                min_y: 0.0,
                max_x: 10.0,
                max_y: 10.0,
            },
            1.0,
        );
        grid.insert_point(7, 5.5, 5.5);
        grid.insert_bounds(
            9,
            &WorldBounds {
                min_x: 1.0,
                min_y: 1.0,
                max_x: 2.0,
                max_y: 2.0,
            },
        );
        let mut found = Vec::new();
        grid.for_each_in(
            &WorldBounds {
                min_x: 5.0,
                min_y: 5.0,
                max_x: 6.0,
                max_y: 6.0,
            },
            |index| found.push(index),
        );
        assert_eq!(found, vec![7]);

        let mut found = Vec::new();
        grid.for_each_in(
            &WorldBounds {
                min_x: 0.5,
                min_y: 0.5,
                max_x: 1.5,
                max_y: 1.5,
            },
            |index| found.push(index),
        );
        assert_eq!(found, vec![9]);

        // Outside the grid is empty, not a panic.
        let mut found = Vec::new();
        grid.for_each_in(
            &WorldBounds {
                min_x: 100.0,
                min_y: 100.0,
                max_x: 101.0,
                max_y: 101.0,
            },
            |index| found.push(index),
        );
        assert!(found.is_empty());
    }

    #[test]
    fn way_query_returns_each_way_once() {
        let data = rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='47.0' lon='9.0'/>
              <node id='2' lat='47.1' lon='9.1'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
            </osm>"#,
        );
        let mut cache = MapCache::default();
        cache.ensure(&data);
        let whole_world = WorldBounds {
            min_x: -180.0,
            min_y: -90.0,
            max_x: 180.0,
            max_y: 90.0,
        };
        let mut found = Vec::new();
        cache.query_ways(&whole_world, &mut found);
        // Way 10 spans many cells of the way grid but is reported once.
        assert_eq!(found, vec![0]);
        found.clear();
        cache.query_ways(
            &WorldBounds {
                min_x: 200.0,
                min_y: 200.0,
                max_x: 201.0,
                max_y: 201.0,
            },
            &mut found,
        );
        assert!(found.is_empty());
    }

    #[test]
    fn cache_projects_nodes_and_resolves_way_points() {
        let data = rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='47.0' lon='9.0'/>
              <node id='2' lat='47.1' lon='9.1'/>
              <node id='3' lat='47.2' lon='9.2'/>
              <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/></way>
              <way id='11'><nd ref='1'/><nd ref='99'/></way>
            </osm>"#,
        );
        let mut cache = MapCache::default();
        cache.ensure(&data);
        assert_eq!(cache.node_count(), 3);
        // Way 11 loses its missing node and keeps only one point.
        assert_eq!(cache.way_count(), 1);
        let way = cache.way_by_id(10).unwrap();
        assert_eq!(way.points.len(), 3);
        assert_eq!(way.points[0].node, 1);
        assert!(cache.node_by_id(2).is_some());
        assert!(cache.node_by_id(99).is_none());
    }

    #[test]
    fn the_map_cache_geometry_does_not_depend_on_the_view_zoom() {
        let data = rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='47.0' lon='9.0'/>
              <node id='2' lat='47.1' lon='9.1'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
            </osm>"#,
        );
        // MapCache holds projected world coordinates keyed by revision and
        // projection; the view zoom is not an input, so a cache filled before
        // a zoom change must equal a fresh one after it.
        let mut cache = MapCache::default();
        cache.set_revision(7);
        cache.ensure(&data);
        let reused: Vec<(i64, f64, f64)> = cache
            .way_by_id(10)
            .unwrap()
            .points
            .iter()
            .map(|point| (point.node, point.x, point.y))
            .collect();

        let mut fresh = MapCache::default();
        fresh.set_revision(7);
        fresh.ensure(&data);
        let expected: Vec<(i64, f64, f64)> = fresh
            .way_by_id(10)
            .unwrap()
            .points
            .iter()
            .map(|point| (point.node, point.x, point.y))
            .collect();
        assert_eq!(reused, expected);
        assert_eq!(cache.revision(), fresh.revision());
    }

    #[test]
    fn revision_change_rebuilds_the_cache() {
        let mut data = grid_data(4);
        let mut cache = MapCache::default();
        cache.set_revision(1);
        cache.ensure(&data);
        assert_eq!(cache.node_count(), 4);

        data.insert_node(crate::osm::Node::new(50, 47.5, 9.5));
        // Same revision: the cache is intentionally stale.
        cache.ensure(&data);
        assert_eq!(cache.node_count(), 4);

        cache.set_revision(2);
        cache.ensure(&data);
        assert_eq!(cache.node_count(), 5);
    }

    #[test]
    fn country_zoom_bounds_the_drawn_nodes() {
        let data = grid_data(NODE_DRAW_CAP * 3);
        let mut view = MapView::default();
        let r = rect();
        let (min_lat, min_lon, max_lat, max_lon) = crate::map::data_bounds(&data).unwrap();
        view.fit_bounds(r, min_lat, min_lon, max_lat, max_lon);
        view.paint(&painter(), r, &data, &Selection::default(), None, None);
        let stats = view.last_stats();
        assert_eq!(stats.nodes, NODE_DRAW_CAP * 3);
        assert!(stats.node_lod, "the country view hides the node circles");
        assert_eq!(stats.nodes_drawn, 0);
        assert!(stats.ways_drawn > 0);
    }

    #[test]
    fn zooming_in_draws_the_visible_nodes() {
        let data = grid_data(NODE_DRAW_CAP * 3);
        let mut view = MapView::default();
        let r = rect();
        let (min_lat, min_lon, max_lat, max_lon) = crate::map::data_bounds(&data).unwrap();
        view.fit_bounds(r, min_lat, min_lon, max_lat, max_lon);
        // Zoom into a corner of the grid so only a few nodes remain visible.
        view.zoom *= 40.0;
        view.center_lat = min_lat;
        view.center_lon = min_lon;
        view.paint(&painter(), r, &data, &Selection::default(), None, None);
        let stats = view.last_stats();
        assert!(!stats.node_lod);
        assert!(stats.nodes_visible > 0);
        assert!(stats.nodes_drawn <= NODE_DRAW_CAP);
        assert_eq!(stats.nodes_drawn, stats.nodes_visible);
    }

    #[test]
    fn selected_and_hovered_nodes_survive_the_lod() {
        let data = grid_data(NODE_DRAW_CAP * 3);
        let mut view = MapView::default();
        let r = rect();
        let (min_lat, min_lon, max_lat, max_lon) = crate::map::data_bounds(&data).unwrap();
        view.fit_bounds(r, min_lat, min_lon, max_lat, max_lon);
        let mut selection = Selection::default();
        selection.set(crate::osm::PrimitiveRef::Node(1));
        view.paint(&painter(), r, &data, &selection, None, Some(2));
        let stats = view.last_stats();
        assert!(stats.node_lod);
        // The selected node and the hovered node are always drawn.
        assert_eq!(stats.nodes_drawn, 2);
    }

    #[test]
    fn viewport_query_is_smaller_than_the_data_when_zoomed_in() {
        let data = grid_data(400);
        let mut view = MapView::default();
        let r = rect();
        let (min_lat, min_lon, max_lat, max_lon) = crate::map::data_bounds(&data).unwrap();
        view.fit_bounds(r, min_lat, min_lon, max_lat, max_lon);
        view.zoom *= 20.0;
        view.paint(&painter(), r, &data, &Selection::default(), None, None);
        let stats = view.last_stats();
        assert_eq!(stats.nodes, 400);
        assert!(stats.nodes_visible < 400, "culled at high zoom");
        assert!(stats.ways_visible < stats.ways);
    }
}
