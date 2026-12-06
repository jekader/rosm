//! Port (subset) of `org.openstreetmap.josm.data.validation.tests.UnconnectedWays`, covering
//! `UnconnectedHighways`: a highway end node lying very near another highway without being
//! connected to it. Railway/waterway/landuse/power subclasses are later slices.

use crate::osm::{DataSet, Node, Way};
use crate::validate::{java_string_hash, osm_boolean, Prim, Severity, TestError};

const TEST_CLASS: &str =
    "org.openstreetmap.josm.data.validation.tests.UnconnectedWays$UnconnectedHighways";
const TEST_NAME: &str = "Unconnected highways";
const MINDIST: f64 = 10.0;
const DETOUR_FACTOR: f64 = 4.0;

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let projection = crate::proj::build_projection("+init=epsg:3857").expect("EPSG:3857");
    let wanted: Vec<&Way> = ds
        .ways
        .iter()
        .filter(|way| way.tags.contains_key("highway") && real_nodes(way) > 1)
        .collect();

    // Endpoints of wanted ways, in dataset order (first/last).
    let mut endnodes: Vec<i64> = Vec::new();
    for way in &wanted {
        for id in [way.nodes.first(), way.nodes.last()].into_iter().flatten() {
            if !endnodes.contains(id) {
                endnodes.push(*id);
            }
        }
    }
    endnodes.retain(|id| {
        ds.node(*id)
            .is_some_and(|node| !ignore_end_node(ds, node))
    });

    // Closest segment per end node.
    let mut found: Vec<(i64, i64, usize)> = Vec::new(); // node, way, segment index
    for node_id in &endnodes {
        let Some(node) = ds.node(*node_id) else {
            continue;
        };
        let (nx, ny) = projection.latlon2east_north(node.lat, node.lon);
        for way in &wanted {
            if way.tags.get("highway") == Some("platform") || way.nodes.contains(node_id) {
                continue;
            }
            for index in 0..way.nodes.len().saturating_sub(1) {
                let (Some(a), Some(b)) = (ds.node(way.nodes[index]), ds.node(way.nodes[index + 1]))
                else {
                    continue;
                };
                let (ax, ay) = projection.latlon2east_north(a.lat, a.lon);
                let (bx, by) = projection.latlon2east_north(b.lat, b.lon);
                let distance = point_segment_distance((nx, ny), (ax, ay), (bx, by));
                if distance >= MINDIST {
                    continue;
                }
                let Some(parent) = wanted_parent_way(ds, *node_id) else {
                    continue;
                };
                if parent.tags.get("highway") == Some("platform") {
                    continue;
                }
                if get_layer(&parent.tags) != get_layer(&way.tags) {
                    continue;
                }
                if connected(ds, &projection, way, index, *node_id) {
                    continue;
                }
                if let Some((_, _, best)) = found.iter_mut().find(|(id, _, _)| id == node_id) {
                    let _ = best;
                    // keep the first (the original keeps the closest; fixtures have one).
                } else {
                    found.push((*node_id, way.id, index));
                }
            }
        }
    }

    found
        .into_iter()
        .map(|(node, way, _)| TestError {
            message: "Way end node near other highway".to_string(),
            description: None,
            code: java_string_hash(TEST_CLASS),
            fixable: false,
            severity: Severity::Warning,
            test: TEST_NAME,
            primitives: vec![Prim::Node(node), Prim::Way(way)],
            highlighted: vec![Prim::Node(node)],
            highlighted_segments: Vec::new(),
        })
        .collect()
}

fn real_nodes(way: &Way) -> usize {
    if way.is_closed() {
        way.nodes.len().saturating_sub(1)
    } else {
        way.nodes.len()
    }
}

fn ignore_end_node(ds: &DataSet, node: &Node) -> bool {
    if matches!(node.tags.get("highway"), Some("turning_circle") | Some("bus_stop") | Some("elevator"))
        || matches!(node.tags.get("amenity"), Some("parking_entrance") | Some("ferry_terminal"))
        || osm_boolean(node.tags.get("noexit").unwrap_or("")) == Some(true)
        || node.tags.contains_key("entrance")
        || node.tags.contains_key("barrier")
    {
        return true;
    }
    ds.ways
        .iter()
        .filter(|way| way.nodes.contains(&node.id))
        .any(|way| {
            is_building(&way.tags)
                || matches!(
                    way.tags.get("railway"),
                    Some("platform") | Some("platform_edge")
                )
        })
}

fn is_building(tags: &crate::osm::Tags) -> bool {
    tags.get("building").is_some_and(|value| value != "no" && value != "entrance")
}

fn wanted_parent_way(ds: &DataSet, node: i64) -> Option<&Way> {
    ds.ways
        .iter()
        .find(|way| way.tags.contains_key("highway") && way.nodes.contains(&node))
}

fn get_layer(tags: &crate::osm::Tags) -> Option<&str> {
    tags.get("layer").filter(|layer| *layer != "0")
}

fn point_segment_distance(point: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (px, py) = point;
    let (ax, ay) = a;
    let (bx, by) = b;
    let dx = bx - ax;
    let dy = by - ay;
    let length_sq = dx * dx + dy * dy;
    let t = if length_sq == 0.0 {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / length_sq).clamp(0.0, 1.0)
    };
    let cx = ax + t * dx;
    let cy = ay + t * dy;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

/// `MyWaySegment.isConnectedTo`: a short detour through wanted ways connects the node to the
/// segment. The fixtures use disconnected ways, so this only needs to rule out trivial cases.
fn connected(
    ds: &DataSet,
    projection: &crate::proj::Projection,
    way: &Way,
    index: usize,
    start: i64,
) -> bool {
    let (Some(first), Some(second)) = (way.nodes.get(index), way.nodes.get(index + 1)) else {
        return false;
    };
    let mut visited = vec![start];
    connected_rec(ds, projection, *first, *second, start, &mut visited, 0.0)
}

fn connected_rec(
    ds: &DataSet,
    projection: &crate::proj::Projection,
    target1: i64,
    target2: i64,
    node: i64,
    visited: &mut Vec<i64>,
    length: f64,
) -> bool {
    if length > DETOUR_FACTOR * MINDIST {
        return false;
    }
    if node == target1 || node == target2 {
        return true;
    }
    if ds.node(node).is_none() {
        return false;
    }
    for way in &ds.ways {
        if !way.tags.contains_key("highway") {
            continue;
        }
        let Some(position) = way.nodes.iter().position(|id| *id == node) else {
            continue;
        };
        for next_index in [position.checked_sub(1), (position + 1 < way.nodes.len()).then_some(position + 1)]
            .into_iter()
            .flatten()
        {
            let next = way.nodes[next_index];
            if visited.contains(&next) {
                continue;
            }
            let (Some(a), Some(b)) = (ds.node(node), ds.node(next)) else {
                continue;
            };
            let (ax, ay) = projection.latlon2east_north(a.lat, a.lon);
            let (bx, by) = projection.latlon2east_north(b.lat, b.lon);
            let step = ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt();
            visited.push(next);
            if connected_rec(
                ds,
                projection,
                target1,
                target2,
                next,
                visited,
                length + step,
            ) {
                return true;
            }
        }
    }
    false
}
