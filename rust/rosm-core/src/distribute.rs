//! Headless port of JOSM's `DistributeAction` geometry
//! (`src/org/openstreetmap/josm/actions/DistributeAction.java`).
//!
//! Distributes selected nodes to equal distances:
//! - Case 1: one non-self-crossing way with at most two of its nodes selected:
//!   distribute along the way, keeping the selected nodes in place;
//! - Case 2: only nodes selected (at least three): distribute the nodes along the
//!   line between the two furthest apart.
//!
//! Coordinates are projected EastNorth values; ways are point-index lists. Recorded
//! against JOSM's own `DistributeAction` in the tests.

/// A projected coordinate (JOSM `EastNorth`): (east, north).
pub type Point = (f64, f64);

/// The action's notification when the selection is not usable.
pub const INVALID_SELECTION: &str = "Please select :\n\
* One no self-crossing way with at most two of its nodes;\n\
* Three nodes.";

/// One node move: point index, delta east, delta north.
pub type Move = (usize, f64, f64);

/// `checkDistributeWay`: one way without duplicate nodes, at most two of its nodes selected.
fn check_distribute_way(ways: &[Vec<usize>], selected_ways: &[usize], nodes: &[usize]) -> bool {
    if selected_ways.len() == 1 && nodes.len() <= 2 {
        let way = &ways[selected_ways[0]];
        let mut unduplicated = way.clone();
        unduplicated.sort_unstable();
        unduplicated.dedup();
        if unduplicated.len() != way.len() {
            // No self crossing way
            return false;
        }
        return nodes.iter().all(|node| way.contains(node));
    }
    false
}

/// `distributeWay`: distribute a way's nodes, keeping the selected ones in place.
fn distribute_way(points: &[Point], way: &[usize], nodes: &[usize]) -> Vec<Move> {
    if way.len() == nodes.len() || way.len() <= 2 {
        // Nothing to do
        return Vec::new();
    }
    let (xa, ya, dx, dy);
    if nodes.is_empty() {
        let na = way[0];
        let nb = *way.last().expect("non-empty");
        xa = points[na].0;
        ya = points[na].1;
        dx = (points[nb].0 - xa) / (way.len() - 1) as f64;
        dy = (points[nb].1 - ya) / (way.len() - 1) as f64;
    } else if nodes.len() == 1 {
        let n = nodes[0];
        let n_idx = way
            .iter()
            .position(|node| *node == n)
            .expect("selected node on way");
        let na = way[0];
        let nb = *way.last().expect("non-empty");
        dx = (points[nb].0 - points[na].0) / (way.len() - 1) as f64;
        dy = (points[nb].1 - points[na].1) / (way.len() - 1) as f64;
        xa = points[n].0 - dx * n_idx as f64;
        ya = points[n].1 - dy * n_idx as f64;
    } else {
        let na = nodes[0];
        let nb = nodes[1];
        let na_idx = way
            .iter()
            .position(|node| *node == na)
            .expect("selected node on way");
        let nb_idx = way
            .iter()
            .position(|node| *node == nb)
            .expect("selected node on way");
        dx = (points[nb].0 - points[na].0) / (nb_idx as f64 - na_idx as f64);
        dy = (points[nb].1 - points[na].1) / (nb_idx as f64 - na_idx as f64);
        xa = points[na].0 - dx * na_idx as f64;
        ya = points[na].1 - dy * na_idx as f64;
    }
    let mut moves = Vec::new();
    for (i, node) in way.iter().enumerate() {
        if nodes.contains(node) {
            continue;
        }
        let x = xa + i as f64 * dx;
        let y = ya + i as f64 * dy;
        moves.push((*node, x - points[*node].0, y - points[*node].1));
    }
    moves
}

/// `checkDistributeNodes`: only nodes selected, at least three.
fn check_distribute_nodes(selected_ways: &[usize], nodes: &[usize]) -> bool {
    selected_ways.is_empty() && nodes.len() >= 3
}

/// `distributeNodes`: distribute nodes along the line between the two furthest apart.
fn distribute_nodes(points: &[Point], nodes: &[usize]) -> Vec<Move> {
    // Find from the selected nodes two that are the furthest apart.
    let mut distance = f64::NEG_INFINITY;
    let mut nodea: Option<usize> = None;
    let mut nodeb: Option<usize> = None;
    let mut itnodes: Vec<usize> = nodes.to_vec();
    for &n in nodes {
        itnodes.retain(|node| *node != n);
        for &m in &itnodes {
            let dx = points[n].0 - points[m].0;
            let dy = points[n].1 - points[m].1;
            let dist = ((dx * dx + dy * dy).sqrt()).sqrt();
            if dist > distance {
                nodea = Some(n);
                nodeb = Some(m);
                distance = dist;
            }
        }
    }
    let (Some(nodea), Some(nodeb)) = (nodea, nodeb) else {
        return Vec::new();
    };

    // Remove the nodes A and B from the list of nodes to move.
    let mut remaining: Vec<usize> = nodes
        .iter()
        .copied()
        .filter(|n| *n != nodea && *n != nodeb)
        .collect();

    let ax = points[nodea].0;
    let ay = points[nodea].1;
    let bx = points[nodeb].0;
    let by = points[nodeb].1;

    let mut moves = Vec::new();
    // Amount of nodes between A and B plus 1.
    let num = remaining.len() + 1;
    // Current number of node.
    let mut pos = 0;
    while !remaining.is_empty() {
        pos += 1;

        // Find the node that is furthest from B (i.e. closest to A).
        let mut s: Option<usize> = None;
        let mut distance = f64::NEG_INFINITY;
        for &n in &remaining {
            let dx = points[nodeb].0 - points[n].0;
            let dy = points[nodeb].1 - points[n].1;
            let dist = ((dx * dx + dy * dy).sqrt()).sqrt();
            if dist > distance {
                s = Some(n);
                distance = dist;
            }
        }

        if let Some(s) = s {
            // First move the node to A's position, then move it towards B.
            let dx = ax - points[s].0 + (bx - ax) * f64::from(pos) / num as f64;
            let dy = ay - points[s].1 + (by - ay) * f64::from(pos) / num as f64;
            moves.push((s, dx, dy));
            remaining.retain(|n| *n != s);
        }
    }
    moves
}

