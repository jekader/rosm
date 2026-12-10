//! Headless port of JOSM's `OrthogonalizeAction` geometry
//! (`src/org/openstreetmap/josm/actions/OrthogonalizeAction.java`).
//!
//! Aligns the edges of ways so all angles are 90 or 180 degrees. Coordinates are the
//! projected EastNorth values JOSM works with (the app feeds EPSG:3857 metres); ways are
//! lists of point indices, shared indices meaning shared nodes.
//!
//! The unit tests mirror JOSM's own `OrthogonalizeActionTest`, and the workflow oracle
//! records `OrthogonalizeAction.orthogonalize(selection)` for the integration cases.

use std::collections::{BTreeSet, HashSet};

/// A projected coordinate (JOSM `EastNorth`): (east, north).
pub type Point = (f64, f64);

const EPSILON: f64 = 1e-6;
/// Excepted deviation from 0/90/180/360 degrees, within a way (`TOLERANCE1`).
const TOLERANCE1: f64 = std::f64::consts::PI / 4.0;
/// Excepted deviation between ways (`TOLERANCE2`).
const TOLERANCE2: f64 = std::f64::consts::PI / 4.0;

/// Errors of the orthogonalize algorithm (the Java `InvalidUserInputException` messages,
/// `RejectedAngleException` and the internal `JosmRuntimeException` checks).
#[derive(Debug, PartialEq, Eq)]
pub enum OrthoError {
    /// Neither ways nor more than two nodes were usable.
    Usage,
    /// A selected way has an angle that is not approximately 90 or 180 degrees.
    RejectedAngle,
    /// A way direction could not be made consistent with the others.
    NotSimilarDirection,
    /// An internal consistency check failed (JOSM's `JosmRuntimeException`).
    Internal,
    /// A heading node would have moved (`AssertionError` in the original).
    HeadingChanged,
    /// The single selected node has no usable right-angle position.
    UnableToOrthogonalize(usize),
}

impl std::fmt::Display for OrthoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OrthoError::Usage => write!(f, "usage"),
            OrthoError::RejectedAngle => write!(
                f,
                "Please select ways with angles of approximately 90 or 180 degrees."
            ),
            OrthoError::NotSimilarDirection => write!(
                f,
                "Please make sure all selected ways head in a similar direction or orthogonalize them one by one."
            ),
            OrthoError::Internal => write!(f, "orthogonalize error"),
            OrthoError::HeadingChanged => write!(f, "heading node has changed"),
            OrthoError::UnableToOrthogonalize(node) => {
                write!(f, "Unable to orthogonalize point {node}")
            }
        }
    }
}

impl std::error::Error for OrthoError {}

fn add(a: Point, b: Point) -> Point {
    (a.0 + b.0, a.1 + b.1)
}

fn sub(a: Point, b: Point) -> Point {
    (a.0 - b.0, a.1 - b.1)
}

/// `PolarCoor.computeAngle(to, from)`: angle of the vector `from -> to`.
fn polar(from: Point, to: Point) -> f64 {
    (to.1 - from.1).atan2(to.0 - from.0)
}

/// `EastNorth.distance`.
fn distance(a: Point, b: Point) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// `EastNorth.getCenter`.
fn center(a: Point, b: Point) -> Point {
    ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
}

/// `Geometry.getSegmentAngle`.
fn segment_angle(p1: Point, p2: Point) -> f64 {
    (p2.1 - p1.1).atan2(p2.0 - p1.0)
}

/// `Geometry.getCornerAngle`.
fn corner_angle(p1: Point, common: Point, p3: Point) -> f64 {
    let mut result = segment_angle(common, p1) - segment_angle(common, p3);
    if result <= -std::f64::consts::PI {
        result += 2.0 * std::f64::consts::PI;
    }
    if result > std::f64::consts::PI {
        result -= 2.0 * std::f64::consts::PI;
    }
    result
}

/// `Geometry.getNormalizedAngleInDegrees`.
fn normalized_angle_in_degrees(angle: f64) -> f64 {
    (180.0 * angle / std::f64::consts::PI).abs()
}

