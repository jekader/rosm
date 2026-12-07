//! Headless port of JOSM's `SimplifyWayAction` geometry (Douglas-Peucker), from
//! `src/org/openstreetmap/josm/actions/SimplifyWayAction.java`.
//!
//! `buildSimplifiedNodeList` picks the node of a way segment farthest from the segment's
//! chord (in metres on the WGS84 ellipsoid, using great-circle distances) and keeps
//! splitting until every kept node is within the threshold. `createSimplifyCommand`
//! additionally never removes a node that is tagged, used more than once in the way, or
//! referenced by another primitive.
//!
//! The projected `EastNorth` coordinates JOSM uses for the chord offset are the default
//! EPSG:3857 (spherical Mercator) ones here, and the threshold is compared against
//! `Ellipsoid.WGS84.a` exactly like the original.

use std::collections::HashSet;

use crate::model::{DataSet, Node, Way};

/// WGS84 semi-major axis (`Ellipsoid.WGS84.a`), also the Mercator sphere radius.
const EARTH_RADIUS: f64 = 6_378_137.0;

/// `AbstractPrimitive.isUninterestingKey`: keys that do not make a primitive "tagged".
fn is_uninteresting_key(key: &str) -> bool {
    const UNINTERESTING: &[&str] = &[
        "source",
        "source_ref",
        "source:",
        "comment",
        "import",
        "watch",
        "watch:",
        "description",
        "attribution",
        "gpx:",
        "note",
        "fixme",
        "FIXME",
    ];
    if UNINTERESTING.contains(&key) {
        return true;
    }
    if let Some(position) = key.find(':')
        && position > 0
    {
        return UNINTERESTING.contains(&&key[..=position]);
    }
    false
}

/// `AbstractPrimitive.isTagged()`.
fn is_tagged(node: &Node) -> bool {
    node.tags.iter().any(|(key, _)| !is_uninteresting_key(key))
}

/// `Node.getEastNorth()` under the default EPSG:3857 projection, as (x, y) in metres.
fn east_north(node: &Node) -> (f64, f64) {
    let x = node.lon.to_radians() * EARTH_RADIUS;
    let y = (std::f64::consts::FRAC_PI_4 + node.lat.to_radians() / 2.0)
        .tan()
        .ln()
        * EARTH_RADIUS;
    (x, y)
}

/// Great-circle distance in radians (Aviation Formulary `dist`).
fn dist(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    2.0 * (((lat1 - lat2) / 2.0).sin().powi(2)
        + lat1.cos() * lat2.cos() * ((lon1 - lon2) / 2.0).sin().powi(2))
    .sqrt()
    .asin()
}

/// Aviation Formulary `course`.
fn course(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    (f64::atan2(
        (lon1 - lon2).sin() * lat2.cos(),
        lat1.cos() * lat2.sin() - lat1.sin() * lat2.cos() * (lon1 - lon2).cos(),
    )) % (2.0 * std::f64::consts::PI)
}

/// Cross-track distance in radians (`xtd`).
fn xtd(lat1: f64, lon1: f64, lat2: f64, lon2: f64, lat3: f64, lon3: f64) -> f64 {
    let dist_ad = dist(lat1, lon1, lat3, lon3);
    let crs_ad = course(lat1, lon1, lat3, lon3);
    let crs_ab = course(lat1, lon1, lat2, lon2);
    (dist_ad.sin() * (crs_ad - crs_ab).sin()).asin()
}

fn radians(lat: f64, lon: f64) -> (f64, f64) {
    (lat.to_radians(), lon.to_radians())
}

