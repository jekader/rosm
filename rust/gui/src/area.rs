//! Filled polygons with holes.
//!
//! MapCSS area fills need concave outlines and cut-outs (multipolygon inner
//! rings), which egui's convex polygon shape cannot express. This module turns
//! a set of closed rings into a triangle mesh with the even-odd rule: rings
//! that lie inside another ring punch holes, so a multipolygon's outer and
//! inner rings can simply be fed in together.

use egui::{Color32, Mesh, Painter, Pos2, Shape};

/// Vertical distance between two scanlines, in screen points. Half a point
/// keeps diagonal edges smooth without producing a triangle per pixel row.
pub const SCAN_STEP: f32 = 0.5;

/// Horizontal spans of the even-odd area at one scanline `y`.
///
/// Intersections at a vertex are counted once: an edge contributes when it
/// crosses the scanline strictly (`y0 <= y < y1` or `y1 <= y < y0`), the
/// standard rule that avoids double counting shared endpoints.
pub fn spans_at(rings: &[Vec<Pos2>], y: f32) -> Vec<(f32, f32)> {
    spans_at_rule(rings, y, true)
}

/// Horizontal spans at one scanline with either the even-odd or the non-zero
/// winding rule. SVG `fill-rule="nonzero"` uses the latter.
pub fn spans_at_rule(rings: &[Vec<Pos2>], y: f32, even_odd: bool) -> Vec<(f32, f32)> {
    let mut crossings = Vec::new();
    for ring in rings {
        if ring.len() < 3 {
            continue;
        }
        for index in 0..ring.len() {
            let a = ring[index];
            let b = ring[(index + 1) % ring.len()];
            let (y0, y1) = (a.y, b.y);
            let crosses = (y0 <= y && y < y1) || (y1 <= y && y < y0);
            if !crosses || (y1 - y0).abs() <= f32::EPSILON {
                continue;
            }
            let t = (y - y0) / (y1 - y0);
            let direction = if y1 > y0 { 1 } else { -1 };
            crossings.push((a.x + (b.x - a.x) * t, direction));
        }
    }
    spans_from_crossings(crossings, even_odd)
}

/// Turns the sorted x crossings of one scanline into even-odd or non-zero
/// spans. Shared by the single-scanline query and the fill mesh.
fn spans_from_crossings(mut crossings: Vec<(f32, i32)>, even_odd: bool) -> Vec<(f32, f32)> {
    let mut spans = Vec::new();
    spans_from_crossings_into(&mut crossings, even_odd, &mut spans);
    spans
}

/// [`spans_from_crossings`] with caller-owned buffers, for the scanline fill
/// that visits hundreds of lines per polygon.
fn spans_from_crossings_into(
    crossings: &mut [(f32, i32)],
    even_odd: bool,
    spans: &mut Vec<(f32, f32)>,
) {
    spans.clear();
    crossings.sort_by(|left, right| left.0.total_cmp(&right.0));
    if even_odd {
        for pair in crossings.chunks_exact(2) {
            if pair[1].0 - pair[0].0 > 0.01 {
                spans.push((pair[0].0, pair[1].0));
            }
        }
    } else {
        let mut winding = 0;
        for pair in crossings.windows(2) {
            winding += pair[0].1;
            if winding != 0 && pair[1].0 - pair[0].0 > 0.01 {
                let (left, right) = (pair[0].0, pair[1].0);
                if let Some(last) = spans.last_mut()
                    && left <= last.1 + 0.01
                {
                    last.1 = last.1.max(right);
                } else {
                    spans.push((left, right));
                }
            }
        }
    }
}

/// One ring edge prepared for repeated scanline intersection.
struct ScanEdge {
    top: f32,
    bottom: f32,
    x_top: f32,
    dx_dy: f32,
    direction: i32,
}