/// `Geometry.getCentroidEN` for the right-angle positions (the f64 form of the BigDecimal
/// polygon centroid; the difference is far below the recorded tolerance).
fn centroid_en(points: &[Point]) -> Point {
    match points.len() {
        0 => (0.0, 0.0),
        1 => points[0],
        2 => center(points[0], points[1]),
        size => {
            let mut area = 0.0;
            let mut north = 0.0;
            let mut east = 0.0;
            for i in 0..size {
                let n0 = points[i];
                let n1 = points[(i + 1) % size];
                let k = n0.0 * n1.1 - n0.1 * n1.0;
                area += k;
                east += k * (n0.0 + n1.0);
                north += k * (n0.1 + n1.1);
            }
            area *= 3.0;
            if area != 0.0 {
                (east / area, north / area)
            } else {
                (0.0, 0.0)
            }
        }
    }
}

/// `OrthogonalizeAction.EN.rotateCC`.
fn rotate_cc(pivot: Point, en: Point, angle: f64) -> Point {
    let (sin_phi, cos_phi) = angle.sin_cos();
    let x = en.0 - pivot.0;
    let y = en.1 - pivot.1;
    (
        cos_phi * x - sin_phi * y + pivot.0,
        sin_phi * x + cos_phi * y + pivot.1,
    )
}

/// `OrthogonalizeAction.Direction`, in ordinal order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Direction {
    Right,
    Up,
    Left,
    Down,
}

impl Direction {
    /// `changeBy`: rotate counter-clockwise by 90-degree increments.
    fn change_by(self, direction_change: i32) -> Direction {
        let mut tmp = (self as i32 + direction_change) % 4;
        if tmp < 0 {
            tmp += 4;
        }
        [
            Direction::Right,
            Direction::Up,
            Direction::Left,
            Direction::Down,
        ][tmp as usize]
    }
}

/// `OrthogonalizeAction.WayData`.
struct WayData<'a> {
    way_nodes: &'a [usize],
    seg_directions: Vec<Direction>,
    seg_sum: Point,
    heading: f64,
}

impl<'a> WayData<'a> {
    fn new(way_nodes: &'a [usize]) -> Self {
        Self {
            way_nodes,
            seg_directions: vec![Direction::Right; way_nodes.len().saturating_sub(1)],
            seg_sum: (0.0, 0.0),
            heading: 0.0,
        }
    }

    fn n_seg(&self) -> usize {
        self.way_nodes.len().saturating_sub(1)
    }

    /// `calcDirections`: estimate the segment directions from an initial one and the way's
    /// heading from the summed horizontal/vertical segments.
    fn calc_directions(&mut self, points: &[Point], initial: Direction) -> Result<(), OrthoError> {
        let n_node = self.way_nodes.len();
        let n_seg = self.n_seg();
        let en: Vec<Point> = self.way_nodes.iter().map(|&i| points[i]).collect();
        let mut direction = initial;
        if n_seg > 0 {
            self.seg_directions[0] = direction;
        }
        for i in 0..n_seg.saturating_sub(1) {
            let h1 = polar(en[i], en[i + 1]);
            let h2 = polar(en[i + 1], en[i + 2]);
            direction = direction.change_by(
                angle_to_direction_change(h2 - h1, TOLERANCE1)
                    .map_err(|_| OrthoError::RejectedAngle)?,
            );
            self.seg_directions[i + 1] = direction;
        }

        let mut h = (0.0, 0.0);
        let mut v = (0.0, 0.0);
        for i in 0..n_seg {
            let segment = sub(en[i + 1], en[i]);
            match self.seg_directions[i] {
                Direction::Right => h = add(h, segment),
                Direction::Up => v = add(v, segment),
                Direction::Left => h = sub(h, segment),
                Direction::Down => v = sub(v, segment),
            }
        }
        // Rotate the vertical vector by 90 degrees (clockwise) and add it to the horizontal one.
        self.seg_sum = add(h, (v.1, -v.0));
        self.heading = polar((0.0, 0.0), self.seg_sum);
        let _ = n_node;
        Ok(())
    }
}

/// `standardAngle0to2PI`.
fn standard_angle_0_to_2pi(mut a: f64) -> f64 {
    let two_pi = 2.0 * std::f64::consts::PI;
    while a >= two_pi {
        a -= two_pi;
    }
    while a < 0.0 {
        a += two_pi;
    }
    a
}

