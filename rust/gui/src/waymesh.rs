//! Thick polyline meshes for way lines.
//!
//! egui tessellates every `Shape::line` of a frame from scratch: for each
//! way it computes the path normals (miter joins, cut off at sharp corners)
//! and expands the stroke into an anti-aliased quad strip. The pan shape
//! cache replays the same line shapes while panning, so that tessellation is
//! paid again on every frame even though nothing about the way changed.
//!
//! This module expands a polyline into the very same triangle mesh once, so a
//! recorded paint can store the mesh and a replay only has to translate its
//! vertices. The geometry mirrors epaint's open-path stroke tessellation at a
//! pixels-per-point of 1: miter joins, a one-point feather for anti-aliasing,
//! both stroke sides and the line caps. Keeping the output identical means
//! the mesh path is a pure caching change, not a change of what is drawn.

use egui::{Color32, Mesh, Pos2, Vec2};

/// Anti-aliasing fringe of the stroke, in points. epaint uses one physical
/// pixel; at the usual 100% scaling one point is one pixel.
const FEATHERING: f32 = 1.0;

/// One path point with the normal that gives the stroke its thickness.
#[derive(Clone, Copy)]
struct PathPoint {
    pos: Pos2,
    normal: Vec2,
    color: Color32,
}

/// Whether the line path is forced for a before/after comparison. Only a test
/// toggles it; the app caches thick recorded strokes as meshes.
#[cfg(test)]
thread_local! {
    static FORCE_LINES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// True when a test asked this thread to keep painting line shapes.
pub fn force_lines() -> bool {
    #[cfg(test)]
    {
        FORCE_LINES.with(|force| force.get())
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// Runs `f` with the old line-shape path, for a screenshot comparison.
#[cfg(test)]
pub fn with_lines<R>(f: impl FnOnce() -> R) -> R {
    struct Reset;

    impl Drop for Reset {
        fn drop(&mut self) {
            FORCE_LINES.with(|force| force.set(false));
        }
    }
    FORCE_LINES.with(|force| force.set(true));
    let _reset = Reset;
    f()
}

/// Whether a stroke is wide enough for the full miter/feather mesh. Below
/// this epaint widens a thin line to the feather width instead.
pub fn is_thick(width: f32) -> bool {
    width > 0.9 * FEATHERING
}

/// Appends the stroke of `points` to `mesh` and returns the vertices added.
///
/// Degenerate input draws nothing rather than a NaN triangle: fewer than two
/// points, a non-finite coordinate, zero width or a transparent colour. A
/// single repeated point, zero-length segments and very short segments are
/// all collapsed by the normal computation below.
pub fn append_thick_polyline(
    mesh: &mut Mesh,
    points: &[Pos2],
    width: f32,
    color: Color32,
) -> usize {
    if points.len() < 2
        || !width.is_finite()
        || width <= 0.0
        || color.a() == 0
        || points
            .iter()
            .any(|point| !point.x.is_finite() || !point.y.is_finite())
    {
        return 0;
    }
    let mut path = Vec::with_capacity(points.len() + 2);
    path_normals(points, |_| color, &mut path);
    let before = mesh.vertices.len();
    stroke_open(mesh, &path, width);
    mesh.vertices.len() - before
}

/// Appends a stroke whose colour changes along the line: one colour per path
/// point, interpolated across each segment by the tessellator. This is the GPX
/// speed/elevation gradient; it is still one mesh, so the cost stays the same
/// as a single-colour stroke.
pub fn append_thick_polyline_colored(
    mesh: &mut Mesh,
    points: &[Pos2],
    colors: &[Color32],
    width: f32,
) -> usize {
    if points.len() < 2
        || colors.len() != points.len()
        || !width.is_finite()
        || width <= 0.0
        || colors.iter().all(|color| color.a() == 0)
        || points
            .iter()
            .any(|point| !point.x.is_finite() || !point.y.is_finite())
    {
        return 0;
    }
    let mut path = Vec::with_capacity(points.len() + 2);
    path_normals(points, |index| colors[index], &mut path);
    let before = mesh.vertices.len();
    stroke_open(mesh, &path, width);
    mesh.vertices.len() - before
}

/// Expands `points` into a stroke mesh with the same geometry epaint uses for
/// an open `Shape::line` at 100% scaling.
#[cfg(test)]
pub fn thick_polyline(points: &[Pos2], width: f32, color: Color32) -> Mesh {
    let mut mesh = Mesh::default();
    append_thick_polyline(&mut mesh, points, width, color);
    mesh
}

/// A copy of `mesh` moved by `delta` in one pass over its vertices. The pan
/// cache replays the same recorded mesh every frame, so translating while
/// copying is cheaper than cloning and then translating in place.
#[cfg(test)]
pub fn translated(mesh: &Mesh, delta: Vec2) -> Mesh {
    let mut out = Mesh::default();
    append_translated(&mut out, mesh, delta);
    out
}

/// Appends `mesh` moved by `delta` to `out`, keeping vertex and triangle
/// order. Consecutive recorded meshes can be replayed as one shape this way.
pub fn append_translated(out: &mut Mesh, mesh: &Mesh, delta: Vec2) {
    let base = out.vertices.len() as u32;
    out.vertices
        .extend(mesh.vertices.iter().map(|vertex| egui::epaint::Vertex {
            pos: vertex.pos + delta,
            ..*vertex
        }));
    out.indices.extend(mesh.indices.iter().map(|index| index + base));
}

/// Vertices [`append_thick_polyline`] will add, without building the mesh.
///
/// This is the cost the map plans and charges a way with; it must stay in
/// step with the builder, which a test checks against the real mesh.
pub fn stroke_cost(points: &[Pos2], width: f32, color: Color32) -> usize {
    if points.len() < 2
        || !width.is_finite()
        || width <= 0.0
        || color.a() == 0
        || points
            .iter()
            .any(|point| !point.x.is_finite() || !point.y.is_finite())
    {
        return 0;
    }
    let mut path = Vec::with_capacity(points.len() + 2);
    path_normals(points, |_| color, &mut path);
    if !is_thick(width) {
        3 * path.len()
    } else {
        4 * path.len()
    }
}

/// Path normals of an open polyline: miter joins, with a two-point cut at
/// corners sharper than a right angle. A zero-length segment keeps the
/// previous normal; when both sides vanish the normal stays zero instead of
/// dividing by zero (epaint's algorithm produces NaN for three identical
/// points, which a way with duplicate consecutive nodes can have).
fn path_normals(points: &[Pos2], color_at: impl Fn(usize) -> Color32, path: &mut Vec<PathPoint>) {
    let n = points.len();
    if n < 2 {
        return;
    }
    if n == 2 {
        let normal = (points[1] - points[0]).normalized().rot90();
        path.push(PathPoint {
            pos: points[0],
            normal,
            color: color_at(0),
        });
        path.push(PathPoint {
            pos: points[1],
            normal,
            color: color_at(1),
        });
        return;
    }
    let mut n0 = (points[1] - points[0]).normalized().rot90();
    path.push(PathPoint {
        pos: points[0],
        normal: n0,
        color: color_at(0),
    });
    for i in 1..n - 1 {
        let mut n1 = (points[i + 1] - points[i]).normalized().rot90();
        if n0 == Vec2::ZERO {
            n0 = n1;
        } else if n1 == Vec2::ZERO {
            n1 = n0;
        }
        let normal = (n0 + n1) * 0.5;
        let length_sq = normal.length_sq();
        if length_sq < 0.5 {
            // Sharper than a right angle: cut the corner into two points so
            // the miter does not spike out.
            let center_normal = normal.normalized();
            let n0c = (n0 + center_normal) * 0.5;
            let n1c = (n1 + center_normal) * 0.5;
            let (l0, l1) = (n0c.length_sq(), n1c.length_sq());
            if l0 > f32::EPSILON {
                path.push(PathPoint {
                    pos: points[i],
                    normal: n0c / l0,
                    color: color_at(i),
                });
            }
            if l1 > f32::EPSILON {
                path.push(PathPoint {
                    pos: points[i],
                    normal: n1c / l1,
                    color: color_at(i),
                });
            }
        } else {
            path.push(PathPoint {
                pos: points[i],
                normal: normal / length_sq,
                color: color_at(i),
            });
        }
        n0 = n1;
    }
    path.push(PathPoint {
        pos: points[n - 1],
        normal: (points[n - 1] - points[n - 2]).normalized().rot90(),
        color: color_at(n - 1),
    });
}

/// Expands the path into an anti-aliased stroke, both sides, with caps.
fn stroke_open(mesh: &mut Mesh, path: &[PathPoint], width: f32) {
    let n = path.len();
    if n < 2 {
        return;
    }
    if !is_thick(width) {
        // Thinner than a pixel: epaint widens the stroke to the feather width
        // and fades the middle instead, to avoid severe aliasing.
        let opacity = width / FEATHERING;
        let base = mesh.vertices.len() as u32;
        let mut i0 = n - 1;
        for (i1, point) in path.iter().enumerate() {
            let (p, normal) = (point.pos, point.normal);
            let middle = point.color.gamma_multiply(opacity);
            mesh.colored_vertex(p + normal * FEATHERING, Color32::TRANSPARENT);
            mesh.colored_vertex(p, middle);
            mesh.colored_vertex(p - normal * FEATHERING, Color32::TRANSPARENT);
            if i1 > 0 {
                let (a, b) = (base + 3 * i0 as u32, base + 3 * i1 as u32);
                mesh.add_triangle(a, a + 1, b);
                mesh.add_triangle(a + 1, b, b + 1);
                mesh.add_triangle(a + 1, a + 2, b + 1);
                mesh.add_triangle(a + 2, b + 1, b + 2);
            }
            i0 = i1;
        }
        return;
    }
    let inner = 0.5 * (width - FEATHERING);
    let outer = 0.5 * (width + FEATHERING);
    let base = mesh.vertices.len() as u32;
    // Start cap: the outer corners are extruded backwards by one feather.
    {
        let PathPoint { pos, normal, color } = path[0];
        let back = normal.rot90() * FEATHERING;
        mesh.colored_vertex(pos + normal * outer + back, Color32::TRANSPARENT);
        mesh.colored_vertex(pos + normal * inner, color);
        mesh.colored_vertex(pos - normal * inner, color);
        mesh.colored_vertex(pos - normal * outer + back, Color32::TRANSPARENT);
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    for i in 1..n - 1 {
        let PathPoint { pos, normal, color } = path[i];
        mesh.colored_vertex(pos + normal * outer, Color32::TRANSPARENT);
        mesh.colored_vertex(pos + normal * inner, color);
        mesh.colored_vertex(pos - normal * inner, color);
        mesh.colored_vertex(pos - normal * outer, Color32::TRANSPARENT);
        let (a, b) = (base + 4 * (i as u32 - 1), base + 4 * i as u32);
        mesh.add_triangle(a, a + 1, b);
        mesh.add_triangle(a + 1, b, b + 1);
        mesh.add_triangle(a + 1, a + 2, b + 1);
        mesh.add_triangle(a + 2, b + 1, b + 2);
        mesh.add_triangle(a + 2, a + 3, b + 2);
        mesh.add_triangle(a + 3, b + 2, b + 3);
    }
    {
        let PathPoint { pos, normal, color } = path[n - 1];
        let back = -normal.rot90() * FEATHERING;
        mesh.colored_vertex(pos + normal * outer + back, Color32::TRANSPARENT);
        mesh.colored_vertex(pos + normal * inner, color);
        mesh.colored_vertex(pos - normal * inner, color);
        mesh.colored_vertex(pos - normal * outer + back, Color32::TRANSPARENT);
        let (a, b) = (base + 4 * (n as u32 - 2), base + 4 * (n as u32 - 1));
        mesh.add_triangle(a, a + 1, b);
        mesh.add_triangle(a + 1, b, b + 1);
        mesh.add_triangle(a + 1, a + 2, b + 1);
        mesh.add_triangle(a + 2, b + 1, b + 2);
        mesh.add_triangle(a + 2, a + 3, b + 2);
        mesh.add_triangle(a + 3, b + 2, b + 3);
        // The extension: the end cap itself.
        mesh.add_triangle(b, b + 1, b + 2);
        mesh.add_triangle(b, b + 2, b + 3);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    fn assert_finite(mesh: &Mesh) {
        for vertex in &mesh.vertices {
            assert!(
                vertex.pos.x.is_finite() && vertex.pos.y.is_finite(),
                "non-finite vertex at {:?}",
                vertex.pos
            );
        }
        assert!(mesh.is_valid(), "mesh indices must stay in range");
    }

    #[test]
    fn a_straight_way_is_one_quad_per_side() {
        let mesh = thick_polyline(&[pos2(0.0, 0.0), pos2(100.0, 0.0)], 4.0, Color32::RED);
        // Two path points, four stroke vertices each (outer, inner, inner, outer).
        assert_eq!(mesh.vertices.len(), 8);
        // Two cap triangles at each end plus the six joining them.
        assert_eq!(mesh.indices.len(), 30);
        assert_finite(&mesh);
        // The horizontal line is symmetric around y = 0.
        let ys: Vec<f32> = mesh.vertices.iter().map(|vertex| vertex.pos.y).collect();
        assert!(ys.iter().any(|y| *y < 0.0) && ys.iter().any(|y| *y > 0.0));
        // Every opaque vertex sits within half the width of the centre line.
        for vertex in &mesh.vertices {
            if vertex.color.a() > 0 {
                assert!(vertex.pos.y.abs() <= 2.0 + f32::EPSILON);
            }
        }
    }

    #[test]
    fn an_l_shaped_way_gets_a_miter_join() {
        let points = [pos2(0.0, 0.0), pos2(100.0, 0.0), pos2(100.0, 100.0)];
        let mesh = thick_polyline(&points, 4.0, Color32::RED);
        // Three path points, four vertices each.
        assert_eq!(mesh.vertices.len(), 12);
        assert_finite(&mesh);
        // The join at the corner is one miter point: inside and outside of it
        // lie on opposite diagonals for a right angle.
        let corner: Vec<Pos2> = mesh
            .vertices
            .iter()
            .map(|vertex| vertex.pos)
            .filter(|pos| (pos.x - 100.0).abs() <= 3.0 && pos.y.abs() <= 3.0)
            .collect();
        assert!(
            corner.iter().any(|pos| pos.x > 100.0 && pos.y < 0.0),
            "expected an outer miter point, got {corner:?}"
        );
        assert!(
            corner.iter().any(|pos| pos.x < 100.0 && pos.y > 0.0),
            "expected an inner miter point, got {corner:?}"
        );
    }

    #[test]
    fn a_closed_way_keeps_both_seams() {
        // Closed ways are painted as open lines with the first node repeated.
        let points = [
            pos2(0.0, 0.0),
            pos2(50.0, 0.0),
            pos2(50.0, 50.0),
            pos2(0.0, 50.0),
            pos2(0.0, 0.0),
        ];
        let mesh = thick_polyline(&points, 3.0, Color32::RED);
        assert_eq!(mesh.vertices.len(), 4 * points.len());
        assert_finite(&mesh);
    }

    #[test]
    fn degenerate_ways_draw_no_nan() {
        // A single point is not a line.
        assert!(thick_polyline(&[pos2(1.0, 2.0)], 4.0, Color32::RED).is_empty());
        assert!(thick_polyline(&[], 4.0, Color32::RED).is_empty());
        assert!(thick_polyline(&[pos2(1.0, 2.0), pos2(3.0, 4.0)], 0.0, Color32::RED).is_empty());
        assert!(
            thick_polyline(&[pos2(1.0, 2.0), pos2(3.0, 4.0)], 4.0, Color32::TRANSPARENT).is_empty()
        );
        // Duplicate consecutive nodes and a way that never moves.
        for points in [
            vec![pos2(0.0, 0.0), pos2(0.0, 0.0), pos2(10.0, 0.0)],
            vec![pos2(0.0, 0.0); 5],
            vec![
                pos2(0.0, 0.0),
                pos2(1.0, 0.0),
                pos2(1.0, 0.0),
                pos2(0.0, 0.0),
            ],
            vec![pos2(0.0, 0.0), pos2(1e-6, 0.0)],
            vec![pos2(0.0, 0.0), pos2(0.0, 1e-6)],
        ] {
            let mesh = thick_polyline(&points, 4.0, Color32::RED);
            assert_finite(&mesh);
        }
        // Huge coordinate ranges: the offsets are below f32 resolution but
        // must stay finite.
        let huge = [
            pos2(-1e9, -1e9),
            pos2(0.0, 0.0),
            pos2(1e9, 1e9),
            pos2(1e9, -1e9),
            pos2(-1e9, 1e9),
        ];
        let mesh = thick_polyline(&huge, 8.0, Color32::RED);
        assert_finite(&mesh);
    }

    /// The previous implementation: what egui's own tessellator makes of the
    /// same line shape. The mesh must reproduce it exactly, or the caching
    /// change would alter the picture.
    fn tessellate_line(points: &[Pos2], width: f32, color: Color32) -> Mesh {
        let mut tessellator = egui::epaint::Tessellator::new(
            1.0,
            egui::epaint::TessellationOptions::default(),
            [1, 1],
            Vec::new(),
        );
        let mut out = Mesh::default();
        tessellator.tessellate_path(
            &egui::epaint::PathShape::line(points.to_vec(), egui::Stroke::new(width, color)),
            &mut out,
        );
        out
    }

    fn assert_same_mesh(actual: &Mesh, expected: &Mesh) {
        for (i, (a, b)) in actual.vertices.iter().zip(&expected.vertices).enumerate() {
            assert!(
                (a.pos - b.pos).length() < 1e-5,
                "vertex {i} moved: {:?} != {:?}",
                a.pos,
                b.pos
            );
            assert_eq!(a.color, b.color, "vertex {i} colour");
        }
        assert_eq!(actual.vertices.len(), expected.vertices.len());
        assert_eq!(actual.indices, expected.indices);
    }

    #[test]
    fn the_mesh_is_the_line_tessellation() {
        let lines: Vec<Vec<Pos2>> = vec![
            vec![pos2(10.0, 10.0), pos2(110.0, 10.0)],
            vec![pos2(10.0, 10.0), pos2(60.0, 40.0), pos2(110.0, 10.0)],
            vec![
                pos2(10.0, 10.0),
                pos2(60.0, 80.0),
                pos2(60.0, 20.0),
                pos2(110.0, 20.0),
            ],
            vec![
                pos2(10.0, 10.0),
                pos2(10.0, 10.0),
                pos2(50.0, 30.0),
                pos2(90.0, 10.0),
            ],
            vec![
                pos2(10.0, 10.0),
                pos2(50.0, 10.0),
                pos2(50.0, 50.0),
                pos2(10.0, 50.0),
                pos2(10.0, 10.0),
            ],
        ];
        for points in lines {
            for width in [0.5f32, 1.0, 2.0, 5.0] {
                let color = Color32::from_rgba_unmultiplied(200, 100, 50, 220);
                let expected = tessellate_line(&points, width, color);
                let actual = thick_polyline(&points, width, color);
                eprintln!("case points {points:?} width {width}");
                assert_same_mesh(&actual, &expected);
            }
        }
    }

    #[test]
    fn a_coloured_line_carries_the_colour_of_each_point() {
        let points = [pos2(0.0, 0.0), pos2(50.0, 0.0), pos2(100.0, 0.0)];
        let colors = [Color32::RED, Color32::GREEN, Color32::BLUE];
        let mut mesh = Mesh::default();
        let added = append_thick_polyline_colored(&mut mesh, &points, &colors, 4.0);
        assert_eq!(added, 12);
        assert_finite(&mesh);
        for (x, color) in [(0.0, Color32::RED), (50.0, Color32::GREEN), (100.0, Color32::BLUE)] {
            assert!(
                mesh.vertices
                    .iter()
                    .any(|vertex| vertex.pos.x == x && vertex.color == color),
                "no opaque {color:?} vertex at x = {x}"
            );
        }
        // The colour slice must cover every point.
        assert_eq!(append_thick_polyline_colored(&mut mesh, &points, &colors[..2], 4.0), 0);
        // All transparent draws nothing.
        assert_eq!(
            append_thick_polyline_colored(&mut mesh, &points, &[Color32::TRANSPARENT; 3], 4.0),
            0
        );
    }

    #[test]
    fn translating_a_mesh_moves_every_vertex() {
        let mesh = thick_polyline(
            &[pos2(0.0, 0.0), pos2(10.0, 0.0), pos2(10.0, 10.0)],
            3.0,
            Color32::RED,
        );
        let delta = Vec2::new(7.5, -3.0);
        let moved = translated(&mesh, delta);
        assert_eq!(moved.indices, mesh.indices);
        assert_eq!(moved.texture_id, mesh.texture_id);
        for (a, b) in moved.vertices.iter().zip(&mesh.vertices) {
            assert_eq!(a.pos, b.pos + delta);
            assert_eq!(a.color, b.color);
        }
    }

    #[test]
    fn the_stroke_cost_is_the_built_vertex_count() {
        let lines: Vec<Vec<Pos2>> = vec![
            vec![pos2(10.0, 10.0), pos2(110.0, 10.0)],
            vec![pos2(10.0, 10.0), pos2(60.0, 40.0), pos2(110.0, 10.0)],
            // Sharp corners expand a path point into two.
            vec![
                pos2(10.0, 10.0),
                pos2(60.0, 11.0),
                pos2(20.0, 20.0),
                pos2(60.0, 30.0),
                pos2(10.0, 40.0),
            ],
            vec![pos2(10.0, 10.0), pos2(10.0, 10.0), pos2(50.0, 30.0)],
        ];
        for points in lines {
            for width in [0.5f32, 1.0, 2.0, 5.0] {
                let color = Color32::from_rgba_unmultiplied(200, 100, 50, 220);
                assert_eq!(
                    stroke_cost(&points, width, color),
                    thick_polyline(&points, width, color).vertices.len(),
                    "{points:?} at width {width}"
                );
            }
        }
    }

    #[test]
    fn a_mesh_never_costs_more_than_the_line_estimate() {
        for points in [2usize, 3, 5, 20, 100] {
            let line: Vec<Pos2> = (0..points)
                .map(|i| pos2(i as f32 * 3.0, (i as f32 * 7.0).sin() * 4.0))
                .collect();
            for width in [0.5f32, 1.0, 2.0, 6.0] {
                let mesh = thick_polyline(&line, width, Color32::RED);
                assert!(
                    crate::budget::mesh_cost(mesh.vertices.len())
                        <= crate::budget::line_cost(points),
                    "{points} points at width {width}: mesh {} > line estimate {}",
                    mesh.vertices.len(),
                    crate::budget::line_cost(points)
                );
            }
        }
    }
}