/// Scanline cursor over a fixed ring set. A fill visits every ring edge once
/// when it becomes active instead of rescanning all edges on every scanline,
/// which keeps a country-sized multipolygon interactive.
#[derive(Default)]
struct EdgeScan {
    /// Edges sorted by their top y.
    edges: Vec<ScanEdge>,
    /// First edge that has not become active yet.
    next: usize,
    /// Edges whose vertical range covers the current scanline.
    active: Vec<usize>,
}

impl EdgeScan {
    fn new(rings: &[Vec<Pos2>]) -> Self {
        let mut scan = Self::default();
        scan.reset(rings.iter().map(Vec::as_slice));
        scan
    }

    /// Rebuilds the edge list for another set of rings, reusing the allocations.
    fn reset<'a>(&mut self, rings: impl IntoIterator<Item = &'a [Pos2]>) {
        self.edges.clear();
        self.active.clear();
        self.next = 0;
        for ring in rings {
            if ring.len() < 3 {
                continue;
            }
            for index in 0..ring.len() {
                let a = ring[index];
                let b = ring[(index + 1) % ring.len()];
                let (y0, y1) = (a.y, b.y);
                if (y1 - y0).abs() <= f32::EPSILON {
                    continue;
                }
                // Normalise to the smaller-y endpoint so activation is a
                // simple monotone cursor.
                let (top, bottom, x_top, x_bottom, direction) = if y1 > y0 {
                    (y0, y1, a.x, b.x, 1)
                } else {
                    (y1, y0, b.x, a.x, -1)
                };
                self.edges.push(ScanEdge {
                    top,
                    bottom,
                    x_top,
                    dx_dy: (x_bottom - x_top) / (bottom - top),
                    direction,
                });
            }
        }
        self.edges
            .sort_by(|left, right| left.top.total_cmp(&right.top));
    }

    /// The x crossings at scanline `y`, appended to `out` without allocating.
    fn crossings_into(&mut self, y: f32, out: &mut Vec<(f32, i32)>) {
        out.clear();
        while self.next < self.edges.len() && self.edges[self.next].top <= y {
            self.active.push(self.next);
            self.next += 1;
        }
        self.active.retain(|index| self.edges[*index].bottom > y);
        out.reserve(self.active.len());
        for &index in &self.active {
            let edge = &self.edges[index];
            out.push((edge.x_top + (y - edge.top) * edge.dx_dy, edge.direction));
        }
    }
}

/// Whether the even-odd area covers `point`.
pub fn contains_point(rings: &[Vec<Pos2>], point: Pos2) -> bool {
    spans_at(rings, point.y)
        .iter()
        .any(|(left, right)| point.x >= *left && point.x <= *right)
}

/// Adds the even-odd fill of `rings` to `mesh`, tinting every triangle with
/// `color`. The caller can paint the mesh with [`Painter::add`].
pub fn fill_mesh(mesh: &mut Mesh, rings: &[Vec<Pos2>], color: Color32) {
    fill_mesh_step(mesh, rings, color, SCAN_STEP, true);
}

/// The part of a mid-scanline span that is still covered at the band's top or
/// bottom edge. The span that overlaps the most wins, so a hole next to the
/// fill cannot steal the boundary. A span that widens above keeps the mid-span
/// x (a vertical edge), which is exactly the polygon boundary clipped to the
/// band.
fn match_span(spans: &[(f32, f32)], left: f32, right: f32) -> Option<(f32, f32)> {
    spans
        .iter()
        .filter_map(|&(span_left, span_right)| {
            let (span_left, span_right) = (span_left.max(left), span_right.min(right));
            (span_right - span_left > 0.01).then_some((span_left, span_right))
        })
        .max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)))
}

