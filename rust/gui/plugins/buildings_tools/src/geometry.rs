//! Planar geometry for one building rectangle.
//!
//! A building is a few metres to a few hundred metres across, so an
//! equirectangular projection around the first corner is accurate enough and
//! keeps the module small: one metre is `1 / R` radians of latitude and
//! `1 / (R cos lat)` radians of longitude.

/// Earth radius in metres, the WGS84 equatorial radius Web Mercator uses.
pub const EARTH_RADIUS: f64 = 6_378_137.0;

/// Shortest side a rectangle may have, in metres. Below this the clicks are
/// treated as a degenerate gesture and no building is created.
pub const MIN_SIDE: f64 = 0.05;

/// A point in the local metric plane: x east, y north, metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y)
    }

    pub fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y)
    }

    pub fn scale(self, factor: f64) -> Self {
        Self::new(self.x * factor, self.y * factor)
    }

    pub fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y
    }

    pub fn length(self) -> f64 {
        self.dot(self).sqrt()
    }

    /// The unit vector, or `None` for a zero-length input.
    pub fn normalized(self) -> Option<Self> {
        let length = self.length();
        (length > 1e-9).then(|| self.scale(1.0 / length))
    }

    /// The unit vector 90 degrees counter-clockwise (to the left).
    pub fn left_normal(self) -> Option<Self> {
        self.normalized().map(|unit| Self::new(-unit.y, unit.x))
    }
}

/// A local tangent-plane projection around one geographic point.
#[derive(Clone, Copy, Debug)]
pub struct Projection {
    lat0: f64,
    lon0: f64,
    cos_lat: f64,
}

impl Projection {
    pub fn new(lat0: f64, lon0: f64) -> Self {
        Self {
            lat0,
            lon0,
            // A degenerate cos at the poles would divide by zero; clamp it.
            cos_lat: lat0.to_radians().cos().abs().max(1e-6),
        }
    }

    pub fn project(&self, lat: f64, lon: f64) -> Point {
        Point::new(
            (lon - self.lon0).to_radians() * EARTH_RADIUS * self.cos_lat,
            (lat - self.lat0).to_radians() * EARTH_RADIUS,
        )
    }

    pub fn unproject(&self, point: Point) -> (f64, f64) {
        (
            self.lat0 + (point.y / EARTH_RADIUS).to_degrees(),
            self.lon0 + (point.x / (EARTH_RADIUS * self.cos_lat)).to_degrees(),
        )
    }
}

/// The rectangle with `a`-`b` as one wall and the depth taken from `c`.
///
/// The depth is the perpendicular distance from `c` to the line `ab`, on
/// `c`'s side, so dragging the wall and clicking the opposite side always
/// produces the building the user outlined. Corners are counter-clockwise
/// starting at `a`; the caller closes the ring.
pub fn rectangle_from_wall(a: Point, b: Point, c: Point) -> Option<[Point; 4]> {
    let wall = b.sub(a);
    if wall.length() < MIN_SIDE {
        return None;
    }
    let normal = wall.left_normal()?;
    let depth = c.sub(a).dot(normal);
    if depth.abs() < MIN_SIDE {
        return None;
    }
    let offset = normal.scale(depth);
    Some([a, b, b.add(offset), a.add(offset)])
}

/// The rectangle with `a` and `c` as opposite corners, sides along `direction`.
///
/// `direction` is the orientation of a selected way (or east for screen axes);
/// `a`-`c` is the diagonal, so the result is aligned to the way rather than to
/// the diagonal.
pub fn rectangle_from_corners(a: Point, c: Point, direction: Point) -> Option<[Point; 4]> {
    let along = direction.normalized()?;
    let across = along.left_normal()?;
    let diagonal = c.sub(a);
    let u = diagonal.dot(along);
    let v = diagonal.dot(across);
    if u.abs() < MIN_SIDE || v.abs() < MIN_SIDE {
        return None;
    }
    let p1 = a.add(along.scale(u));
    let p3 = a.add(across.scale(v));
    Some([a, p1, p1.add(across.scale(v)), p3])
}

/// The rectangle with `a`-`b` as one wall and a fixed signed width.
///
/// A negative width flips the building to the other side of the wall, as in
/// JOSM's Buildings tools.
pub fn rectangle_from_wall_and_width(a: Point, b: Point, width: f64) -> Option<[Point; 4]> {
    let wall = b.sub(a);
    if wall.length() < MIN_SIDE || width.abs() < MIN_SIDE {
        return None;
    }
    let normal = wall.left_normal()?;
    let offset = normal.scale(width);
    Some([a, b, b.add(offset), a.add(offset)])
}

/// `b` moved onto the nearest multiple of `step` from `a`, keeping direction.
///
/// A step of zero (or less) disables the snap. The result is never shorter
/// than one step, so a first click cannot collapse the wall to nothing.
pub fn snap_length(a: Point, b: Point, step: f64) -> Point {
    if step <= 0.0 {
        return b;
    }
    let wall = b.sub(a);
    let length = wall.length();
    if length < 1e-9 {
        return b;
    }
    let snapped = ((length / step).round() * step).max(step);
    a.add(wall.scale(snapped / length))
}