/// `standardAngleMPItoPI`.
fn standard_angle_mpi_to_pi(mut a: f64) -> f64 {
    let pi = std::f64::consts::PI;
    while a > pi {
        a -= 2.0 * pi;
    }
    while a <= -pi {
        a += 2.0 * pi;
    }
    a
}

/// `angleToDirectionChange`: 0, 1, -1 or 2 quarter turns, or `Err` for a rejected angle.
fn angle_to_direction_change(a: f64, delta_max: f64) -> Result<i32, ()> {
    let a = standard_angle_mpi_to_pi(a);
    let d0 = a.abs();
    let d90 = (a - std::f64::consts::PI / 2.0).abs();
    let dm90 = (a + std::f64::consts::PI / 2.0).abs();
    if d0 < delta_max {
        Ok(0)
    } else if d90 < delta_max {
        Ok(1)
    } else if dm90 < delta_max {
        Ok(-1)
    } else {
        let a = standard_angle_0_to_2pi(a);
        let d180 = (a - std::f64::consts::PI).abs();
        if d180 < delta_max { Ok(2) } else { Err(()) }
    }
}

/// The main `orthogonalize(wayDataList, headingNodes)` algorithm: moves all nodes so the
/// ways are made of horizontal/vertical segments, returns the moves as (index, dx, dy).
fn orthogonalize_ways(
    points: &[Point],
    way_node_lists: &[Vec<usize>],
    heading_nodes: &[usize],
) -> Result<Vec<(usize, f64, f64)>, OrthoError> {
    let mut ways: Vec<WayData> = way_node_lists.iter().map(|w| WayData::new(w)).collect();
    let heading_all;
    if heading_nodes.is_empty() {
        ways[0].calc_directions(points, Direction::Right)?;
        let ref_heading = ways[0].heading;
        let mut tot_sum = (0.0, 0.0);
        for w in ways.iter_mut() {
            w.calc_directions(points, Direction::Right)?;
            let offset = angle_to_direction_change(w.heading - ref_heading, TOLERANCE2)
                .map_err(|_| OrthoError::NotSimilarDirection)?;
            w.calc_directions(points, Direction::Right.change_by(offset))?;
            if angle_to_direction_change(ref_heading - w.heading, TOLERANCE2).is_err() {
                return Err(OrthoError::Internal);
            }
            tot_sum = add(tot_sum, w.seg_sum);
        }
        heading_all = polar((0.0, 0.0), tot_sum);
    } else {
        heading_all = polar(points[heading_nodes[0]], points[heading_nodes[1]]);
        for w in ways.iter_mut() {
            w.calc_directions(points, Direction::Right)?;
            let offset = angle_to_direction_change(w.heading - heading_all, TOLERANCE2)
                .map_err(|_| OrthoError::NotSimilarDirection)?;
            w.calc_directions(points, Direction::Right.change_by(offset))?;
        }
    }

    let all_nodes: BTreeSet<usize> = ways
        .iter()
        .flat_map(|w| w.way_nodes.iter().copied())
        .collect();

    // The pivot (rotation center) is the centroid of all nodes.
    let mut pivot = (0.0, 0.0);
    for &n in &all_nodes {
        pivot = add(pivot, points[n]);
    }
    let count = all_nodes.len() as f64;
    pivot = (pivot.0 / count, pivot.1 / count);

    let mut n_x = vec![0.0_f64; points.len()];
    let mut n_y = vec![0.0_f64; points.len()];
    for &n in &all_nodes {
        let tmp = rotate_cc(pivot, points[n], -heading_all);
        n_x[n] = tmp.0;
        n_y[n] = tmp.1;
    }

    // Orthogonalize: walk each horizontal/vertical string of segments and average the
    // perpendicular coordinates.
    for vertical in [false, true] {
        let orientation: &[Direction] = if vertical {
            &[Direction::Up, Direction::Down]
        } else {
            &[Direction::Right, Direction::Left]
        };
        let mut s: BTreeSet<usize> = all_nodes.clone();
        let size = s.len();
        for _ in 0..size {
            if s.is_empty() {
                break;
            }
            let dummy_n = *s.iter().next().expect("non-empty");
            let mut cs: HashSet<usize> = HashSet::new();
            cs.insert(dummy_n);
            let mut something_happened = true;
            while something_happened {
                something_happened = false;
                for w in &ways {
                    for i in 0..w.n_seg() {
                        let n1 = w.way_nodes[i];
                        let n2 = w.way_nodes[i + 1];
                        if orientation.contains(&w.seg_directions[i]) {
                            if cs.contains(&n1) && !cs.contains(&n2) {
                                cs.insert(n2);
                                something_happened = true;
                            }
                            if cs.contains(&n2) && !cs.contains(&n1) {
                                cs.insert(n1);
                                something_happened = true;
                            }
                        }
                    }
                }
            }

            let mut average = 0.0;
            for &n in &cs {
                s.remove(&n);
                average += if vertical { n_x[n] } else { n_y[n] };
            }
            average /= cs.len() as f64;

            // If one of the nodes is a heading node, forget about the average.
            for &fn_ in heading_nodes {
                if cs.contains(&fn_) {
                    average = if vertical { n_x[fn_] } else { n_y[fn_] };
                }
            }

            // Pathological case #7889: both heading nodes in one vertical string.
            if vertical && heading_nodes.len() == 2 && heading_nodes.iter().all(|h| cs.contains(h))
            {
                continue;
            }

            for &n in &cs {
                if vertical {
                    n_x[n] = average;
                } else {
                    n_y[n] = average;
                }
            }
        }
        if !s.is_empty() {
            return Err(OrthoError::Internal);
        }
    }

    // Rotate back.
    let mut moves = Vec::new();
    for &n in &all_nodes {
        let tmp = rotate_cc(pivot, (n_x[n], n_y[n]), heading_all);
        let dx = tmp.0 - points[n].0;
        let dy = tmp.1 - points[n].1;
        if heading_nodes.contains(&n) {
            if dx.abs() > (EPSILON * tmp.0).abs() || dy.abs() > (EPSILON * tmp.0).abs() {
                return Err(OrthoError::HeadingChanged);
            }
        } else {
            moves.push((n, dx, dy));
        }
    }
    Ok(moves)
}

