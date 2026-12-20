//! Filled polygons with holes.
//!
//! MapCSS area fills need concave outlines and cut-outs (multipolygon inner
//! rings), which egui's convex polygon shape cannot express. This module turns
//! a set of closed rings into a triangle mesh with the even-odd rule: rings
//! that lie inside another ring punch holes, so a multipolygon's outer and
//! inner rings can simply be fed in together.

use egui::{Color32, Mesh, Pos2};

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
/// `color`. The caller can paint the mesh with [`egui::Painter::add`].
#[cfg(test)]
pub fn fill_mesh(mesh: &mut Mesh, rings: &[Vec<Pos2>], color: Color32) {
    fill_mesh_step(mesh, rings, color, SCAN_STEP, true);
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
    let mut top = Vec::new();
    let mut bottom = Vec::new();
    scan.crossings_into(min_y, &mut crossings);
    spans_from_crossings_into(&mut crossings, even_odd, &mut top);
    let mut y = min_y;
    while y < max_y {
        let next = (y + step).min(max_y);
        scan.crossings_into(next, &mut crossings);
        spans_from_crossings_into(&mut crossings, even_odd, &mut bottom);
        connect_spans(mesh, &top, &bottom, y, next, color);
        std::mem::swap(&mut top, &mut bottom);
        y = next;
    }
}

/// Joins the spans of two consecutive scanlines into trapezoids.
///
/// A top span shared by several bottom spans is split between them at their
/// midpoints, and a bottom span shared by several top spans is split the same
/// way, so the trapezoids of one band never overlap and never leave a slit.
/// The bands above and below a seam both partition the same seam line, so
/// their edges meet exactly even when the partitions differ.
fn connect_spans(
    mesh: &mut Mesh,
    top: &[(f32, f32)],
    bottom: &[(f32, f32)],
    top_y: f32,
    bottom_y: f32,
    color: Color32,
) {
    if top.is_empty() || bottom.is_empty() {
        return;
    }
    let overlaps = |a: (f32, f32), b: (f32, f32)| b.0 < a.1 && b.1 > a.0;
    for (index, a) in top.iter().copied().enumerate() {
        let matching: Vec<usize> = bottom
            .iter()
            .enumerate()
            .filter(|(_, b)| overlaps(a, **b))
            .map(|(index, _)| index)
            .collect();
        for (position, &other) in matching.iter().enumerate() {
            let b = bottom[other];
            let left = if position == 0 {
                f32::NEG_INFINITY
            } else {
                let previous = bottom[matching[position - 1]];
                (previous.1 + b.0) * 0.5
            };
            let right = if position + 1 == matching.len() {
                f32::INFINITY
            } else {
                let next = bottom[matching[position + 1]];
                (b.1 + next.0) * 0.5
            };
            let top_edge = (a.0.max(left), a.1.min(right));
            let bottom_edge = cell_of(bottom, other, top, index);
            if top_edge.1 - top_edge.0 > 0.01 && bottom_edge.1 - bottom_edge.0 > 0.01 {
                push_band(mesh, top_edge, bottom_edge, top_y, bottom_y, color);
            }
        }
    }
}

/// The part of `spans[position]` that belongs to its cell among the spans of
/// `others` that overlap it: adjacent spans split at their midpoint.
fn cell_of(
    spans: &[(f32, f32)],
    position: usize,
    others: &[(f32, f32)],
    other: usize,
) -> (f32, f32) {
    let span = spans[position];
    let matching: Vec<usize> = others
        .iter()
        .enumerate()
        .filter(|(_, candidate)| candidate.0 < span.1 && candidate.1 > span.0)
        .map(|(index, _)| index)
        .collect();
    let at = matching
        .iter()
        .position(|&index| index == other)
        .unwrap_or(0);
    let anchor = others[other];
    let left = if at == 0 {
        f32::NEG_INFINITY
    } else {
        let previous = others[matching[at - 1]];
        (previous.1 + anchor.0) * 0.5
    };
    let right = if at + 1 == matching.len() {
        f32::INFINITY
    } else {
        let next = others[matching[at + 1]];
        (anchor.1 + next.0) * 0.5
    };
    (span.0.max(left), span.1.min(right))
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
    let rings: Vec<&[Pos2]> = rings.iter().map(Vec::as_slice).collect();
    let clip_rings: Vec<&[Pos2]> = clip_rings.iter().map(Vec::as_slice).collect();
    fill_mesh_step_clipped_slices(
        mesh,
        &rings,
        color,
        step,
        even_odd,
        &clip_rings,
        clip_even_odd,
    );
}

