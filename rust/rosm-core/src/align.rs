//! Headless port of JOSM's `AlignInLineAction` geometry
//! (`src/org/openstreetmap/josm/actions/AlignInLineAction.java`).
//!
//! Aligns selected nodes onto straight lines:
//! - ways only: each node of the ways is moved onto its way's line, or to the
//!   intersection when it belongs to two ways;
//! - one node: onto the line(s) of the ways through it;
//! - three or more nodes: onto the line through the two most distant ones.
//!
//! Coordinates are projected EastNorth values; ways are point-index lists. Recorded
//! against JOSM's own `AlignInLineAction.buildCommand(DataSet)` in the tests.

use std::collections::BTreeSet;

/// A projected coordinate (JOSM `EastNorth`): (east, north).
pub type Point = (f64, f64);

/// The Java `InvalidSelection` exception: the message is shown to the user.
#[derive(Debug, PartialEq, Eq)]
pub struct AlignError(pub String);

impl AlignError {
    fn selection() -> Self {
        AlignError("Please select at least three nodes.".to_string())
    }
}

impl std::fmt::Display for AlignError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AlignError {}

/// `PolarCoor.computeAngle(to, from)`.
fn polar(from: Point, to: Point) -> f64 {
    (to.1 - from.1).atan2(to.0 - from.0)
}

/// `AlignInLineAction.Line`: the normalized line equation `a x + b y + c = 0`.
struct Line {
    a: f64,
    b: f64,
    c: f64,
    /// A point of the line.
    x_m: f64,
    y_m: f64,
}

impl Line {
    fn new(first: Point, last: Point) -> Result<Self, AlignError> {
        let x_m = first.0;
        let y_m = first.1;
        let x_b = last.0;
        let y_b = last.1;
        let mut a = y_b - y_m;
        let mut b = x_m - x_b;
        let norm = (a * a + b * b).sqrt();
        if norm == 0.0 {
            return Err(AlignError("Nodes have same coordinates!".to_string()));
        }
        a /= norm;
        b /= norm;
        Ok(Self {
            a,
            b,
            c: -(a * x_m + b * y_m),
            x_m,
            y_m,
        })
    }

    /// `Line(Way)`: through the way's extremity nodes.
    fn from_way(points: &[Point], way: &[usize]) -> Result<Self, AlignError> {
        let first = points[*way.first().expect("non-empty way")];
        let last = points[*way.last().expect("non-empty way")];
        Self::new(first, last)
    }

    /// `projectionCommand`: orthogonal projection of a node onto this line.
    fn projection(&self, node: usize, p: Point) -> (usize, f64, f64) {
        let s = (self.x_m - p.0) * self.a + (self.y_m - p.1) * self.b;
        (node, self.a * s, self.b * s)
    }

    /// `intersectionCommand`: move the node to the intersection with `other`.
    fn intersection(
        &self,
        node: usize,
        p: Point,
        other: &Line,
    ) -> Result<(usize, f64, f64), AlignError> {
        let d = self.a * other.b - other.a * self.b;
        if d.abs() < 10e-6 {
            return Err(AlignError("Two parallels ways found. Abort.".to_string()));
        }
        let x = (self.b * other.c - other.b * self.c) / d;
        let y = (other.a * self.c - self.a * other.c) / d;
        Ok((node, x - p.0, y - p.1))
    }
}