/// `orthogonalize(wayDataList, singleNode)`: move one node to the right-angle position of
/// the ways it belongs to.
fn orthogonalize_single(
    points: &[Point],
    ways: &[Vec<usize>],
    single_node: usize,
) -> Result<Vec<(usize, f64, f64)>, OrthoError> {
    let mut right_angle_positions: Vec<Point> = Vec::new();
    let way_count = ways.len();
    for wd in ways {
        let n = wd.len();
        let Some(i) = wd.iter().position(|&node| node == single_node) else {
            continue;
        };
        let (n0, n2) = if i == 0 && n >= 3 && wd[n - 1] == single_node {
            (wd[n - 2], wd[1])
        } else if i > 0 && i < n - 1 {
            (wd[i - 1], wd[i + 1])
        } else {
            continue;
        };
        let n0en = points[n0];
        let n1en = points[single_node];
        let n2en = points[n2];
        let angle = normalized_angle_in_degrees(corner_angle(n0en, n1en, n2en));
        if way_count == 1 || (80.0..=100.0).contains(&angle) {
            let c = center(n0en, n2en);
            let r = distance(n0en, n2en) / 2.0;
            let vx = n1en.0 - c.0;
            let vy = n1en.1 - c.1;
            let mag_v = (vx * vx + vy * vy).sqrt();
            right_angle_positions.push((c.0 + vx / mag_v * r, c.1 + vy / mag_v * r));
        }
    }
    if right_angle_positions.is_empty() {
        return Err(OrthoError::UnableToOrthogonalize(single_node));
    }
    let target = centroid_en(&right_angle_positions);
    Ok(vec![(
        single_node,
        target.0 - points[single_node].0,
        target.1 - points[single_node].1,
    )])
}

/// `buildGroups`: split ways into groups connected by shared nodes.
fn build_groups(ways: &[Vec<usize>]) -> Vec<Vec<Vec<usize>>> {
    fn extend<'a>(
        group: &mut Vec<&'a Vec<usize>>,
        member: &'a Vec<usize>,
        remaining: &mut [Option<&'a Vec<usize>>],
    ) {
        group.push(member);
        for i in 0..remaining.len() {
            if let Some(candidate) = remaining[i]
                && candidate.iter().any(|node| member.contains(node))
            {
                remaining[i] = None;
                extend(group, candidate, remaining);
            }
        }
    }

    let mut groups = Vec::new();
    let mut remaining: Vec<Option<&Vec<usize>>> = ways.iter().map(Some).collect();
    while let Some(next) = remaining.iter_mut().find_map(|slot| slot.take()) {
        let mut group = Vec::new();
        extend(&mut group, next, &mut remaining);
        groups.push(group.into_iter().cloned().collect());
    }
    groups
}