/// Fewest nodes a circle building gets, however small it is.
pub const MIN_CIRCLE_NODES: usize = 16;
/// Most nodes a circle building gets, so a huge circle stays a small edit.
pub const MAX_CIRCLE_NODES: usize = 32;

/// How many nodes approximate a circle of `radius` metres.
///
/// JOSM's circle action draws a regular polygon; a target edge of about two
/// metres keeps small buildings smooth without making a large one expensive,
/// clamped to 16..=32 so every circle is a reasonable way.
pub fn circle_nodes(radius: f64) -> usize {
    if !radius.is_finite() || radius <= 0.0 {
        return MIN_CIRCLE_NODES;
    }
    let circumference = std::f64::consts::TAU * radius;
    ((circumference / 2.0).round() as usize).clamp(MIN_CIRCLE_NODES, MAX_CIRCLE_NODES)
}

/// The node positions of a regular polygon approximating a circle.
///
/// The first node is due east of `center` and the rest run counter-clockwise;
/// the caller closes the ring.
pub fn circle_ring(center: Point, radius: f64, nodes: usize) -> Vec<Point> {
    let nodes = nodes.clamp(3, 256);
    (0..nodes)
        .map(|index| {
            let angle = std::f64::consts::TAU * index as f64 / nodes as f64;
            center.add(Point::new(radius * angle.cos(), radius * angle.sin()))
        })
        .collect()
}

/// Distance from `point` to the segment `a`-`b`, in the plane's units.
fn distance_to_segment(point: Point, a: Point, b: Point) -> f64 {
    let ab = b.sub(a);
    let length_squared = ab.dot(ab);
    if length_squared <= 1e-18 {
        return point.sub(a).length();
    }
    let t = (point.sub(a).dot(ab) / length_squared).clamp(0.0, 1.0);
    point.sub(a.add(ab.scale(t))).length()
}