/// The selected-node "furthest apart" pair, considering ways shared by all nodes.
fn node_pair_furthest_apart(
    points: &[Point],
    ways: &[Vec<usize>],
    nodes: &[usize],
) -> Result<(usize, usize), AlignError> {
    // Ways passing through all selected nodes.
    let mut ways_ref: Option<BTreeSet<usize>> = None;
    for &n in nodes {
        let refs: BTreeSet<usize> = ways
            .iter()
            .enumerate()
            .filter(|(_, w)| w.contains(&n))
            .map(|(i, _)| i)
            .collect();
        ways_ref = Some(match ways_ref {
            None => refs,
            Some(prev) => prev.intersection(&refs).copied().collect(),
        });
    }
    let ways_ref = ways_ref.expect("nodes non-empty");

    if ways_ref.len() != 1 {
        return node_furthest_apart(points, nodes);
    }

    // All nodes are part of the same way. See #9605.
    let way = &ways[*ways_ref.iter().next().expect("one way")];
    if way.first() == way.last() {
        return node_furthest_apart(points, nodes);
    }

    // The way is open: align on the line through the extremity nodes in way sequence.
    let mut node_a: Option<usize> = None;
    let mut node_b: Option<usize> = None;
    let mut remain: BTreeSet<usize> = nodes.iter().copied().collect();
    for &n in way {
        if !remain.contains(&n) {
            continue;
        }
        if node_a.is_none() {
            node_a = Some(n);
        }
        if remain.len() == 1 {
            node_b = remain.iter().next().copied();
            break;
        }
        remain.remove(&n);
    }
    match (node_a, node_b) {
        (Some(a), Some(b)) => Ok((a, b)),
        _ => Err(AlignError::selection()),
    }
}

/// `nodeFurthestAppart`: the pair with the greatest squared distance.
fn node_furthest_apart(points: &[Point], nodes: &[usize]) -> Result<(usize, usize), AlignError> {
    let mut node1: Option<usize> = None;
    let mut node2: Option<usize> = None;
    let mut min_sq_distance = 0.0;
    for i in 0..nodes.len().saturating_sub(1) {
        let n = points[nodes[i]];
        for &m_index in &nodes[i + 1..] {
            let m = points[m_index];
            let sq_dist = (n.0 - m.0).powi(2) + (n.1 - m.1).powi(2);
            if sq_dist > min_sq_distance {
                node1 = Some(nodes[i]);
                node2 = Some(m_index);
                min_sq_distance = sq_dist;
            }
        }
    }
    match (node1, node2) {
        (Some(a), Some(b)) => Ok((a, b)),
        _ => Err(AlignError::selection()),
    }
}

/// `alignOnlyNodes`: project the selected nodes onto the line through the most distant pair.
fn align_only_nodes(
    points: &[Point],
    ways: &[Vec<usize>],
    nodes: &[usize],
) -> Result<Vec<(usize, f64, f64)>, AlignError> {
    let (anchor0, anchor1) = node_pair_furthest_apart(points, ways, nodes)?;
    let line = Line::new(points[anchor0], points[anchor1])?;
    let mut moves = Vec::new();
    for &node in nodes {
        if node == anchor0 || node == anchor1 {
            continue;
        }
        moves.push(line.projection(node, points[node]));
    }
    Ok(moves)
}

/// `alignMultiWay`: align nodes of selected ways, intersecting the ways at shared nodes.
fn align_multi_way(
    points: &[Point],
    all_ways: &[Vec<usize>],
    selected_ways: &[usize],
) -> Result<Vec<(usize, f64, f64)>, AlignError> {
    let mut nodes: BTreeSet<usize> = BTreeSet::new();
    let mut lines: Vec<(usize, Line)> = Vec::new();
    for &w_index in selected_ways {
        let way = &all_ways[w_index];
        if way.len() > 1 && way.first() == way.last() {
            return Err(AlignError("Can not align a polygon. Abort.".to_string()));
        }
        if !way.is_empty() {
            nodes.extend(way.iter().copied());
            lines.push((w_index, Line::from_way(points, way)?));
        }
    }
    if nodes.is_empty() {
        return Err(AlignError(
            "Intersection of three or more ways can not be solved. Abort.".to_string(),
        ));
    }
    let mut moves = Vec::new();
    for n in nodes {
        let referrers: Vec<usize> = selected_ways
            .iter()
            .copied()
            .filter(|&w| all_ways[w].contains(&n))
            .collect();
        let line_of = |w: usize| -> &Line {
            &lines
                .iter()
                .find(|(index, _)| *index == w)
                .expect("selected way")
                .1
        };
        if referrers.len() == 1 {
            let way = referrers[0];
            let w = &all_ways[way];
            if w.first() == Some(&n) || w.last() == Some(&n) {
                continue;
            }
            moves.push(line_of(way).projection(n, points[n]));
        } else if referrers.len() == 2 {
            moves.push(line_of(referrers[0]).intersection(n, points[n], line_of(referrers[1]))?);
        } else {
            return Err(AlignError(
                "Intersection of three or more ways can not be solved. Abort.".to_string(),
            ));
        }
    }
    Ok(moves)
}

