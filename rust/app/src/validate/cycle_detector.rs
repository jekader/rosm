//! Port of `org.openstreetmap.josm.data.validation.tests.CycleDetector`.
//!
//! Detects cycles in the directed graph of drainage waterways: strongly connected
//! components with more than one node (Tarjan), reported with the ways around the
//! component and the way segments that form it.

use std::collections::HashMap;

use crate::osm::{DataSet, Way};
use crate::validate::{java_string_hash, Prim, SegmentRef, Severity, TestError};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.CycleDetector";
const TEST_NAME: &str = "Cycle detector";
const MESSAGE: &str = "Cycle in directional waterway network";

/// `CycleDetector`'s default `directionalWaterways` preference list.
const DIRECTIONAL_WATERWAYS: &[&str] = &[
    "river",
    "stream",
    "tidal_channel",
    "drain",
    "ditch",
    "fish_pass",
];

pub fn run(ds: &DataSet) -> Vec<TestError> {
    use crate::validate::{java_hash_order, java_long_hash};

    let usable_indices: Vec<usize> = ds
        .ways
        .iter()
        .enumerate()
        .filter(|(_, way)| is_primitive_usable(ds, way))
        .map(|(index, _)| index)
        .collect();
    // `usableWaterways` is a HashSet<Way>: its iteration order drives the graph
    // order and the QuadBuckets insertion order.
    let hashed: Vec<(usize, i32)> = usable_indices
        .iter()
        .map(|index| (*index, java_long_hash(ds.ways[*index].id)))
        .collect();
    let usable: Vec<&Way> = java_hash_order(&hashed, 16)
        .into_iter()
        .map(|index| &ds.ways[index])
        .collect();
    if usable.is_empty() {
        return Vec::new();
    }
    let mut errors = Vec::new();
    for graph in graphs(&usable) {
        let graph_map = create_map(&graph);
        for possible_cycle in tarjan(&graph_map) {
            if possible_cycle.len() <= 1 {
                continue;
            }
            let bbox = error_bbox(ds, &possible_cycle);
            // `quadBuckets.search(bBox)` over every usable way. With few ways the
            // spatial index is one bucket in insertion order, so document order is
            // what it returns.
            let to_report: Vec<&Way> = usable
                .iter()
                .copied()
                .filter(|way| way_bbox(ds, way).intersects(&bbox))
                .filter(|way| {
                    possible_cycle
                        .iter()
                        .filter(|node| way.nodes.contains(node))
                        .count()
                        > 1
                })
                .collect();
            let segments = create_segments(&graph_map, &possible_cycle, ds);
            errors.push(TestError {
                message: MESSAGE.to_string(),
                description: None,
                code: java_string_hash(TEST_CLASS),
                fixable: false,
                fix: None,
                severity: Severity::Error,
                test: TEST_NAME,
                primitives: to_report.iter().map(|way| Prim::Way(way.id)).collect(),
                highlighted: Vec::new(),
                highlighted_segments: segments,
            });
        }
    }
    errors
}

/// `Test.isPrimitiveUsable` as overridden by `CycleDetector`.
fn is_primitive_usable(ds: &DataSet, way: &Way) -> bool {
    way.nodes.len() > 1
        && way
            .tags
            .get("waterway")
            .is_some_and(|value| DIRECTIONAL_WATERWAYS.contains(&value))
        && way.nodes.iter().all(|id| ds.node(*id).is_some())
}

/// `getGraphs`: connected components of usable ways (ways sharing a node).
fn graphs<'a>(usable: &[&'a Way]) -> Vec<Vec<&'a Way>> {
    let mut visited: Vec<i64> = Vec::new();
    let mut result = Vec::new();
    for way in usable {
        if visited.contains(&way.id) {
            continue;
        }
        let graph = build_graph(way, usable, &mut visited);
        if !graph.is_empty() {
            result.push(graph);
        }
    }
    result
}