/// `buildSimplifiedNodeList`: Douglas-Peucker for `nodes[from..=to]`, appended to `out`.
fn build_simplified_node_list(
    data: &DataSet,
    nodes: &[i64],
    from: usize,
    to: usize,
    threshold: f64,
    out: &mut Vec<i64>,
) {
    let Some(from_node) = data.node(nodes[from]) else {
        return;
    };
    let Some(to_node) = data.node(nodes[to]) else {
        return;
    };
    let (p1x, p1y) = east_north(from_node);
    let (p2x, p2y) = east_north(to_node);
    let mut imax: Option<usize> = None;
    let mut xtemax = 0.0_f64;
    for (i, &node_id) in nodes.iter().enumerate().take(to).skip(from + 1) {
        let Some(node) = data.node(node_id) else {
            continue;
        };
        let (px, py) = east_north(node);
        let ldx = p2x - p1x;
        let ldy = p2y - p1y;
        let offset = if ldx == 0.0 && ldy == 0.0 {
            0.0
        } else {
            let pdx = px - p1x;
            let pdy = py - p1y;
            (pdx * ldx + pdy * ldy) / (ldx * ldx + ldy * ldy)
        };
        let (from_lat, from_lon) = radians(from_node.lat, from_node.lon);
        let (to_lat, to_lon) = radians(to_node.lat, to_node.lon);
        let (node_lat, node_lon) = radians(node.lat, node.lon);
        let dist_rad = if offset <= 0.0 {
            dist(from_lat, from_lon, node_lat, node_lon)
        } else if offset >= 1.0 {
            dist(to_lat, to_lon, node_lat, node_lon)
        } else {
            xtd(from_lat, from_lon, to_lat, to_lon, node_lat, node_lon)
        };
        let xte = dist_rad.abs();
        if xte > xtemax {
            xtemax = xte;
            imax = Some(i);
        }
    }
    if let Some(imax) = imax
        && EARTH_RADIUS * xtemax >= threshold
    {
        build_simplified_node_list(data, nodes, from, imax, threshold, out);
        build_simplified_node_list(data, nodes, imax, to, threshold, out);
        return;
    }
    if out.last() != Some(&nodes[from]) {
        out.push(nodes[from]);
    }
    if nodes[from] != nodes[to] {
        out.push(nodes[to]);
    }
}

/// `getMultiUseNodes`: nodes occurring more than once in the way.
fn multi_use_nodes(way: &Way) -> HashSet<i64> {
    let mut all = HashSet::new();
    way.nodes
        .iter()
        .filter(|node| !all.insert(**node))
        .copied()
        .collect()
}

/// Primitives referring to `node_id` other than `way_id`.
fn other_referrers(data: &DataSet, way_id: i64, node_id: i64) -> usize {
    let ways = data
        .ways
        .values()
        .filter(|way| way.id != way_id && way.nodes.contains(&node_id))
        .count();
    let relations = data
        .relations
        .values()
        .filter(|relation| {
            relation
                .members
                .iter()
                .any(|member| member.kind == "node" && member.id == node_id)
        })
        .count();
    ways + relations
}

/// `isRequiredNode`: a node that simplification must keep.
fn is_required_node(data: &DataSet, way: &Way, node_id: i64, multiple_use: &HashSet<i64>) -> bool {
    let Some(node) = data.node(node_id) else {
        // A dangling reference is not ours to delete.
        return true;
    };
    let mut is_required = is_tagged(node);
    if !is_required && multiple_use.contains(&node_id) {
        let mut frequency = way.nodes.iter().filter(|&&id| id == node_id).count();
        if way.nodes.first() == Some(&node_id) && way.nodes.last() == Some(&node_id) {
            frequency -= 1; // the closing node of a closed way is counted once
        }
        is_required = frequency > 1;
    }
    if !is_required {
        is_required = other_referrers(data, way.id, node_id) > 0;
    }
    is_required
}

/// `createSimplifyCommand(way, threshold)`: the simplified node id list, or `None` when
/// nothing would be removed.
pub fn simplify_way(data: &DataSet, way_id: i64, threshold: f64) -> Option<Vec<i64>> {
    let way = data.way(way_id)?;
    let nodes = &way.nodes;
    if nodes.len() < 2 {
        return None;
    }
    let multiple_use = multi_use_nodes(way);
    let mut new_nodes: Vec<i64> = Vec::with_capacity(nodes.len());
    let mut lower = 0_usize;
    let mut i = 0_usize;
    while i < nodes.len() {
        if is_required_node(data, way, nodes[i], &multiple_use) {
            new_nodes.push(nodes[i]);
            i += 1;
            lower += 1;
            continue;
        }
        i += 1;
        while i < nodes.len() && !is_required_node(data, way, nodes[i], &multiple_use) {
            i += 1;
        }
        build_simplified_node_list(
            data,
            nodes,
            lower,
            (nodes.len() - 1).min(i),
            threshold,
            &mut new_nodes,
        );
        lower = i;
        i += 1;
    }

    // Closed way: can the first node be simplified too?
    if new_nodes.len() > 3
        && new_nodes.first() == new_nodes.last()
        && !is_required_node(data, way, new_nodes[0], &multiple_use)
    {
        let first = new_nodes[0];
        let l1 = [new_nodes[new_nodes.len() - 2], first, new_nodes[1]];
        let mut l2 = Vec::with_capacity(3);
        build_simplified_node_list(data, &l1, 0, 2, threshold, &mut l2);
        if !l2.contains(&first) {
            new_nodes.remove(0);
            let last = new_nodes.len() - 1;
            new_nodes[last] = new_nodes[0]; // close the way
        }
    }

    if new_nodes.len() == nodes.len() {
        return None;
    }
    if nodes.iter().all(|node| new_nodes.contains(node)) {
        return None;
    }
    Some(new_nodes)
}