/// `getInvolvedLines`: the lines through a node from the ways that contain it.
fn get_involved_lines(
    points: &[Point],
    node: usize,
    ref_ways: &[Vec<usize>],
) -> Result<Vec<Line>, AlignError> {
    let mut lines = Vec::new();
    for way in ref_ways {
        let mut neighbors = Vec::new();
        for i in 1..way.len().saturating_sub(1) {
            if way[i] == node {
                neighbors.push(way[i - 1]);
                neighbors.push(way[i + 1]);
            }
        }
        match neighbors.len() {
            0 => continue,
            2 => lines.push(Line::new(points[neighbors[0]], points[neighbors[1]])?),
            4 => {
                // Self crossing: make 2 lines with 4 neighbours (#9081).
                let c = points[node];
                let angle: Vec<f64> = neighbors.iter().map(|&n| polar(c, points[n])).collect();
                let mut delta_angle = [0.0; 3];
                for i in 0..3 {
                    let mut delta = angle[i + 1] - angle[0];
                    if delta < 0.0 {
                        delta += 2.0 * std::f64::consts::PI;
                    }
                    delta_angle[i] = delta;
                }
                let mut nb = 0;
                if delta_angle[1] < delta_angle[0] {
                    nb += 1;
                }
                if delta_angle[2] < delta_angle[0] {
                    nb += 1;
                }
                if nb == 1 {
                    lines.push(Line::new(points[neighbors[0]], points[neighbors[1]])?);
                    lines.push(Line::new(points[neighbors[2]], points[neighbors[3]])?);
                } else {
                    lines.push(Line::new(points[neighbors[0]], points[neighbors[2]])?);
                    lines.push(Line::new(points[neighbors[1]], points[neighbors[3]])?);
                }
            }
            n => {
                return Err(AlignError(format!(
                    "cannot treat more than 4 neighbours, got {n}"
                )));
            }
        }
    }
    Ok(lines)
}

/// `alignSingleNode`: project onto one line, or intersect two.
fn align_single_node(
    node: usize,
    p: Point,
    lines: &[Line],
) -> Result<Vec<(usize, f64, f64)>, AlignError> {
    match lines.len() {
        1 => Ok(vec![lines[0].projection(node, p)]),
        2 => Ok(vec![lines[0].intersection(node, p, &lines[1])?]),
        _ => Err(AlignError::selection()),
    }
}