/// `OrthogonalizeAction.orthogonalize(selection)` at the geometry level.
///
/// `ways` are the selected ways (node index lists), `nodes` the selected node indices.
/// Returns the node moves (index, dx, dy) the action would perform.
pub fn orthogonalize(
    points: &[Point],
    ways: &[Vec<usize>],
    nodes: &[usize],
) -> Result<Vec<(usize, f64, f64)>, OrthoError> {
    let ways: Vec<Vec<usize>> = ways.iter().filter(|w| !w.is_empty()).cloned().collect();
    if ways.is_empty() && nodes.len() > 2 {
        return orthogonalize_ways(points, &[nodes.to_vec()], &[]);
    }
    if !ways.is_empty() && nodes.len() <= 2 {
        return match nodes.len() {
            2 => orthogonalize_ways(points, &ways, nodes),
            1 => orthogonalize_single(points, &ways, nodes[0]),
            0 => {
                let mut moves = Vec::new();
                for group in build_groups(&ways) {
                    moves.extend(orthogonalize_ways(points, &group, &[])?);
                }
                Ok(moves)
            }
            _ => unreachable!(),
        };
    }
    Err(OrthoError::Usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the port and compares every node's final position with the JOSM recording.
    fn check(input: &[(f64, f64)], ways: &[Vec<usize>], nodes: &[usize], expected: &[(f64, f64)]) {
        let moves = orthogonalize(input, ways, nodes).expect("orthogonalize");
        let mut out = input.to_vec();
        for (index, dx, dy) in moves {
            out[index].0 += dx;
            out[index].1 += dy;
        }
        for (i, (actual, wanted)) in out.iter().zip(expected).enumerate() {
            assert!(
                (actual.0 - wanted.0).abs() < 1e-6 && (actual.1 - wanted.1).abs() < 1e-6,
                "node {i}: {actual:?} != {wanted:?}"
            );
        }
    }

    // ------------------------------------------------------------------
    // Mirrors of JOSM's own OrthogonalizeActionTest (test/data/orthogonalize.osm).
    // The Java test runs under @Projection (EPSG:3857) and compares
    // LatLon.getRoundedToOsmPrecision(); this repeats that in Rust.
    // ------------------------------------------------------------------

    /// The nodes of `test/data/orthogonalize.osm`: (id, lat, lon).
    const FIXTURE_NODES: &[(i64, f64, f64)] = &[
        (-164, 8.53882631502, 55.72982273659),
        (-166, 8.53692765033, 55.73148512506),
        (-168, 8.53901816563, 55.7313279173),
        (-170, 8.53673579867, 55.72997994436),
        (-172, 8.53609408724, 55.73073587955),
        (-174, 8.5381846071, 55.73057867179),
        (-176, 8.534711427, 55.73000670312),
        (-178, 8.53545899034, 55.7305284991),
        (-180, 8.5395738703, 55.73034453257),
        (-182, 8.53490327967, 55.73151188383),
        (-184, 8.53748335805, 55.73050174033),
        (-186, 8.53406971216, 55.73076263832),
        (-188, 8.53273196095, 55.72987441027),
        (-190, 8.53347952816, 55.73039620625),
        (-192, 8.53292381462, 55.73137959098),
        (-194, 8.53209024278, 55.73063034547),
    ];

    /// EPSG:3857, the projection of both the Java test and the workflow oracle.
    fn project(lat: f64, lon: f64) -> Point {
        const R: f64 = 6_378_137.0;
        (
            lon.to_radians() * R,
            (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0)
                .tan()
                .ln()
                * R,
        )
    }

    fn unproject((east, north): Point) -> (f64, f64) {
        const R: f64 = 6_378_137.0;
        (
            (2.0 * (north / R).exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees(),
            (east / R).to_degrees(),
        )
    }

    /// `LatLon.roundToOsmPrecision`: seven decimals.
    fn osm_round(value: f64) -> f64 {
        (value * 1e7).round() / 1e7
    }

    /// Runs one selection over the fixture and returns (id, rounded lat, rounded lon).
    fn run_fixture(ways: &[&[i64]], nodes: &[i64]) -> Vec<(i64, f64, f64)> {
        let mut ids: Vec<i64> = Vec::new();
        for way in ways {
            for id in *way {
                if !ids.contains(id) {
                    ids.push(*id);
                }
            }
        }
        for id in nodes {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        let points: Vec<Point> = ids
            .iter()
            .map(|id| {
                let (_, lat, lon) = *FIXTURE_NODES
                    .iter()
                    .find(|node| node.0 == *id)
                    .expect("fixture node");
                project(lat, lon)
            })
            .collect();
        let index = |id: i64| ids.iter().position(|x| *x == id).expect("listed");
        let way_lists: Vec<Vec<usize>> = ways
            .iter()
            .map(|way| way.iter().map(|id| index(*id)).collect())
            .collect();
        let node_list: Vec<usize> = nodes.iter().map(|id| index(*id)).collect();
        let moves = orthogonalize(&points, &way_lists, &node_list).expect("orthogonalize");
        let mut moved = points.clone();
        for (at, dx, dy) in moves {
            moved[at].0 += dx;
            moved[at].1 += dy;
        }
        ids.iter()
            .zip(moved)
            .map(|(id, point)| {
                let (lat, lon) = unproject(point);
                (*id, osm_round(lat), osm_round(lon))
            })
            .collect()
    }

    fn assert_node(result: &[(i64, f64, f64)], id: i64, lat: f64, lon: f64) {
        let (_, actual_lat, actual_lon) = *result.iter().find(|node| node.0 == id).expect("node");
        assert_eq!((actual_lat, actual_lon), (lat, lon), "node {id}");
    }

    /// `OrthogonalizeActionTest.testClosedWay`.
    #[test]
    fn java_test_closed_way() {
        let result = run_fixture(&[&[-164, -180, -168, -174, -164]], &[]);
        assert_node(&result, -164, 8.5388082, 55.7297890);
        assert_node(&result, -180, 8.5396182, 55.7303980);
        assert_node(&result, -168, 8.5389933, 55.7312479);
        assert_node(&result, -174, 8.5381833, 55.7306389);
    }

    /// `OrthogonalizeActionTest.testClosedWayWithReferenceNodes`: the search
    /// selects the way and its two tagged nodes, which fix the direction.
    #[test]
    fn java_test_closed_way_with_reference_nodes() {
        let result = run_fixture(&[&[-176, -178, -182, -186, -176]], &[-176, -186]);
        assert_node(&result, -176, 8.5347114, 55.7300067);
        assert_node(&result, -178, 8.5354772, 55.7306714);
        assert_node(&result, -182, 8.5348355, 55.7314274);
        assert_node(&result, -186, 8.5340697, 55.7307626);
    }

    /// `OrthogonalizeActionTest.testTwoWaysFormingClosedWay`: only that it succeeds.
    #[test]
    fn java_test_two_ways_forming_closed_way() {
        run_fixture(&[&[-170, -184, -166], &[-166, -172, -170]], &[]);
    }

    /// `OrthogonalizeActionTest.testTwoRingsAtOnce`: one ring plus a pair of ways.
    #[test]
    fn java_test_two_rings_at_once() {
        run_fixture(
            &[
                &[-164, -180, -168, -174, -164],
                &[-170, -184, -166],
                &[-166, -172, -170],
            ],
            &[],
        );
    }

    /// `OrthogonalizeActionTest.testFourNodes`: four nodes and no way, in the
    /// selection order the Java test sees (of the 24 orders, only this one
    /// reproduces JOSM's expected coordinates).
    #[test]
    fn java_test_four_nodes() {
        let result = run_fixture(&[], &[-188, -190, -192, -194]);
        assert_node(&result, -188, 8.5327354, 55.7298695);
        assert_node(&result, -190, 8.5335208, 55.7304333);
        assert_node(&result, -192, 8.5329143, 55.7312973);
        assert_node(&result, -194, 8.5320550, 55.7306805);
    }

    #[test]
    fn orthogonalizes_one_way() {
        let input = [
            (1113194.9079327357, 6446275.841017158),
            (1113417.5469143223, 6446449.025202513),
            (1113439.810812481, 6446622.212990269),
            (1113640.1858959089, 6446795.404380622),
        ];
        let expected = [
            (1113198.1178221467, 6446273.090066803),
            (1113377.9683650502, 6446482.944945598),
            (1113472.969582931, 6446593.795147893),
            (1113643.39578532, 6446792.653430267),
        ];
        check(&input, &[vec![0, 1, 2, 3]], &[], &expected);
    }

    #[test]
    fn orthogonalizes_ways_sharing_an_endpoint() {
        let input = [
            (1113194.9079327357, 6446275.841017158),
            (1113417.5469143223, 6446449.025202513),
            (1113406.4149652428, 6446639.531967182),
            (1113651.317844988, 6446795.404380622),
            (1113851.692928416, 6446830.043091024),
        ];
        let expected = [
            (1113180.9778844947, 6446307.743402642),
            (1113461.7341647614, 6446430.3345026085),
            (1113370.6545675215, 6446638.923616633),
            (1113663.7609613566, 6446766.90734399),
            (1113844.7530075705, 6446845.936792626),
        ];
        check(&input, &[vec![0, 1, 2], vec![2, 3, 4]], &[], &expected);
    }

    #[test]
    fn orthogonalizes_a_closed_way() {
        let input = [
            (1113194.9079327357, 6446275.841017158),
            (1113417.5469143223, 6446449.025202513),
            (1113395.2830161634, 6446639.531967182),
            (1113172.644034577, 6446604.894049376),
        ];
        let expected = [
            (1113210.6945316796, 6446337.446820271),
            (1113444.5161505484, 6446398.602036681),
            (1113379.4964172198, 6446647.199297843),
            (1113145.674798351, 6446586.044081433),
        ];
        check(&input, &[vec![0, 1, 2, 3, 0]], &[], &expected);
    }

    #[test]
    fn heading_nodes_fix_the_direction() {
        let input = [
            (1113194.9079327357, 6446275.841017158),
            (1113417.5469143223, 6446449.025202513),
            (1113406.4149652428, 6446639.531967182),
            (1113651.317844988, 6446795.404380622),
        ];
        let expected = [
            (1113194.9079327357, 6446275.841017158),
            (1113422.556089532, 6446534.988855223),
            (1113422.556089532, 6446534.988855223),
            (1113651.317844988, 6446795.404380622),
        ];
        check(&input, &[vec![0, 1, 2, 3]], &[0, 3], &expected);
    }

    #[test]
    fn moves_a_single_node_to_its_right_angle_position() {
        let input = [
            (1113194.9079327357, 6446275.841017158),
            (1113417.5469143223, 6446449.025202513),
            (1113439.810812481, 6446622.212990269),
        ];
        let expected = [
            (1113194.9079327357, 6446275.841017158),
            (1113529.4625103776, 6446449.023190463),
            (1113439.810812481, 6446622.212990269),
        ];
        check(&input, &[vec![0, 1, 2]], &[1], &expected);
    }

    #[test]
    fn orthogonalizes_nodes_only() {
        let input = [
            (1113194.9079327357, 6446275.841017158),
            (1113417.5469143223, 6446449.025202513),
            (1113395.2830161634, 6446639.531967182),
        ];
        let expected = [
            (1113181.7919651975, 6446303.566058503),
            (1113458.387923207, 6446434.416128704),
            (1113367.557974817, 6446626.415999643),
        ];
        check(&input, &[], &[0, 1, 2], &expected);
    }

    #[test]
    fn orthogonalizes_crossing_ways_as_groups() {
        let input = [
            (1113194.9079327357, 6446275.841017158),
            (1113417.5469143223, 6446449.025202513),
            (1113406.4149652428, 6446639.531967182),
            (1113640.1858959089, 6446466.343819176),
            (1113617.9219977502, 6446258.522796748),
        ];
        let expected = [
            (1113189.8293092027, 6446286.279570947),
            (1113488.994128789, 6446431.8309110645),
            (1113391.477948687, 6446632.264726401),
            (1113624.8251379468, 6446497.916172827),
            (1113581.851181334, 6446240.973421538),
        ];
        check(&input, &[vec![0, 1, 2], vec![4, 1, 3]], &[], &expected);
    }
}