fn build_graph<'a>(
    start: &'a Way,
    usable: &[&'a Way],
    visited: &mut Vec<i64>,
) -> Vec<&'a Way> {
    let mut graph: Vec<&Way> = Vec::new();
    let mut queue: Vec<&Way> = vec![start];
    while let Some(current) = queue.pop() {
        visited.push(current.id);
        for node in &current.nodes {
            let referrers: Vec<&Way> = usable
                .iter()
                .copied()
                .filter(|candidate| candidate.id != current.id)
                .filter(|candidate| candidate.nodes.contains(node))
                .collect();
            if !referrers.is_empty() {
                for referrer in referrers {
                    if !visited.contains(&referrer.id) {
                        queue.push(referrer);
                        visited.push(referrer.id);
                    }
                }
                for referrer in usable
                    .iter()
                    .copied()
                    .filter(|candidate| candidate.id != current.id)
                    .filter(|candidate| candidate.nodes.contains(node))
                {
                    if !graph.iter().any(|way| way.id == referrer.id) {
                        graph.push(referrer);
                    }
                }
            }
        }
    }
    if graph.is_empty() {
        graph.push(start);
    }
    graph
}

/// `NodeGraph.createMap()`: node -> list of direct successors, in way order.
/// The map is a `HashMap` whose iteration order the Tarjan walk depends on, so the
/// keys are put in Java's hash order.
fn create_map(graph: &[&Way]) -> Vec<(i64, Vec<i64>)> {
    use crate::validate::{java_hash_order, java_long_hash};

    // `edges` is a HashSet<NodePair> (default capacity 16); NodePair.hashCode is
    // `Objects.hash(a, b)` = 31*(31 + a.hashCode()) + b.hashCode().
    let mut edges: Vec<((i64, i64), i32)> = Vec::new();
    for way in graph {
        for pair in way.nodes.windows(2) {
            let hash = 31i32
                .wrapping_mul(31i32.wrapping_add(java_long_hash(pair[0])))
                .wrapping_add(java_long_hash(pair[1]));
            edges.push(((pair[0], pair[1]), hash));
        }
    }
    let edge_count = edges.len();
    let ordered_edges = java_hash_order(&edges, 16);

    let mut map: Vec<(i64, Vec<i64>)> = Vec::new();
    for (first, second) in ordered_edges {
        match map.iter_mut().find(|(node, _)| *node == first) {
            Some((_, successors)) => successors.push(second),
            None => map.push((first, vec![second])),
        }
    }
    // `new HashMap<>(Utils.hashMapInitialCapacity(edges.size()))`.
    let capacity_hint = (edge_count * 4).div_ceil(3);
    let keys: Vec<(i64, i32)> = map
        .iter()
        .map(|(node, _)| (*node, java_long_hash(*node)))
        .collect();
    let key_order = java_hash_order(&keys, capacity_hint);
    key_order
        .into_iter()
        .map(|node| {
            let successors = map
                .iter()
                .find(|(key, _)| *key == node)
                .map(|(_, successors)| successors.clone())
                .unwrap_or_default();
            (node, successors)
        })
        .collect()
}

fn successors(map: &[(i64, Vec<i64>)], node: i64) -> &[i64] {
    map.iter()
        .find(|(key, _)| *key == node)
        .map(|(_, successors)| successors.as_slice())
        .unwrap_or(&[])
}

#[derive(Clone, Copy)]
struct TarjanHelper {
    index: i32,
    lowlink: i32,
}