/// Appends one trapezoid band: the top edge runs from `top.0` to `top.1` at
/// `top_y`, the bottom edge from `bottom.0` to `bottom.1` at `bottom_y`.
/// Four vertices per band, like the old axis-aligned quad, so the vertex
/// budget does not grow while a diagonal edge follows the polygon exactly
/// instead of stepping at whole spans.
fn push_band(
    mesh: &mut Mesh,
    top: (f32, f32),
    bottom: (f32, f32),
    top_y: f32,
    bottom_y: f32,
    color: Color32,
) {
    if top.1 - top.0 <= 0.01 && bottom.1 - bottom.0 <= 0.01 {
        return;
    }
    let index = mesh.vertices.len() as u32;
    mesh.colored_vertex(Pos2::new(top.0, top_y), color);
    mesh.colored_vertex(Pos2::new(top.1, top_y), color);
    mesh.colored_vertex(Pos2::new(bottom.1, bottom_y), color);
    mesh.colored_vertex(Pos2::new(bottom.0, bottom_y), color);
    mesh.add_triangle(index, index + 1, index + 2);
    mesh.add_triangle(index, index + 2, index + 3);
}

/// [`fill_mesh`] with an explicit scanline step and fill rule. SVG icons pass
/// a finer step because they are rasterised in a 32 unit box.
pub fn fill_mesh_step(
    mesh: &mut Mesh,
    rings: &[Vec<Pos2>],
    color: Color32,
    step: f32,
    even_odd: bool,
) {
    let rings: Vec<&[Pos2]> = rings.iter().map(Vec::as_slice).collect();
    fill_mesh_step_slices(mesh, &rings, color, step, even_odd);
}

/// [`fill_mesh_step`] over borrowed rings, so callers with screen-space slices
/// do not have to copy every ring first.
pub fn fill_mesh_step_slices(
    mesh: &mut Mesh,
    rings: &[&[Pos2]],
    color: Color32,
    step: f32,
    even_odd: bool,
) {
    let step = step.max(0.01);
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for ring in rings {
        for point in *ring {
            min_y = min_y.min(point.y);
            max_y = max_y.max(point.y);
        }
    }
    if !min_y.is_finite() || !max_y.is_finite() || max_y <= min_y {
        return;
    }
    let mut scan = EdgeScan::default();
    scan.reset(rings.iter().copied());
    let mut crossings = Vec::new();
    let mut spans = Vec::new();
    let mut bottom_crossings = Vec::new();
    // The top edge of one band is the bottom edge of the previous one, so a
    // band only evaluates its mid and bottom scanlines.
    let mut top_spans = Vec::new();
    scan.crossings_into(min_y, &mut crossings);
    spans_from_crossings_into(&mut crossings, even_odd, &mut top_spans);
    let mut bottom_spans = Vec::new();
    let mut y = min_y + step * 0.5;
    while y < max_y {
        let top = y - step * 0.5;
        let bottom = (y + step * 0.5).min(max_y);
        scan.crossings_into(y, &mut crossings);
        spans_from_crossings_into(&mut crossings, even_odd, &mut spans);
        scan.crossings_into(bottom, &mut bottom_crossings);
        spans_from_crossings_into(&mut bottom_crossings, even_odd, &mut bottom_spans);
        for &(left, right) in &spans {
            let top_edge = match_span(&top_spans, left, right).unwrap_or((left, right));
            let bottom_edge = match_span(&bottom_spans, left, right).unwrap_or((left, right));
            push_band(mesh, top_edge, bottom_edge, top, bottom, color);
        }
        std::mem::swap(&mut top_spans, &mut bottom_spans);
        y += step;
    }
}