/// `simplifyWays`: simplifies each way and deletes the removed nodes. Returns how many
/// distinct nodes were removed.
pub fn simplify_ways(data: &mut DataSet, way_ids: &[i64], threshold: f64) -> usize {
    let mut removed = 0_usize;
    for way_id in way_ids {
        let Some(new_nodes) = simplify_way(data, *way_id, threshold) else {
            continue;
        };
        let Some(way) = data.way_mut(*way_id) else {
            continue;
        };
        let old_nodes = std::mem::replace(&mut way.nodes, new_nodes.clone());
        removed += old_nodes
            .iter()
            .filter(|node| !new_nodes.contains(node) && data.nodes.remove(node).is_some())
            .count();
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xml;

    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test/data/tracks")
            .join(name)
    }

    #[test]
    fn simplifies_the_tracks_fixture_like_josm() {
        let mut data = xml::read_file(&fixture("tracks.osm")).unwrap();
        let expected = xml::read_file(&fixture("tracks-simplify15.osm")).unwrap();

        let way_ids: Vec<i64> = data.way_ids().collect();
        simplify_ways(&mut data, &way_ids, 15.0);

        let mut coordinates: Vec<(u64, u64)> = data
            .nodes
            .values()
            .map(|node| (node.lat.to_bits(), node.lon.to_bits()))
            .collect();
        let mut expected_coordinates: Vec<(u64, u64)> = expected
            .nodes
            .values()
            .map(|node| (node.lat.to_bits(), node.lon.to_bits()))
            .collect();
        coordinates.sort_unstable();
        expected_coordinates.sort_unstable();
        assert_eq!(expected_coordinates, coordinates);
        assert_eq!(
            expected.nodes.len() + expected.ways.len(),
            data.nodes.len() + data.ways.len()
        );
    }

    #[test]
    fn simplifies_the_first_node_of_a_closed_way() {
        // JOSM #13094: the first node is also simplifiable.
        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 47.26269614984, 11.34044231149));
        data.insert_node(Node::new(2, 47.26274590831, 11.34053120859));
        data.insert_node(Node::new(3, 47.26276562382, 11.34034715039));
        data.insert_node(Node::new(4, 47.26264639132, 11.34035341438));
        let mut way = Way::new(10);
        way.nodes = vec![1, 2, 3, 4, 1];
        data.insert_way(way);

        let simplified = simplify_way(&data, 10, 3.0).expect("a node is removed");
        assert!(!simplified.contains(&1), "{simplified:?}");
    }

    #[test]
    fn keeps_tagged_and_shared_nodes() {
        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 0.0, 0.0));
        let mut tagged = Node::new(2, 0.0, 0.0001);
        tagged.tags.put("barrier", "gate");
        data.insert_node(tagged);
        data.insert_node(Node::new(3, 0.0, 0.0002));
        let mut way = Way::new(10);
        way.nodes = vec![1, 2, 3];
        data.insert_way(way);
        assert_eq!(simplify_way(&data, 10, 1.0), None);

        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 0.0, 0.0));
        data.insert_node(Node::new(2, 0.0, 0.0001));
        data.insert_node(Node::new(3, 0.0, 0.0002));
        let mut way = Way::new(10);
        way.nodes = vec![1, 2, 3];
        data.insert_way(way);
        let mut other = Way::new(11);
        other.nodes = vec![2];
        data.insert_way(other);
        assert_eq!(simplify_way(&data, 10, 1.0), None);

        let mut data = DataSet::default();
        data.insert_node(Node::new(1, 0.0, 0.0));
        data.insert_node(Node::new(2, 0.0, 0.0001));
        data.insert_node(Node::new(3, 0.0, 0.0002));
        let mut way = Way::new(10);
        way.nodes = vec![1, 2, 3];
        data.insert_way(way);
        assert_eq!(simplify_way(&data, 10, 1.0), Some(vec![1, 3]));
    }
}