/// `Tarjan.getSCC()`: the iterative algorithm of `data/algorithms/Tarjan.java`,
/// exactly in its visit order.
fn tarjan(graph_map: &[(i64, Vec<i64>)]) -> Vec<Vec<i64>> {
    let mut registry: HashMap<i64, TarjanHelper> = HashMap::new();
    let mut scc: Vec<Vec<i64>> = Vec::new();
    let mut stack: Vec<i64> = Vec::new();
    let mut index: i32 = 0;

    for &start in graph_map.iter().map(|(node, _)| node) {
        if registry.contains_key(&start) {
            continue;
        }
        let mut work: Vec<(i64, usize)> = vec![(start, 0)];
        while let Some((u, j)) = work.pop() {
            if j == 0 {
                index += 1;
                registry.insert(
                    u,
                    TarjanHelper {
                        index,
                        lowlink: index,
                    },
                );
                stack.push(u);
            }
            let mut recurse = false;
            let succ = successors(graph_map, u);
            let mut i = j;
            while i < succ.len() {
                let v = succ[i];
                if !registry.contains_key(&v) {
                    work.push((u, i + 1));
                    work.push((v, 0));
                    recurse = true;
                    break;
                } else if stack.contains(&v) {
                    let v_index = registry[&v].index;
                    let helper = registry.get_mut(&u).expect("registered");
                    helper.lowlink = helper.lowlink.min(v_index);
                }
                i += 1;
            }
            if !recurse {
                let u_helper = registry[&u];
                if u_helper.lowlink == u_helper.index {
                    let mut current: Vec<i64> = Vec::new();
                    loop {
                        let v = stack.pop().expect("non-empty stack");
                        current.push(v);
                        if v == u {
                            break;
                        }
                    }
                    if current.len() > 1 {
                        scc.push(current);
                    }
                }
                if let Some(&(parent, _)) = work.last() {
                    let v_lowlink = registry[&u].lowlink;
                    let parent_helper = registry.get_mut(&parent).expect("registered");
                    parent_helper.lowlink = parent_helper.lowlink.min(v_lowlink);
                }
            }
        }
    }
    scc
}

fn create_segments(
    graph_map: &[(i64, Vec<i64>)],
    nodes: &[i64],
    ds: &DataSet,
) -> Vec<SegmentRef> {
    let mut pairs: Vec<(i64, i64)> = Vec::new();
    for &node in nodes {
        for &successor in successors(graph_map, node) {
            if nodes.contains(&successor) {
                pairs.push((node, successor));
            }
        }
    }
    let mut segments = Vec::new();
    for (n, m) in pairs {
        if n == m {
            continue;
        }
        let n_ways = ds.ways.iter().filter(|way| way.nodes.contains(&n));
        for way in n_ways {
            if !way.nodes.contains(&m) {
                continue;
            }
            if is_consecutive(way, n, m) {
                segments.push(SegmentRef {
                    way: way.id,
                    first: n,
                    second: m,
                });
            }
        }
    }
    segments
}

/// `isConsecutive`: the nodes are consecutive in the way direction.
fn is_consecutive(way: &Way, n: i64, m: i64) -> bool {
    way.nodes
        .windows(2)
        .any(|pair| pair[0] == n && pair[1] == m)
}

#[derive(Clone, Copy)]
struct BBox {
    min_lat: f64,
    min_lon: f64,
    max_lat: f64,
    max_lon: f64,
}

impl BBox {
    fn new() -> Self {
        Self {
            min_lat: f64::INFINITY,
            min_lon: f64::INFINITY,
            max_lat: f64::NEG_INFINITY,
            max_lon: f64::NEG_INFINITY,
        }
    }

    fn add(&mut self, lat: f64, lon: f64) {
        self.min_lat = self.min_lat.min(lat);
        self.max_lat = self.max_lat.max(lat);
        self.min_lon = self.min_lon.min(lon);
        self.max_lon = self.max_lon.max(lon);
    }

    fn intersects(&self, other: &BBox) -> bool {
        self.min_lat <= other.max_lat
            && other.min_lat <= self.max_lat
            && self.min_lon <= other.max_lon
            && other.min_lon <= self.max_lon
    }
}

fn error_bbox(ds: &DataSet, nodes: &[i64]) -> BBox {
    let mut bbox = BBox::new();
    for &id in nodes {
        if let Some(node) = ds.node(id) {
            bbox.add(node.lat, node.lon);
        }
    }
    bbox
}

fn way_bbox(ds: &DataSet, way: &Way) -> BBox {
    let mut bbox = BBox::new();
    for &id in &way.nodes {
        if let Some(node) = ds.node(id) {
            bbox.add(node.lat, node.lon);
        }
    }
    bbox
}