/// Whether `point` is inside the polygon `ring` (an unclosed ring of at least
/// three points) or within `tolerance` of its edge.
///
/// The even-odd rule handles concave rings (a circle approximation is convex,
/// a building rectangle may not be); the edge distance makes a point exactly on
/// a wall count as inside despite rounding.
pub fn point_in_ring(point: Point, ring: &[Point], tolerance: f64) -> bool {
    if ring.len() < 3 {
        return false;
    }
    let mut inside = false;
    for index in 0..ring.len() {
        let a = ring[index];
        let b = ring[(index + 1) % ring.len()];
        if distance_to_segment(point, a, b) <= tolerance {
            return true;
        }
        if (a.y > point.y) != (b.y > point.y) {
            let x = (b.x - a.x) * (point.y - a.y) / (b.y - a.y) + a.x;
            if point.x < x {
                inside = !inside;
            }
        }
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    fn points_close(a: [Point; 4], b: [Point; 4]) -> bool {
        a.iter()
            .zip(b.iter())
            .all(|(a, b)| close(a.x, b.x) && close(a.y, b.y))
    }

    #[test]
    fn projection_round_trips_metres() {
        let projection = Projection::new(52.5, 13.4);
        let point = projection.project(52.5, 13.4);
        assert!(close(point.x, 0.0) && close(point.y, 0.0));
        let east = projection.project(52.5, 13.4 + 0.001);
        assert!((east.x - 68.1).abs() < 1.0, "1e-3 deg lon at 52.5 is ~68 m");
        let (lat, lon) = projection.unproject(east);
        assert!((lat - 52.5).abs() < 1e-9 && (lon - 13.401).abs() < 1e-9);
    }

    #[test]
    fn a_wall_and_opposite_click_form_the_rectangle_on_that_side() {
        let a = Point::new(0.0, 0.0);
        let b = Point::new(10.0, 0.0);
        // 4 m to the left (north) of the eastward wall.
        let corners = rectangle_from_wall(a, b, Point::new(3.0, 4.0)).unwrap();
        assert!(points_close(
            corners,
            [
                Point::new(0.0, 0.0),
                Point::new(10.0, 0.0),
                Point::new(10.0, 4.0),
                Point::new(0.0, 4.0),
            ]
        ));
        // A click on the other side gives the same rectangle on that side.
        let flipped = rectangle_from_wall(a, b, Point::new(3.0, -4.0)).unwrap();
        assert!(close(flipped[2].y, -4.0));
        // A click on the wall itself is degenerate.
        assert!(rectangle_from_wall(a, b, Point::new(5.0, 0.0)).is_none());
        assert!(rectangle_from_wall(a, a, Point::new(0.0, 4.0)).is_none());
    }

    #[test]
    fn a_diagonal_and_an_orientation_form_an_aligned_rectangle() {
        // 45-degree orientation with a 10 x 4 diagonal gives sides 8 and 5.66.
        let direction = Point::new(1.0, 1.0);
        let corners =
            rectangle_from_corners(Point::new(0.0, 0.0), Point::new(10.0, 6.0), direction).unwrap();
        let along = direction.normalized().unwrap();
        let across = along.left_normal().unwrap();
        assert!(close(corners[1].sub(corners[0]).dot(across), 0.0));
        assert!(close(corners[2].sub(corners[1]).dot(along), 0.0));
        assert!(close(corners[2].sub(corners[0]).x, 10.0));
        // Screen axes: east.
        let axis = rectangle_from_corners(
            Point::new(0.0, 0.0),
            Point::new(8.0, 5.0),
            Point::new(1.0, 0.0),
        )
        .unwrap();
        assert!(points_close(
            axis,
            [
                Point::new(0.0, 0.0),
                Point::new(8.0, 0.0),
                Point::new(8.0, 5.0),
                Point::new(0.0, 5.0),
            ]
        ));
        // A diagonal on one axis is degenerate.
        assert!(
            rectangle_from_corners(
                Point::new(0.0, 0.0),
                Point::new(8.0, 0.0),
                Point::new(1.0, 0.0)
            )
            .is_none()
        );
    }

    #[test]
    fn a_fixed_width_builds_and_a_negative_one_flips_the_side() {
        let a = Point::new(0.0, 0.0);
        let b = Point::new(10.0, 0.0);
        let front = rectangle_from_wall_and_width(a, b, 6.0).unwrap();
        let back = rectangle_from_wall_and_width(a, b, -6.0).unwrap();
        assert!(close(front[2].y, 6.0) && close(back[2].y, -6.0));
        assert!(rectangle_from_wall_and_width(a, b, 0.0).is_none());
    }

    #[test]
    fn a_circle_ring_is_a_regular_polygon_with_a_sensible_node_count() {
        let center = Point::new(100.0, 200.0);
        let ring = circle_ring(center, 10.0, 16);
        assert_eq!(ring.len(), 16);
        for point in &ring {
            assert!((point.sub(center).length() - 10.0).abs() < 1e-9);
        }
        // The first node is due east and the next turns counter-clockwise.
        assert!((ring[0].x - 110.0).abs() < 1e-9 && (ring[0].y - 200.0).abs() < 1e-9);
        assert!(ring[1].y > 200.0);
        // A tiny circle gets the floor, a huge one the ceiling.
        assert_eq!(circle_nodes(0.5), MIN_CIRCLE_NODES);
        assert_eq!(circle_nodes(10_000.0), MAX_CIRCLE_NODES);
        assert_eq!(circle_nodes(f64::NAN), MIN_CIRCLE_NODES);
        // In between the count grows with the circumference.
        assert!(circle_nodes(30.0) >= circle_nodes(5.0));
    }

    #[test]
    fn the_length_snap_keeps_direction_and_rounds_to_the_step() {
        let a = Point::new(0.0, 0.0);
        let snapped = snap_length(a, Point::new(12.3, 0.0), 5.0);
        assert!(close(snapped.x, 10.0) && close(snapped.y, 0.0));
        let up = snap_length(a, Point::new(3.0, 4.0), 2.0);
        assert!(
            (up.length() - 6.0).abs() < 1e-9,
            "5 m rounds to 6 m (half up)"
        );
        // A step larger than the wall never collapses it to zero.
        assert!((snap_length(a, Point::new(0.2, 0.0), 5.0).length() - 5.0).abs() < 1e-9);
        // Zero disables the snap.
        assert_eq!(
            snap_length(a, Point::new(12.3, 0.0), 0.0),
            Point::new(12.3, 0.0)
        );
    }

    #[test]
    fn a_point_in_a_ring_counts_inside_on_the_edge_and_within_tolerance() {
        let square = [
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(10.0, 10.0),
            Point::new(0.0, 10.0),
        ];
        assert!(point_in_ring(Point::new(5.0, 5.0), &square, 0.05));
        assert!(!point_in_ring(Point::new(15.0, 5.0), &square, 0.05));
        assert!(!point_in_ring(Point::new(-0.1, 5.0), &square, 0.05));
        // On the edge, and just within the tolerance of it.
        assert!(point_in_ring(Point::new(0.0, 5.0), &square, 0.05));
        assert!(point_in_ring(Point::new(-0.04, 5.0), &square, 0.05));
        assert!(!point_in_ring(Point::new(-0.06, 5.0), &square, 0.05));
        // A concave ring: the notch is outside, its body inside.
        let notched = [
            Point::new(0.0, 0.0),
            Point::new(10.0, 0.0),
            Point::new(10.0, 10.0),
            Point::new(6.0, 4.0),
            Point::new(4.0, 10.0),
            Point::new(0.0, 10.0),
        ];
        assert!(point_in_ring(Point::new(2.0, 5.0), &notched, 0.0));
        assert!(!point_in_ring(Point::new(5.5, 9.0), &notched, 0.0));
        // Fewer than three points is never a ring.
        assert!(!point_in_ring(Point::new(0.0, 0.0), &square[..2], 1.0));
    }
}
