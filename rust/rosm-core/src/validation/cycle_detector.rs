//! Port of `org.openstreetmap.josm.data.validation.tests.CycleDetector`.
//!
//! Detects cycles in the directed network of drainage waterways: a strongly
//! connected component of the node graph with more than one node is a loop in
//! a river/stream system. Only ways whose `waterway` value is directional are
//! part of the graph.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::model::DataSet;

use super::{Primitive, Severity, ValidationError};

const TEST_NAME: &str = "Cycle detector";

/// JOSM's default `validator.CycleDetector.directionalWaterways`.
const DIRECTIONAL_WATERWAYS: &[&str] = &[
    "river",
    "stream",
    "tidal_channel",
    "drain",
    "ditch",
    "fish_pass",
];

pub(super) fn run(data: &DataSet) -> Vec<ValidationError> {
    let waterways: Vec<i64> = data
        .ways
        .values()
        .filter(|way| {
            !way.deleted
                && way.nodes.len() > 1
                && way
                    .tags
                    .get("waterway")
                    .is_some_and(|value| DIRECTIONAL_WATERWAYS.contains(&value))
        })
        .map(|way| way.id)
        .collect();
    if waterways.is_empty() {
        return Vec::new();
    }

    // Node -> waterways through it, for the connected components.
    let mut node_ways: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for id in &waterways {
        let way = &data.ways[id];
        for node in &way.nodes {
            node_ways.entry(*node).or_default().push(*id);
        }
    }

    let mut visited: BTreeSet<i64> = BTreeSet::new();
    let mut errors = Vec::new();
    for start in &waterways {
        if visited.contains(start) {
            continue;
        }
        // JOSM's buildGraph: every way connected through shared nodes.
        let mut component: BTreeSet<i64> = BTreeSet::new();
        let mut queue: VecDeque<i64> = VecDeque::new();
        queue.push_back(*start);
        visited.insert(*start);
        while let Some(current) = queue.pop_front() {
            let way = &data.ways[&current];
            for node in &way.nodes {
                for other in &node_ways[node] {
                    if *other != current && visited.insert(*other) {
                        queue.push_back(*other);
                    }
                }
            }
            component.insert(current);
        }

        // Directed graph in way direction.
        let mut graph: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
        for id in &component {
            let way = &data.ways[id];
            for pair in way.nodes.windows(2) {
                graph.entry(pair[0]).or_default().push(pair[1]);
                graph.entry(pair[1]).or_default();
            }
        }
        for cycles in strongly_connected(&graph) {
            if cycles.len() < 2 {
                continue;
            }
            let nodes: BTreeSet<i64> = cycles.iter().copied().collect();
            let mut ways: Vec<i64> = component
                .iter()
                .copied()
                .filter(|id| {
                    data.ways[id]
                        .nodes
                        .iter()
                        .filter(|node| nodes.contains(node))
                        .count()
                        > 1
                })
                .collect();
            ways.sort_unstable();
            if ways.is_empty() {
                continue;
            }
            errors.push(ValidationError::new(
                TEST_NAME,
                "Cycle in directional waterway network",
                None,
                Severity::Error,
                ways.into_iter().map(Primitive::Way).collect(),
            ));
        }
    }
    errors
}

/// Kosaraju's algorithm: the strongly connected components of `graph`.
fn strongly_connected(graph: &BTreeMap<i64, Vec<i64>>) -> Vec<Vec<i64>> {
    // First pass: finishing order on the graph.
    let mut seen: BTreeSet<i64> = BTreeSet::new();
    let mut order: Vec<i64> = Vec::new();
    for start in graph.keys().copied() {
        if !seen.insert(start) {
            continue;
        }
        let mut stack = vec![(start, 0usize)];
        while let Some((node, index)) = stack.pop() {
            let neighbours = graph.get(&node).map(Vec::as_slice).unwrap_or(&[]);
            if index < neighbours.len() {
                stack.push((node, index + 1));
                let next = neighbours[index];
                if seen.insert(next) {
                    stack.push((next, 0));
                }
            } else {
                order.push(node);
            }
        }
    }
    // Reverse graph.
    let mut reversed: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for node in graph.keys() {
        reversed.entry(*node).or_default();
    }
    for (from, tos) in graph {
        for to in tos {
            reversed.entry(*to).or_default().push(*from);
        }
    }
    // Second pass in reverse finishing order.
    let mut assigned: BTreeSet<i64> = BTreeSet::new();
    let mut components = Vec::new();
    for start in order.into_iter().rev() {
        if !assigned.insert(start) {
            continue;
        }
        let mut component = Vec::new();
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            component.push(node);
            for next in reversed.get(&node).map(Vec::as_slice).unwrap_or(&[]) {
                if assigned.insert(*next) {
                    stack.push(*next);
                }
            }
        }
        components.push(component);
    }
    components
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waterway(id: i64, nodes: &[i64]) -> String {
        let refs: String = nodes
            .iter()
            .map(|node| format!("<nd ref='{node}'/>"))
            .collect();
        format!("<way id='{id}'>{refs}<tag k='waterway' v='river'/></way>")
    }

    fn nodes(ids: &[i64]) -> String {
        ids.iter()
            .map(|id| format!("<node id='{id}' lat='0' lon='{id}'/>"))
            .collect()
    }

    #[test]
    fn reports_a_waterway_cycle() {
        let xml = format!(
            "<osm version='0.6'>{}{}{}</osm>",
            nodes(&[1, 2, 3]),
            waterway(10, &[1, 2]),
            format!("{}{}", waterway(11, &[2, 3]), waterway(12, &[3, 1])),
        );
        let data = crate::xml::parse_str(&xml);
        let errors = run(&data);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].test, TEST_NAME);
        assert_eq!(errors[0].severity, Severity::Error);
        assert_eq!(
            errors[0].primitives,
            vec![Primitive::Way(10), Primitive::Way(11), Primitive::Way(12)]
        );
    }

    #[test]
    fn an_open_line_and_non_waterways_have_no_cycle() {
        let xml = format!(
            "<osm version='0.6'>{}{}{}<way id='13'><nd ref='1'/><nd ref='2'/>\
               <tag k='highway' v='residential'/></way></osm>",
            nodes(&[1, 2, 3, 4]),
            waterway(10, &[1, 2]),
            waterway(11, &[2, 3]),
        );
        assert!(run(&crate::xml::parse_str(&xml)).is_empty());
    }

    #[test]
    fn a_two_way_loop_is_reported() {
        let xml = format!(
            "<osm version='0.6'>{}{}{}</osm>",
            nodes(&[1, 2]),
            waterway(10, &[1, 2]),
            waterway(11, &[2, 1]),
        );
        let errors = run(&crate::xml::parse_str(&xml));
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].primitives,
            vec![Primitive::Way(10), Primitive::Way(11)]
        );
    }
}