/// [`fill_mesh_step_clipped`] over borrowed rings.
#[allow(clippy::too_many_arguments)]
pub fn fill_mesh_step_clipped_slices(
    mesh: &mut Mesh,
    rings: &[&[Pos2]],
    color: Color32,
    step: f32,
    even_odd: bool,
    clip_rings: &[&[Pos2]],
    clip_even_odd: bool,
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
    let mut clip_scan = EdgeScan::default();
    clip_scan.reset(clip_rings.iter().copied());
    let mut crossings = Vec::new();
    let mut clip_crossings = Vec::new();
    let mut top = Vec::new();
    let mut bottom = Vec::new();
    let mut clip_top = Vec::new();
    let mut clip_bottom = Vec::new();
    let mut top_clipped = Vec::new();
    let mut bottom_clipped = Vec::new();
    scan.crossings_into(min_y, &mut crossings);
    clip_scan.crossings_into(min_y, &mut clip_crossings);
    spans_from_crossings_into(&mut crossings, even_odd, &mut top);
    spans_from_crossings_into(&mut clip_crossings, clip_even_odd, &mut clip_top);
    intersect_spans(&top, &clip_top, &mut top_clipped);
    let mut y = min_y;
    while y < max_y {
        let next = (y + step).min(max_y);
        scan.crossings_into(next, &mut crossings);
        spans_from_crossings_into(&mut crossings, even_odd, &mut bottom);
        clip_scan.crossings_into(next, &mut clip_crossings);
        spans_from_crossings_into(&mut clip_crossings, clip_even_odd, &mut clip_bottom);
        intersect_spans(&bottom, &clip_bottom, &mut bottom_clipped);
        connect_spans(mesh, &top_clipped, &bottom_clipped, y, next, color);
        std::mem::swap(&mut top_clipped, &mut bottom_clipped);
        y = next;
    }
}

/// Intersection of two sorted span lists, appended to `out`.
fn intersect_spans(a: &[(f32, f32)], b: &[(f32, f32)], out: &mut Vec<(f32, f32)>) {
    out.clear();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let left = a[i].0.max(b[j].0);
        let right = a[i].1.min(b[j].1);
        if right - left > 0.01 {
            out.push((left, right));
        }
        if a[i].1 < b[j].1 {
            i += 1;
        } else {
            j += 1;
        }
    }
}

/// The mesh the scanline fill would draw, so the caller can measure it
/// against a vertex budget before handing it to egui.
pub fn filled_rings_mesh_step_slices(
    rings: &[&[Pos2]],
    color: Color32,
    step: f32,
) -> Mesh {
    let mut mesh = Mesh::default();
    fill_mesh_step_slices(&mut mesh, rings, color, step, true);
    mesh
}

/// Reusable scanline state for one-ring fills. A country view paints thousands
/// of building fills per frame, so reusing the edge/crossing/span vectors keeps
/// the allocator out of the inner loop.
#[derive(Default)]
struct RingFill {
    scan: EdgeScan,
    crossings: Vec<(f32, i32)>,
    top: Vec<(f32, f32)>,
    bottom: Vec<(f32, f32)>,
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
        spans_from_crossings_into(&mut self.crossings, true, &mut self.top);
        let mut y = min_y;
        while y < max_y {
            let next = (y + step).min(max_y);
            self.scan.crossings_into(next, &mut self.crossings);
            spans_from_crossings_into(&mut self.crossings, true, &mut self.bottom);
            connect_spans(&mut mesh, &self.top, &self.bottom, y, next, color);
            std::mem::swap(&mut self.top, &mut self.bottom);
            y = next;
        }
        mesh
    }
}

