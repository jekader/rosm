//! Port of `org.openstreetmap.josm.data.validation.tests.WayConnectedToArea`.

use crate::osm::{DataSet, Node, Way};
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.WayConnectedToArea";
const TEST_NAME: &str = "Way connected to Area";

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for way in &ds.ways {
        if way.is_closed() || !way.tags.contains_key("highway") {
            continue;
        }
        let (Some(first), Some(last)) = (way.nodes.first(), way.nodes.last()) else {
            continue;
        };
        check_end(ds, way, *first, &mut errors);
        check_end(ds, way, *last, &mut errors);
    }
    errors
}

fn check_end(ds: &DataSet, way: &Way, node_id: i64, errors: &mut Vec<TestError>) {
    // `Node.getReferrers()`: the reverse index already lists the ways containing the
    // node in dataset order, so the old scan of every way is not needed. A way that
    // visits the node more than once appears once per visit in the index; JOSM's
    // referrer list is a set, so keep the first occurrence.
    let mut seen: Vec<i64> = Vec::new();
    let referrers: Vec<&Way> = ds
        .referrers()
        .node_ways
        .get(&node_id)
        .into_iter()
        .flatten()
        .filter(|id| {
            if seen.contains(id) {
                false
            } else {
                seen.push(**id);
                true
            }
        })
        .filter_map(|id| ds.way(*id))
        .collect();
    let has_highway = referrers
        .iter()
        .any(|other| other.id != way.id && other.tags.contains_key("highway"));
    if has_highway {
        return;
    }
    if referrers
        .iter()
        .any(|other| other.tags.get("route") == Some("ferry"))
    {
        return;
    }
    let Some(node) = ds.node(node_id) else {
        return;
    };
    for other in referrers {
        if is_area(other) {
            add_possible_error(way, node, other, errors);
        }
        // The multipolygon-relation branch is not ported yet.
    }
}

fn add_possible_error(way: &Way, node: &Node, area: &Way, errors: &mut Vec<TestError>) {
    // Avoid "legal" cases (see #10655 and #17036).
    if way.tags.contains_key("highway")
        && node.tags.get("leisure") == Some("slipway")
        && area.tags.get("natural") == Some("water")
    {
        return;
    }
    if node.tags.get("noexit") == Some("yes") {
        return;
    }
    errors.push(TestError {
        message: "Way terminates on Area".to_string(),
        description: None,
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        fix: None,
        severity: Severity::Warning,
        test: TEST_NAME,
        primitives: vec![Prim::Way(way.id), Prim::Way(area.id)],
        highlighted: vec![Prim::Node(node.id)],
        highlighted_segments: Vec::new(),
    });
}