/// [`fill_mesh_step`] restricted to a clip region. The fill and clip spans at
/// each scanline are intersected, which keeps curved clip paths smooth without
/// clipping every triangle separately.
#[allow(clippy::too_many_arguments)]
pub fn fill_mesh_step_clipped(
    mesh: &mut Mesh,
    rings: &[Vec<Pos2>],
    color: Color32,
    step: f32,
    even_odd: bool,
    clip_rings: &[Vec<Pos2>],
    clip_even_odd: bool,
) {
    let step = step.max(0.01);
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for ring in rings {
        for point in ring {
            min_y = min_y.min(point.y);
            max_y = max_y.max(point.y);
        }
    }
    if !min_y.is_finite() || !max_y.is_finite() || max_y <= min_y {
        return;
    }
    let mut scan = EdgeScan::new(rings);
    let mut clip_scan = EdgeScan::new(clip_rings);
    let mut crossings = Vec::new();
    let mut clip_crossings = Vec::new();
    let mut spans = Vec::new();
    let mut clip_spans = Vec::new();
    let mut y = min_y + step * 0.5;
    while y < max_y {
        scan.crossings_into(y, &mut crossings);
        spans_from_crossings_into(&mut crossings, even_odd, &mut spans);
        clip_scan.crossings_into(y, &mut clip_crossings);
        spans_from_crossings_into(&mut clip_crossings, clip_even_odd, &mut clip_spans);
        for &(left, right) in &spans {
            for &(clip_left, clip_right) in &clip_spans {
                let left = left.max(clip_left);
                let right = right.min(clip_right);
                if right - left <= 0.01 {
                    continue;
                }
                let top = y - step * 0.5;
                let bottom = y + step * 0.5;
                let index = mesh.vertices.len() as u32;
                mesh.colored_vertex(Pos2::new(left, top), color);
                mesh.colored_vertex(Pos2::new(right, top), color);
                mesh.colored_vertex(Pos2::new(right, bottom), color);
                mesh.colored_vertex(Pos2::new(left, bottom), color);
                mesh.add_triangle(index, index + 1, index + 2);
                mesh.add_triangle(index, index + 2, index + 3);
            }
        }
        y += step;
    }
}

/// Draws the even-odd fill of `rings` with an explicit scanline step. Large
/// polygons on screen use a coarser step so a country view stays interactive;
/// small ones keep the default half-point step.
pub fn paint_filled_rings_step(
    painter: &Painter,
    rings: &[Vec<Pos2>],
    color: Color32,
    step: f32,
) {
    let rings: Vec<&[Pos2]> = rings.iter().map(Vec::as_slice).collect();
    paint_filled_rings_step_slices(painter, &rings, color, step);
}

/// [`paint_filled_rings_step`] over borrowed rings.
pub fn paint_filled_rings_step_slices(
    painter: &Painter,
    rings: &[&[Pos2]],
    color: Color32,
    step: f32,
) {
    let mesh = filled_rings_mesh_step_slices(rings, color, step);
    if !mesh.is_empty() {
        painter.add(Shape::mesh(mesh));
    }
}

/// The mesh [`paint_filled_rings_step_slices`] would draw, so the caller can
/// measure it against a vertex budget before handing it to egui.
pub fn filled_rings_mesh_step_slices(
    rings: &[&[Pos2]],
    color: Color32,
    step: f32,
) -> Mesh {
    let mut mesh = Mesh::default();
    fill_mesh_step_slices(&mut mesh, rings, color, step, true);
    mesh
}

/// Draws the even-odd fill of `rings`.
pub fn paint_filled_rings(painter: &Painter, rings: &[Vec<Pos2>], color: Color32) {
    let mut mesh = Mesh::default();
    fill_mesh(&mut mesh, rings, color);
    if !mesh.is_empty() {
        painter.add(Shape::mesh(mesh));
    }
}

/// Reusable scanline state for one-ring fills. A country view paints thousands
/// of building fills per frame, so reusing the edge/crossing/span vectors keeps
/// the allocator out of the inner loop.
#[derive(Default)]
struct RingFill {
    scan: EdgeScan,
    crossings: Vec<(f32, i32)>,
    spans: Vec<(f32, f32)>,
    bottom_crossings: Vec<(f32, i32)>,
    top_spans: Vec<(f32, f32)>,
    bottom_spans: Vec<(f32, f32)>,
}