thread_local! {
    static RING_FILL: std::cell::RefCell<RingFill> = std::cell::RefCell::new(RingFill::default());
}

/// The mesh for a single ring, so the caller can measure it against a vertex
/// budget before handing it to egui.
pub fn ring_mesh_step(ring: &[Pos2], color: Color32, step: f32) -> Mesh {
    RING_FILL.with(|fill| fill.borrow_mut().mesh(ring, color, step))
}

/// Total area enclosed by the rings under the even-odd rule, approximated
/// from horizontal spans. Used to decide whether a partial fill would cover
/// the whole area.
#[cfg(test)]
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
#[cfg(test)]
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
/// reversed first so the material side is outside the hole. Every edge gets a
/// quad offset inward by `extent`, plus a join quad at its end vertex: a miter
/// while it stays within [`BAND_MITER_LIMIT`] half-widths of the vertex, a
/// bevel beyond that, the same join rule Java's `BasicStroke` uses for JOSM's
/// partial fill. The pieces overlap at corners, so the caller unions them with
/// the non-zero rule.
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
    let mut bands = Vec::with_capacity(points.len() * 2);
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        let c = points[(index + 2) % points.len()];
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let length = (dx * dx + dy * dy).sqrt();
        if length <= f32::EPSILON {
            continue;
        }
        // The material side is to the right of the traversal for both a
        // clockwise outer ring and a counter-clockwise hole ring.
        let (nx, ny) = (-dy / length, dx / length);
        let offset = egui::vec2(nx * extent, ny * extent);
        bands.push(vec![a, b, b + offset, a + offset]);

        // The join at `b` between this edge and the next one. Offset lines of
        // adjacent edges cross on the material side; the wedge between the two
        // quads is filled up to the crossing (miter) or by the chord (bevel).
        let (dx, dy) = (c.x - b.x, c.y - b.y);
        let next_length = (dx * dx + dy * dy).sqrt();
        if next_length <= f32::EPSILON {
            continue;
        }
        let next_offset = egui::vec2(-dy / next_length * extent, dx / next_length * extent);
        let (first, second) = (b + offset, b + next_offset);
        let cross = (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x);
        if cross.abs() <= f32::EPSILON {
            continue;
        }
        let t = ((second.x - first.x) * (c.y - b.y) - (second.y - first.y) * (c.x - b.x)) / cross;
        let miter = first + (b - a) * t;
        let mut join = if (miter - b).length() <= BAND_MITER_LIMIT * extent {
            vec![b, first, miter, second]
        } else {
            vec![b, first, second]
        };
        // Non-zero unions need every piece wound the same way.
        if signed_area(&join) < 0.0 {
            join.reverse();
        }
        bands.push(join);
    }
    bands
}

/// Miter limit of the band joins, in half-widths: matches the limit JOSM's
/// partial fill passes to Java's `BasicStroke`.
const BAND_MITER_LIMIT: f32 = 4.0;