/// `DistributeAction.actionPerformed` at the geometry level.
///
/// `ways` are all ways of the data set; `selected_ways` index into it. Returns the node
/// moves (index, dx, dy) the action would perform, or the notification message when the
/// selection is not usable.
pub fn distribute(
    points: &[Point],
    ways: &[Vec<usize>],
    selected_ways: &[usize],
    selected_nodes: &[usize],
) -> Result<Vec<Move>, &'static str> {
    let mut nodes: Vec<usize> = Vec::new();
    for &node in selected_nodes {
        if !nodes.contains(&node) {
            nodes.push(node);
        }
    }
    if check_distribute_way(ways, selected_ways, &nodes) {
        Ok(distribute_way(points, &ways[selected_ways[0]], &nodes))
    } else if check_distribute_nodes(selected_ways, &nodes) {
        Ok(distribute_nodes(points, &nodes))
    } else {
        Err(INVALID_SELECTION)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// EPSG:3857 forward (spherical Mercator), the oracle's projection.
    fn mercator(lat: f64, lon: f64) -> Point {
        let a = 6_378_137.0;
        (
            a * lon.to_radians(),
            a * (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0)
                .tan()
                .ln(),
        )
    }

    /// `rust/fixtures/distribute.osm`: points indexed by node id - 1, way 101 at index 0,
    /// the self-crossing way 102 at index 1.
    fn fixture() -> (Vec<Point>, Vec<Vec<usize>>) {
        let data = crate::xml::read_file(Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../fixtures/distribute.osm"
        )))
        .unwrap();
        let mut points = vec![(0.0, 0.0); data.nodes.len()];
        for node in data.nodes.values() {
            points[(node.id - 1) as usize] = mercator(node.lat, node.lon);
        }
        let way = |id: i64| -> Vec<usize> {
            data.way(id)
                .unwrap()
                .nodes
                .iter()
                .map(|node| (node - 1) as usize)
                .collect()
        };
        (points, vec![way(101), way(102)])
    }

    /// Runs the port and compares moved nodes with the JOSM recording.
    fn check(selected_ways: &[usize], selected_nodes: &[usize], expected: &[(usize, f64, f64)]) {
        let (points, ways) = fixture();
        let moves = distribute(&points, &ways, selected_ways, selected_nodes).expect("distribute");
        let mut out = points.clone();
        for (index, dx, dy) in moves {
            out[index].0 += dx;
            out[index].1 += dy;
        }
        for &(index, east, north) in expected {
            assert!(
                (out[index].0 - east).abs() < 1e-6 && (out[index].1 - north).abs() < 1e-6,
                "node {}: {:?} != {:?}",
                index + 1,
                out[index],
                (east, north)
            );
        }
    }

    #[test]
    fn distribute_way_matches_josm() {
        // Way only: the nodes spread evenly between the first and last node.
        check(
            &[0],
            &[],
            &[
                (0, 0.0, 0.0),
                (1, 1113.1949079327358, 0.0),
                (2, 2226.3898158654715, 0.0),
                (3, 3339.584723798207, 0.0),
                (4, 4452.779631730943, 0.0),
            ],
        );
        // One selected node stays in place.
        check(
            &[0],
            &[2],
            &[
                (0, 0.0, 1113.1949135842704),
                (1, 1113.1949079327358, 1113.1949135842704),
                (2, 2226.3898158654715, 1113.1949135842704),
                (3, 3339.584723798207, 1113.1949135842704),
                (4, 4452.779631730943, 1113.1949135842704),
            ],
        );
        // Two selected nodes define the line.
        check(
            &[0],
            &[1, 3],
            &[
                (0, 0.0, 556.5974546728763),
                (1, 1113.1949079327358, 556.5974546728763),
                (2, 2226.389815865471, 556.5974546728763),
                (3, 3339.5847237982066, 556.5974546728763),
                (4, 4452.779631730942, 556.5974546728763),
            ],
        );
    }

    #[test]
    fn distribute_nodes_matches_josm() {
        check(
            &[],
            &[5, 6, 7],
            &[(6, 2226.3898158654715, 1948.0911210253896)],
        );
        check(
            &[],
            &[5, 6, 7, 8, 9],
            &[
                (6, 2226.3898158654715, 1948.0911210253896),
                (8, 1113.1949079327358, 2087.2404910515515),
                (9, 3339.584723798207, 1808.9417509992277),
            ],
        );
    }

    #[test]
    fn invalid_selections_match_josm() {
        for (ways, nodes) in [
            (&[0][..], &[1, 2, 3][..]), // a way with three of its nodes
            (&[1][..], &[][..]),        // self-crossing way
            (&[0][..], &[5][..]),       // selected node not on the way
        ] {
            assert_eq!(
                distribute(&fixture().0, &fixture().1, ways, nodes),
                Err(INVALID_SELECTION)
            );
        }
    }
}