impl RingFill {
    fn mesh(&mut self, ring: &[Pos2], color: Color32, step: f32) -> Mesh {
        let step = step.max(0.01);
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for point in ring {
            min_y = min_y.min(point.y);
            max_y = max_y.max(point.y);
        }
        let mut mesh = Mesh::default();
        if !min_y.is_finite() || !max_y.is_finite() || max_y <= min_y {
            return mesh;
        }
        self.scan.reset(std::iter::once(ring));
        self.scan.crossings_into(min_y, &mut self.crossings);
        spans_from_crossings_into(&mut self.crossings, true, &mut self.top_spans);
        let mut y = min_y + step * 0.5;
        while y < max_y {
            let top = y - step * 0.5;
            let bottom = (y + step * 0.5).min(max_y);
            self.scan.crossings_into(y, &mut self.crossings);
            spans_from_crossings_into(&mut self.crossings, true, &mut self.spans);
            self.scan
                .crossings_into(bottom, &mut self.bottom_crossings);
            spans_from_crossings_into(&mut self.bottom_crossings, true, &mut self.bottom_spans);
            for &(left, right) in &self.spans {
                let top_edge = match_span(&self.top_spans, left, right).unwrap_or((left, right));
                let bottom_edge =
                    match_span(&self.bottom_spans, left, right).unwrap_or((left, right));
                push_band(&mut mesh, top_edge, bottom_edge, top, bottom, color);
            }
            std::mem::swap(&mut self.top_spans, &mut self.bottom_spans);
            y += step;
        }
        mesh
    }
}

thread_local! {
    static RING_FILL: std::cell::RefCell<RingFill> = std::cell::RefCell::new(RingFill::default());
}

/// [`paint_filled_rings_step`] for a single ring, with reusable scratch state.
pub fn paint_ring_step(painter: &Painter, ring: &[Pos2], color: Color32, step: f32) {
    let mesh = ring_mesh_step(ring, color, step);
    if !mesh.is_empty() {
        painter.add(Shape::mesh(mesh));
    }
}

/// The mesh [`paint_ring_step`] would draw, so the caller can measure it
/// against a vertex budget before handing it to egui.
pub fn ring_mesh_step(ring: &[Pos2], color: Color32, step: f32) -> Mesh {
    RING_FILL.with(|fill| fill.borrow_mut().mesh(ring, color, step))
}

/// Total area enclosed by the rings under the even-odd rule, approximated
/// from horizontal spans. Used to decide whether a partial fill would cover
/// the whole area.
pub fn ring_area(rings: &[Vec<Pos2>]) -> f32 {
    let rings: Vec<&[Pos2]> = rings.iter().map(Vec::as_slice).collect();
    ring_area_slices(&rings)
}

/// [`ring_area`] over borrowed rings.
pub fn ring_area_slices(rings: &[&[Pos2]]) -> f32 {
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for ring in rings {
        for point in *ring {
            min_y = min_y.min(point.y);
            max_y = max_y.max(point.y);
        }
    }
    if !min_y.is_finite() || max_y <= min_y {
        return 0.0;
    }
    let mut area = 0.0;
    let mut scan = EdgeScan::default();
    scan.reset(rings.iter().copied());
    let mut crossings = Vec::new();
    let mut spans = Vec::new();
    let mut y = min_y + SCAN_STEP * 0.5;
    while y < max_y {
        scan.crossings_into(y, &mut crossings);
        spans_from_crossings_into(&mut crossings, true, &mut spans);
        for &(left, right) in &spans {
            area += (right - left) * SCAN_STEP;
        }
        y += SCAN_STEP;
    }
    area
}

/// Perimeter of all rings, used by the partial-fill estimate.
pub fn ring_perimeter(rings: &[Vec<Pos2>]) -> f32 {
    let rings: Vec<&[Pos2]> = rings.iter().map(Vec::as_slice).collect();
    ring_perimeter_slices(&rings)
}

/// [`ring_perimeter`] over borrowed rings.
pub fn ring_perimeter_slices(rings: &[&[Pos2]]) -> f32 {
    let mut total = 0.0;
    for ring in rings {
        if ring.len() < 2 {
            continue;
        }
        for index in 0..ring.len() {
            total += ring[index].distance(ring[(index + 1) % ring.len()]);
        }
    }
    total
}