/// `AlignInLineAction.buildCommand(DataSet)` at the geometry level.
///
/// `ways` are all ways of the data set; `selected_ways` index into it. Returns the node
/// moves (index, dx, dy) the action would perform.
pub fn align_in_line(
    points: &[Point],
    ways: &[Vec<usize>],
    selected_ways: &[usize],
    selected_nodes: &[usize],
) -> Result<Vec<(usize, f64, f64)>, AlignError> {
    let selected_ways: Vec<usize> = selected_ways
        .iter()
        .copied()
        .filter(|&w| !ways[w].is_empty())
        .collect();
    if selected_nodes.is_empty() && !selected_ways.is_empty() {
        align_multi_way(points, ways, &selected_ways)
    } else if selected_nodes.len() == 1 {
        let node = selected_nodes[0];
        let involved: Vec<Vec<usize>> = if selected_ways.is_empty() {
            ways.iter().filter(|w| w.contains(&node)).cloned().collect()
        } else {
            selected_ways.iter().map(|&w| ways[w].clone()).collect()
        };
        let lines = get_involved_lines(points, node, &involved)?;
        if lines.len() > 2 || lines.is_empty() {
            return Err(AlignError::selection());
        }
        align_single_node(node, points[node], &lines)
    } else if selected_nodes.len() >= 3 {
        align_only_nodes(points, ways, selected_nodes)
    } else {
        Err(AlignError::selection())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the port and compares every node's final position with the JOSM recording.
    fn check(
        input: &[(f64, f64)],
        ways: &[Vec<usize>],
        selected_ways: &[usize],
        selected_nodes: &[usize],
        expected: &[(f64, f64)],
    ) {
        let moves = align_in_line(input, ways, selected_ways, selected_nodes).expect("align");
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

    #[test]
    fn aligns_one_way() {
        let input = [
            (1113194.9079327357, 6446275.841017158),
            (1113417.5469143223, 6446449.025202513),
            (1113406.4149652428, 6446639.531967182),
            (1113651.317844988, 6446795.404380622),
        ];
        let expected = [
            (1113194.9079327357, 6446275.841017158),
            (1113377.7509003263, 6446483.983970842),
            (1113467.3612787381, 6446585.993739603),
            (1113651.317844988, 6446795.404380622),
        ];
        check(&input, &[vec![0, 1, 2, 3]], &[0], &[], &expected);
    }

    #[test]
    fn aligns_two_ways_at_their_shared_node() {
        let input = [
            (1113194.9079327357, 6446275.841017158),
            (1113417.5469143223, 6446449.025202513),
            (1113406.4149652428, 6446639.531967182),
            (1113651.317844988, 6446795.404380622),
            (1113851.692928416, 6446830.043091024),
        ];
        let expected = [
            (1113194.9079327357, 6446275.841017158),
            (1113326.438173792, 6446502.010132007),
            (1113406.414965243, 6446639.531967182),
            (1113669.794852224, 6446752.218429158),
            (1113851.692928416, 6446830.043091024),
        ];
        check(
            &input,
            &[vec![0, 1, 2], vec![2, 3, 4]],
            &[0, 1],
            &[],
            &expected,
        );
    }

    #[test]
    fn aligns_a_single_node_between_its_ways() {
        let input = [
            (1113194.9079327357, 6446275.841017158),
            (1113417.5469143223, 6446449.025202513),
            (1113406.4149652428, 6446639.531967182),
        ];
        let expected = [
            (1113194.9079327357, 6446275.841017158),
            (1113326.438173792, 6446502.010132007),
            (1113406.4149652428, 6446639.531967182),
        ];
        check(&input, &[vec![0, 1, 2]], &[], &[1], &expected);
    }

    #[test]
    fn aligns_three_nodes_onto_their_line() {
        let input = [
            (1113194.9079327357, 6446275.841017158),
            (1113417.5469143223, 6446449.025202513),
            (1113395.2830161634, 6446639.531967182),
            (1113673.5817431468, 6446778.085079466),
        ];
        let expected = [
            (1113194.9079327357, 6446275.841017158),
            (1113387.372926235, 6446477.783129061),
            (1113395.2830161634, 6446639.531967182),
            (1113673.5817431468, 6446778.085079466),
        ];
        check(&input, &[vec![0, 1, 2, 3]], &[], &[0, 1, 3], &expected);
    }

    #[test]
    fn rejects_a_closed_way() {
        let input = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)];
        let error = align_in_line(&input, &[vec![0, 1, 2, 0]], &[0], &[]).unwrap_err();
        assert_eq!(error.0, "Can not align a polygon. Abort.");
    }
}