/// Adds the partial-fill band along the rings' edges to `mesh`, clipped to the
/// even-odd area the rings enclose. The band is a union of inward quads and
/// their joins, so sharp corners stay inside the area instead of spilling past
/// the opposite edge the way a bare per-edge quad does.
pub fn fill_band_mesh_clipped(
    mesh: &mut Mesh,
    rings: &[(&[Pos2], bool)],
    extent: f32,
    color: Color32,
    step: f32,
) {
    if extent <= 0.0 {
        return;
    }
    let mut band: Vec<Vec<Pos2>> = Vec::new();
    for (ring, outer) in rings {
        band.extend(edge_bands(ring, extent, *outer));
    }
    if band.is_empty() {
        return;
    }
    let pieces: Vec<&[Pos2]> = band.iter().map(Vec::as_slice).collect();
    let clip: Vec<&[Pos2]> = rings.iter().map(|(ring, _)| *ring).collect();
    fill_mesh_step_clipped_slices(mesh, &pieces, color, step, false, &clip, true);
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
        assert_eq!(bands.len(), 8, "four edge quads and four joins");
        // Every piece of a convex ring's band, joins included, lies inside.
        assert!(
            bands.iter().flatten().all(|point| {
                (0.0..=10.0).contains(&point.x) && (0.0..=10.0).contains(&point.y)
            })
        );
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

    /// The seven nodes of way 1038634111 (`landuse=farmland`) from the landuse
    /// demo file, in ring order as (lat, lon). Its southern tip is the sharp
    /// corner the owner reported, where a per-edge band used to spill out.
    const SHARP_WAY: [(f64, f64); 7] = [
        (46.9609522, 28.8269225),
        (46.9606401, 28.8271196),
        (46.9601587, 28.8274550),
        (46.9601226, 28.8274713),
        (46.9599284, 28.8274997),
        (46.9591848, 28.8275160),
        (46.9602516, 28.8258837),
    ];

    /// Projects the way to screen points the way the map does at zoom 18.
    fn sharp_way_ring() -> Vec<Pos2> {
        let (cx, cy) = crate::map::project(46.9593, 28.82745);
        let zoom = 2f64.powi(18) * 256.0 / 360.0;
        SHARP_WAY
            .iter()
            .map(|&(lat, lon)| {
                let (x, y) = crate::map::project(lat, lon);
                Pos2::new(((x - cx) * zoom) as f32, (-(y - cy) * zoom) as f32)
            })
            .collect()
    }

    /// Distance from `point` to the closest ring segment.
    fn ring_distance(ring: &[Pos2], point: Pos2) -> f32 {
        let mut best = f32::INFINITY;
        for index in 0..ring.len() {
            let a = ring[index];
            let b = ring[(index + 1) % ring.len()];
            let ab = b - a;
            let length_sq = ab.length_sq();
            let t = if length_sq <= f32::EPSILON {
                0.0
            } else {
                ((point - a).dot(ab) / length_sq).clamp(0.0, 1.0)
            };
            best = best.min(point.distance(a + ab * t));
        }
        best
    }

    #[test]
    fn partial_fill_band_stays_inside_a_sharp_area_and_covers_the_rim() {
        let ring = sharp_way_ring();
        let rings = [(&ring[..], true)];
        let mut mesh = Mesh::default();
        fill_band_mesh_clipped(&mut mesh, &rings, 25.0, Color32::RED, 2.0);
        assert!(!mesh.is_empty());
        let area = vec![ring.clone()];
        let (min_x, max_x) = ring
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(min, max), point| {
                (min.min(point.x), max.max(point.x))
            });
        let (min_y, max_y) = ring
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(min, max), point| {
                (min.min(point.y), max.max(point.y))
            });
        let mut y = min_y + 1.0;
        while y < max_y {
            let mut x = min_x + 1.0;
            while x < max_x {
                let point = Pos2::new(x, y);
                let count = coverage(&mesh, point);
                if !contains_point(&area, point) {
                    assert_eq!(count, 0, "painted outside the area at {point:?}");
                } else if ring_distance(&ring, point) < 20.0
                    // A scanline fill closes each tip one band short, as the
                    // full-fill test above documents; skip rows near vertices.
                    && ring.iter().all(|vertex| (vertex.y - y).abs() > 4.0)
                {
                    assert!(count >= 1, "band leaves a gap at {point:?}");
                }
                assert!(count <= 1, "double coverage at {point:?}");
                x += 2.0;
            }
            y += 2.0;
        }
    }

    /// Coverage count of every triangle of `mesh` at `point` (0 outside,
    /// 1 inside a well-formed fill, 2 where two bands overlap).
    fn coverage(mesh: &Mesh, point: Pos2) -> usize {
        let edge = |a: Pos2, b: Pos2| {
            (point.x - a.x) * (b.y - a.y) - (point.y - a.y) * (b.x - a.x)
        };
        mesh.indices
            .chunks_exact(3)
            .filter(|triangle| {
                let (a, b, c) = (
                    mesh.vertices[triangle[0] as usize].pos,
                    mesh.vertices[triangle[1] as usize].pos,
                    mesh.vertices[triangle[2] as usize].pos,
                );
                let area = edge(a, b);
                let w0 = edge(b, c) / area;
                let w1 = edge(c, a) / area;
                let w2 = edge(a, b) / area;
                w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0
            })
            .count()
    }

    #[test]
    fn fills_leave_no_horizontal_gaps_or_overlaps() {
        // A concave outer ring around an inner diamond, the shape that made a
        // building fill show a black horizontal slit where the hole closes.
        let outer = vec![
            Pos2::new(-100.0, 0.0),
            Pos2::new(50.0, -20.0),
            Pos2::new(100.0, 50.0),
            Pos2::new(80.0, 200.0),
            Pos2::new(30.0, 180.0),
            Pos2::new(-50.0, 220.0),
            Pos2::new(-120.0, 100.0),
        ];
        let inner = vec![
            Pos2::new(0.0, 60.0),
            Pos2::new(40.0, 100.0),
            Pos2::new(0.0, 140.0),
            Pos2::new(-40.0, 100.0),
        ];
        let rings = vec![outer.clone(), inner.clone()];
        let refs: Vec<&[Pos2]> = rings.iter().map(Vec::as_slice).collect();
        let step = 3.0;
        let mesh = filled_rings_mesh_step_slices(&refs, Color32::RED, step);
        // Every interior sample is covered exactly once, except at the tips
        // where a span appears or disappears inside one band (the band closes
        // with a triangle short of the exact vertex).
        let tips: Vec<f32> = outer
            .iter()
            .chain(&inner)
            .map(|point| point.y)
            .collect();
        let mut y = 0.5;
        while y < 220.0 {
            for (left, right) in spans_at(&rings, y) {
                let mut x = left + 0.25;
                while x < right - 0.25 {
                    let count = coverage(&mesh, Pos2::new(x, y));
                    assert!(count <= 1, "double coverage at ({x}, {y})");
                    if count == 0 {
                        assert!(
                            tips.iter().any(|tip| (tip - y).abs() <= step),
                            "gap at ({x}, {y}) is not at a polygon tip"
                        );
                    }
                    x += 2.0;
                }
            }
            y += 1.0;
        }
        // Nothing is painted outside the polygon.
        for y in (0..220).step_by(5) {
            for x in (-120..100).step_by(5) {
                let point = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
                let inside = spans_at(&rings, point.y)
                    .iter()
                    .any(|(left, right)| point.x >= *left && point.x <= *right);
                if !inside {
                    assert_eq!(coverage(&mesh, point), 0, "painted outside at {point:?}");
                }
            }
        }
        // The single-ring fast path fills its own concave outline the same way.
        let mut single = Mesh::default();
        fill_mesh_step(&mut single, &[outer.clone()], Color32::RED, step, true);
        let mut y = 2.0;
        while y < 218.0 {
            for (left, right) in spans_at(&[outer.clone()], y) {
                let mut x = left + 0.25;
                while x < right - 0.25 {
                    assert!(
                        coverage(&single, Pos2::new(x, y)) <= 1,
                        "double coverage in the single ring at ({x}, {y})"
                    );
                    x += 2.0;
                }
            }
            y += 1.0;
        }
    }
}