/// Signed area of one ring (shoelace). In screen coordinates (y down) a
/// positive value means the ring is wound clockwise on screen.
pub fn signed_area(ring: &[Pos2]) -> f32 {
    if ring.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for index in 0..ring.len() {
        let a = ring[index];
        let b = ring[(index + 1) % ring.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    sum * 0.5
}

/// An inward (material-side) band along every edge of a ring.
///
/// `outer` rings keep their interior on the material side. Inner rings are
/// reversed first so the material side is outside the hole. The band is a
/// quad per edge, which is enough for the JOSM default style's `fill-extent`
/// look and never needs a polygon offset.
pub fn edge_bands(ring: &[Pos2], extent: f32, outer: bool) -> Vec<Vec<Pos2>> {
    if ring.len() < 3 || extent <= 0.0 {
        return Vec::new();
    }
    let mut points = ring.to_vec();
    let area = signed_area(&points);
    let want_positive = outer;
    if (area > 0.0) != want_positive {
        points.reverse();
    }
    let mut quads = Vec::with_capacity(points.len());
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let length = (dx * dx + dy * dy).sqrt();
        if length <= f32::EPSILON {
            continue;
        }
        // The material side is to the right of the traversal for both a
        // clockwise outer ring and a counter-clockwise hole ring.
        let (nx, ny) = (-dy / length, dx / length);
        let offset = egui::vec2(nx * extent, ny * extent);
        quads.push(vec![a, b, b + offset, a + offset]);
    }
    quads
}

/// Adds convex polygons (two triangles each) to `mesh`.
pub fn fill_quads(mesh: &mut Mesh, quads: &[Vec<Pos2>], color: Color32) {
    for quad in quads {
        if quad.len() < 3 {
            continue;
        }
        let index = mesh.vertices.len() as u32;
        for point in quad {
            mesh.colored_vertex(*point, color);
        }
        for corner in 1..quad.len() as u32 - 1 {
            mesh.add_triangle(index, index + corner, index + corner + 1);
        }
    }
}

/// Adds the partial-fill band along one ring's edges to `mesh`.
pub fn fill_band_mesh(
    mesh: &mut Mesh,
    ring: &[Pos2],
    extent: f32,
    outer: bool,
    color: Color32,
) {
    let quads = edge_bands(ring, extent, outer);
    fill_quads(mesh, &quads, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(min: f32, max: f32) -> Vec<Pos2> {
        vec![
            Pos2::new(min, min),
            Pos2::new(max, min),
            Pos2::new(max, max),
            Pos2::new(min, max),
        ]
    }

    #[test]
    fn even_odd_spans_cut_a_hole() {
        let rings = vec![square(0.0, 10.0), square(3.0, 7.0)];
        let middle = spans_at(&rings, 5.0);
        assert_eq!(middle.len(), 2);
        assert!(middle[0].0 <= 0.0 && middle[0].1 >= 3.0);
        assert!(middle[1].0 <= 7.0 && middle[1].1 >= 10.0);
        let top = spans_at(&rings, 1.0);
        assert_eq!(top.len(), 1);
        assert!(contains_point(&rings, Pos2::new(1.0, 1.0)));
        assert!(!contains_point(&rings, Pos2::new(5.0, 5.0)));
    }

    #[test]
    fn nonzero_spans_keep_overlapping_rings_filled() {
        let rings = vec![square(0.0, 10.0), square(3.0, 7.0)];
        let even_odd = spans_at_rule(&rings, 5.0, true);
        assert_eq!(even_odd.len(), 2);
        let nonzero = spans_at_rule(&rings, 5.0, false);
        assert_eq!(nonzero.len(), 1);
        assert!(nonzero[0].0 <= 0.0 && nonzero[0].1 >= 10.0);
    }

    #[test]
    fn fill_mesh_triangulates_the_spans() {
        let rings = vec![square(0.0, 10.0)];
        let mut mesh = Mesh::default();
        fill_mesh(&mut mesh, &rings, Color32::RED);
        assert!(!mesh.is_empty());
        assert!(mesh.indices.len() % 3 == 0);
        // The scanlines at y=0.25 .. 9.75 give 20 rows of two triangles.
        assert!(mesh.indices.len() >= 2 * 2 * 19);
    }

    #[test]
    fn diagonal_edges_are_trapezoids_not_stairs() {
        // A shallow diagonal from (0, 0) to (40, 4): over one 0.5 band the
        // boundary moves 5 px horizontally. An axis-aligned band would have a
        // vertical edge and show a 5 px stair step.
        let ring = vec![
            Pos2::new(0.0, 0.0),
            Pos2::new(40.0, 4.0),
            Pos2::new(40.0, 30.0),
            Pos2::new(0.0, 30.0),
        ];
        let mut mesh = Mesh::default();
        fill_mesh_step(&mut mesh, &[ring], Color32::RED, 0.5, true);
        assert_eq!(mesh.vertices.len() % 4, 0, "four vertices per band");
        let mut largest_shift: f32 = 0.0;
        for quad in mesh.vertices.chunks_exact(4) {
            // Vertex order: top-left, top-right, bottom-right, bottom-left.
            assert!((quad[0].pos.y - quad[1].pos.y).abs() < 1e-4);
            assert!((quad[2].pos.y - quad[3].pos.y).abs() < 1e-4);
            assert!(quad[2].pos.y > quad[0].pos.y);
            largest_shift = largest_shift.max((quad[1].pos.x - quad[2].pos.x).abs());
        }
        assert!(
            largest_shift > 2.0,
            "the diagonal edge should move across a band, got {largest_shift}"
        );
        // The last band's bottom edge is the polygon's bottom, not a stair.
        let bottom = mesh.vertices.last().unwrap();
        assert!((bottom.pos.y - 30.0).abs() < 1.0);
    }

    #[test]
    fn slice_helpers_match_the_owned_ring_path() {
        let rings = vec![square(0.0, 10.0), square(3.0, 7.0)];
        let mut owned = Mesh::default();
        fill_mesh_step(&mut owned, &rings, Color32::RED, 0.5, true);
        let borrowed: Vec<&[Pos2]> = rings.iter().map(Vec::as_slice).collect();
        let mut sliced = Mesh::default();
        fill_mesh_step_slices(&mut sliced, &borrowed, Color32::RED, 0.5, true);
        assert_eq!(owned.vertices.len(), sliced.vertices.len());
        assert_eq!(owned.indices, sliced.indices);
        assert_eq!(ring_area(&rings), ring_area_slices(&borrowed));
        assert_eq!(ring_perimeter(&rings), ring_perimeter_slices(&borrowed));
    }

    #[test]
    fn edge_bands_stay_on_the_material_side() {
        let bands = edge_bands(&square(0.0, 10.0), 2.0, true);
        assert_eq!(bands.len(), 4);
        // The top edge band lies inside the square.
        let top = &bands[0];
        assert!(top.iter().all(|point| point.y >= 0.0 && point.y <= 2.0));
        // A hole's band lies outside the hole ring.
        let hole = vec![
            Pos2::new(3.0, 3.0),
            Pos2::new(7.0, 3.0),
            Pos2::new(7.0, 7.0),
            Pos2::new(3.0, 7.0),
        ];
        let bands = edge_bands(&hole, 1.0, false);
        let min_x = bands
            .iter()
            .flatten()
            .map(|point| point.x)
            .fold(f32::INFINITY, f32::min);
        let max_y = bands
            .iter()
            .flatten()
            .map(|point| point.y)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(min_x <= 3.0, "hole band must lie outside the hole");
        assert!(max_y >= 7.0, "hole band must lie outside the hole");
    }

    #[test]
    fn area_and_perimeter_are_measured() {
        let rings = vec![square(0.0, 10.0)];
        assert!((ring_area(&rings) - 100.0).abs() < 1.0);
        assert!((ring_perimeter(&rings) - 40.0).abs() < 0.01);
        assert!(signed_area(&square(0.0, 10.0)) > 0.0);
    }
}