/// `WayConnectedToArea.isArea`: `landuse` or `natural`, plus an area map style.
fn is_area(way: &Way) -> bool {
    (way.tags.contains_key("landuse") || way.tags.contains_key("natural")) && way.has_area_style()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::Tags;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        let mut tags = Tags::new();
        for (key, value) in pairs {
            tags.put(*key, *value);
        }
        tags
    }

    fn node(ds: &mut DataSet, id: i64, lon: f64, lat: f64) {
        ds.nodes.push(Node {
            id,
            lon,
            lat,
            tags: Tags::new(),
        });
    }

    fn way(ds: &mut DataSet, id: i64, nodes: &[i64], pairs: &[(&str, &str)]) {
        ds.ways.push(Way {
            id,
            nodes: nodes.to_vec(),
            tags: tags(pairs),
        });
    }

    /// The pre-index scan: every way containing the end node, in dataset order.
    fn exhaustive(ds: &DataSet) -> Vec<TestError> {
        let mut errors = Vec::new();
        for way in &ds.ways {
            if way.is_closed() || !way.tags.contains_key("highway") {
                continue;
            }
            let (Some(first), Some(last)) = (way.nodes.first(), way.nodes.last()) else {
                continue;
            };
            for node_id in [*first, *last] {
                let referrers: Vec<&Way> = ds
                    .ways
                    .iter()
                    .filter(|other| other.nodes.contains(&node_id))
                    .collect();
                if referrers
                    .iter()
                    .any(|other| other.id != way.id && other.tags.contains_key("highway"))
                {
                    continue;
                }
                if referrers
                    .iter()
                    .any(|other| other.tags.get("route") == Some("ferry"))
                {
                    continue;
                }
                let Some(node) = ds.node(node_id) else {
                    continue;
                };
                for other in referrers {
                    if is_area(other) {
                        add_possible_error(way, node, other, &mut errors);
                    }
                }
            }
        }
        errors
    }

    fn summary(errors: &[TestError]) -> Vec<(String, Severity, Vec<Prim>)> {
        errors
            .iter()
            .map(|error| (error.message.clone(), error.severity, error.primitives.clone()))
            .collect()
    }

    /// Streets ending on an area: at a shared vertex and at a node in the middle of an
    /// area segment are findings; a street crossing the area without a shared node, one
    /// stopping just outside it, streets meeting each other, a ferry, a slipway and a
    /// noexit node are not.
    #[test]
    fn indexed_scan_matches_exhaustive_scan() {
        let mut ds = DataSet::default();
        // Area 100 is the square 1-2-3-4; node 6 sits on its 2-3 edge.
        node(&mut ds, 1, 0.0, 0.0);
        node(&mut ds, 2, 0.0, 0.001);
        node(&mut ds, 3, 0.001, 0.001);
        node(&mut ds, 4, 0.001, 0.0);
        node(&mut ds, 5, -0.001, 0.0);
        node(&mut ds, 6, 0.0005, 0.001);
        node(&mut ds, 7, -0.001, 0.0005);
        way(&mut ds, 100, &[1, 2, 6, 3, 4, 1], &[("landuse", "forest")]);
        // Vertex touch: 200 ends at node 1.
        way(&mut ds, 200, &[5, 1], &[("highway", "residential")]);
        // Shared segment: 201 ends at node 6, in the middle of area 100's node list.
        way(&mut ds, 201, &[7, 6], &[("highway", "residential")]);

        // A crossing street and one ending just outside the square share no node: no finding.
        node(&mut ds, 8, 0.002, 0.0005);
        node(&mut ds, 9, -0.001, 0.0005);
        node(&mut ds, 10, 0.002, 0.0);
        way(&mut ds, 202, &[8, 9], &[("highway", "residential")]);
        way(&mut ds, 203, &[10, 8], &[("highway", "residential")]);

        // Two streets meet at node 21 on area 101: neither is reported.
        node(&mut ds, 11, 0.002, 0.002);
        node(&mut ds, 12, 0.003, 0.002);
        node(&mut ds, 13, 0.003, 0.003);
        node(&mut ds, 14, 0.002, 0.003);
        node(&mut ds, 21, 0.0025, 0.002);
        node(&mut ds, 25, 0.0025, 0.001);
        node(&mut ds, 26, 0.0025, 0.003);
        way(&mut ds, 101, &[11, 12, 13, 14, 11], &[("natural", "wood")]);
        way(&mut ds, 204, &[25, 21], &[("highway", "residential")]);
        way(&mut ds, 205, &[21, 26], &[("highway", "residential")]);

        // A ferry at the node suppresses the street's finding.
        node(&mut ds, 31, 0.004, 0.004);
        node(&mut ds, 32, 0.004, 0.005);
        node(&mut ds, 33, 0.005, 0.005);
        node(&mut ds, 34, 0.005, 0.004);
        node(&mut ds, 35, 0.0035, 0.004);
        node(&mut ds, 36, 0.0035, 0.005);
        way(&mut ds, 102, &[31, 32, 33, 34, 31], &[("landuse", "meadow")]);
        way(&mut ds, 206, &[35, 31], &[("highway", "residential")]);
        way(&mut ds, 207, &[31, 36], &[("route", "ferry")]);

        // Legal cases #10655 and #17036: a slipway on water and a noexit node.
        node(&mut ds, 41, 0.006, 0.004);
        node(&mut ds, 42, 0.006, 0.005);
        node(&mut ds, 43, 0.007, 0.005);
        node(&mut ds, 44, 0.007, 0.004);
        node(&mut ds, 45, 0.0055, 0.004);
        node(&mut ds, 46, 0.0055, 0.0045);
        ds.nodes
            .iter_mut()
            .find(|node| node.id == 41)
            .unwrap()
            .tags
            .put("leisure", "slipway");
        ds.nodes
            .iter_mut()
            .find(|node| node.id == 42)
            .unwrap()
            .tags
            .put("noexit", "yes");
        way(&mut ds, 103, &[41, 42, 43, 44, 41], &[("natural", "water")]);
        way(&mut ds, 208, &[45, 41], &[("highway", "residential")]);
        way(&mut ds, 209, &[46, 42], &[("highway", "residential")]);

        let indexed = run(&ds);
        let scanned = exhaustive(&ds);
        assert_eq!(summary(&indexed), summary(&scanned));
        assert_eq!(
            summary(&indexed),
            vec![
                (
                    "Way terminates on Area".to_string(),
                    Severity::Warning,
                    vec![Prim::Way(200), Prim::Way(100)],
                ),
                (
                    "Way terminates on Area".to_string(),
                    Severity::Warning,
                    vec![Prim::Way(201), Prim::Way(100)],
                ),
            ]
        );
    }

    /// A way that visits the same node twice appears twice in the reverse index but is
    /// one referrer in JOSM; the indexed scan must report the area once.
    #[test]
    fn repeated_node_visits_are_one_referrer() {
        let mut ds = DataSet::default();
        node(&mut ds, 1, 0.0, 0.0);
        node(&mut ds, 2, 0.0, 0.001);
        node(&mut ds, 3, 0.001, 0.001);
        node(&mut ds, 4, 0.001, 0.0);
        node(&mut ds, 5, -0.001, 0.0);
        way(&mut ds, 100, &[1, 2, 3, 4, 1], &[("landuse", "forest")]);
        // The area way revisits node 1 through a detour, and the street ends there too.
        way(&mut ds, 101, &[1, 2, 1, 3, 4, 1], &[("landuse", "meadow")]);
        way(&mut ds, 200, &[5, 1], &[("highway", "residential")]);
        let indexed = run(&ds);
        assert_eq!(summary(&indexed), summary(&exhaustive(&ds)));
        assert_eq!(
            indexed
                .iter()
                .filter(|error| error.primitives == vec![Prim::Way(200), Prim::Way(100)])
                .count(),
            1
        );
        assert_eq!(
            indexed
                .iter()
                .filter(|error| error.primitives == vec![Prim::Way(200), Prim::Way(101)])
                .count(),
            1
        );
    }
}
