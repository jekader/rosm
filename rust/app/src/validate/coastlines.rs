//! Port of `org.openstreetmap.josm.data.validation.tests.Coastlines` and
//! `WronglyOrderedWays`.
//!
//! Coastlines checks that coastline ways connect end-to-end in the right direction and that
//! a chain of them does not enclose land clockwise. WronglyOrderedWays reports closed
//! `natural=coastline`/`natural=land` ways that are clockwise (land would be on the right).
//!
//! The download area comes from the file's `<bounds>`: `LatLon.isIn(Area)` is true when the
//! area is null (no bounds), and `Area.contains` is half-open on the rectangle's maximum
//! edges. Coastline ends outside the download area are not reported as unconnected.

use crate::osm::{DataSet, Way};
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const COASTLINES_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.Coastlines";
const COASTLINES_NAME: &str = "Coastlines";
const WRONGLY_ORDERED_CLASS: &str =
    "org.openstreetmap.josm.data.validation.tests.WronglyOrderedWays";
const WRONGLY_ORDERED_NAME: &str = "Wrongly Ordered Ways";

const UNORDERED_COASTLINE: i32 = 901;
const REVERSED_COASTLINE: i32 = 902;
const UNCONNECTED_COASTLINE: i32 = 903;
const WRONGLY_ORDERED_COAST: i32 = 1001;
const WRONGLY_ORDERED_LAND: i32 = 1003;

/// The `Coastlines` test. `WronglyOrderedWays` is a separate test in the original (it sorts
/// later in `OsmValidator`'s test map), so it runs in its own validator slot.
pub fn run(ds: &DataSet) -> Vec<TestError> {
    run_coastlines(ds)
}

fn is_coastline(way: &Way) -> bool {
    way.tags.get("natural") == Some("coastline")
}

fn run_coastlines(ds: &DataSet) -> Vec<TestError> {
    let mut test = Coastlines {
        ds,
        coastline_ways: Vec::new(),
        errors: Vec::new(),
    };
    for way in &ds.ways {
        test.visit(way);
    }
    test.check_connections();
    test.check_direction();
    test.errors
}

struct Coastlines<'a> {
    ds: &'a DataSet,
    coastline_ways: Vec<i64>,
    errors: Vec<TestError>,
}

impl Coastlines<'_> {
    fn way(&self, id: i64) -> Option<&Way> {
        self.ds.way(id)
    }

    fn visit(&mut self, way: &Way) {
        if is_coastline(way) {
            self.coastline_ways.push(way.id);
        }
    }

    fn referrer_coastlines(&self, node: i64, except: i64) -> Vec<i64> {
        self.ds
            .ways
            .iter()
            .filter(|way| way.id != except && is_coastline(way) && way.nodes.contains(&node))
            .map(|way| way.id)
            .collect()
    }

    /// `checkConnections`: end nodes link to each other, interior nodes are not shared.
    fn check_connections(&mut self) {
        let coastline_ways = self.coastline_ways.clone();
        for way_id in coastline_ways {
            let Some(way) = self.way(way_id) else {
                continue;
            };
            let nodes = way.nodes.clone();
            let closed = way.is_closed();
            let num_nodes = nodes.len();
            let first_node = nodes.first().copied();
            let last_node = nodes.last().copied();
            for (index, node) in nodes.iter().enumerate() {
                let connected = self.referrer_coastlines(*node, way_id);
                if index == 0 {
                    if connected.is_empty()
                        && Some(node) != last_node.as_ref()
                        && self.in_downloaded_area(*node)
                    {
                        self.add_error(UNCONNECTED_COASTLINE, way_id, &[], Some(*node));
                    }
                    if connected.len() == 1 {
                        let other = connected[0];
                        let other_last = self.way(other).and_then(|way| way.nodes.last().copied());
                        if Some(*node) != other_last {
                            self.check_if_reversed(way_id, other, *node);
                        }
                    }
                    if connected.len() == 1 && closed {
                        let other_closed = self.way(connected[0]).is_some_and(Way::is_closed);
                        if other_closed {
                            self.add_error(UNORDERED_COASTLINE, way_id, &connected, Some(*node));
                        }
                    }
                } else if index == num_nodes - 1 {
                    if connected.is_empty()
                        && Some(node) != first_node.as_ref()
                        && self.in_downloaded_area(*node)
                    {
                        self.add_error(UNCONNECTED_COASTLINE, way_id, &[], Some(*node));
                    }
                    if connected.len() == 1 {
                        let other_first = self
                            .way(connected[0])
                            .and_then(|way| way.nodes.first().copied());
                        if Some(*node) != other_first {
                            self.check_if_reversed(way_id, connected[0], *node);
                        }
                    }
                } else if !connected.is_empty() {
                    self.add_error(UNORDERED_COASTLINE, way_id, &connected, Some(*node));
                }
            }
        }
    }

    /// `LatLon.isIn(Area)`: true when the area is null (no `<bounds>`), otherwise the
    /// half-open containment of the bounds rectangle.
    fn in_downloaded_area(&self, node: i64) -> bool {
        match self.ds.bounds {
            Some(bounds) => self
                .ds
                .node(node)
                .is_some_and(|node| bounds.area_contains(node.lon, node.lat)),
            None => true,
        }
    }

    /// `checkDirection`: a chain of coastline ways that closes clockwise is reversed.
    fn check_direction(&mut self) {
        let mut done: Vec<i64> = Vec::new();
        let coastline_ways = self.coastline_ways.clone();
        for first in coastline_ways {
            if done.contains(&first) {
                continue;
            }
            let mut visited = vec![first];
            done.push(first);
            let Some(way) = self.way(first) else {
                continue;
            };
            let mut nodes = way.nodes.clone();
            let mut current = first;
            while nodes.first() != nodes.last() {
                let Some(last) = nodes.last().copied() else {
                    break;
                };
                let mut found = false;
                for other in self.referrer_coastlines(last, current) {
                    if done.contains(&other) {
                        continue;
                    }
                    let Some(other_way) = self.way(other) else {
                        continue;
                    };
                    if other_way.nodes.first() == Some(&last) {
                        found = true;
                        current = other;
                        done.push(other);
                        visited.push(other);
                        nodes.pop();
                        nodes.extend(other_way.nodes.iter().copied());
                        break;
                    }
                }
                if !found {
                    break;
                }
            }
            if visited.len() > 1
                && nodes.first() == nodes.last()
                && crate::validate::mapcss::expr::ring_is_clockwise(self.ds, &nodes) == Some(true)
            {
                self.errors.push(TestError {
                    message: "Reversed coastline: land not on left side".to_string(),
                    description: None,
                    code: java_string_hash(COASTLINES_CLASS),
                    fixable: false,
                    fix: None,
                    severity: Severity::Warning,
                    test: COASTLINES_NAME,
                    primitives: visited.iter().map(|way| Prim::Way(*way)).collect(),
                    highlighted: Vec::new(),
                    highlighted_segments: Vec::new(),
                });
            }
        }
    }

    /// `checkIfReversed`: the way could be reversed if its head and tail both match.
    fn check_if_reversed(&mut self, way_id: i64, other: i64, node: i64) {
        let mut head_fixed = false;
        let mut tail_fixed = false;
        let mut other_coastline_ways = 0;
        let mut connected_to_first: Option<i64> = None;
        let Some(way) = self.way(way_id) else {
            return;
        };
        let ends = [way.nodes.first().copied(), way.nodes.last().copied()];
        for (i, end) in ends.iter().enumerate() {
            let Some(end) = end else {
                continue;
            };
            for candidate in self.referrer_coastlines(*end, way_id) {
                let Some(candidate_way) = self.way(candidate) else {
                    continue;
                };
                if i == 0 && candidate_way.nodes.first() == Some(end) {
                    head_fixed = true;
                    connected_to_first = Some(candidate);
                } else if i == 1 && candidate_way.nodes.last() == Some(end) {
                    if Some(candidate) != connected_to_first {
                        tail_fixed = true;
                    }
                } else {
                    other_coastline_ways += 1;
                }
            }
        }
        if other_coastline_ways == 0 && head_fixed && tail_fixed {
            self.add_error(REVERSED_COASTLINE, way_id, &[], None);
        } else {
            self.add_error(UNORDERED_COASTLINE, way_id, &[other], Some(node));
        }
    }

    fn add_error(&mut self, code: i32, way: i64, other_ways: &[i64], node: Option<i64>) {
        let message = match code {
            UNCONNECTED_COASTLINE => "Unconnected coastline",
            UNORDERED_COASTLINE => "Unordered coastline",
            REVERSED_COASTLINE => "Reversed coastline",
            _ => "invalid coastline",
        };
        let mut primitives = vec![Prim::Way(way)];
        for other in other_ways {
            if !primitives.contains(&Prim::Way(*other)) {
                primitives.push(Prim::Way(*other));
            }
        }
        // Repeated-error check: same code (message), same highlighted node (except
        // reversed), same primitive set.
        for error in &self.errors {
            if error.message != message {
                continue;
            }
            if code != REVERSED_COASTLINE
                && !node.is_some_and(|node| error.highlighted.contains(&Prim::Node(node)))
            {
                continue;
            }
            if error.primitives.len() != primitives.len()
                || !error
                    .primitives
                    .iter()
                    .all(|prim| primitives.contains(prim))
            {
                continue;
            }
            return;
        }
        self.errors.push(TestError {
            message: message.to_string(),
            description: None,
            code: java_string_hash(COASTLINES_CLASS),
            fixable: code == REVERSED_COASTLINE,
            fix: None,
            severity: Severity::Error,
            test: COASTLINES_NAME,
            primitives,
            highlighted: node.map(Prim::Node).into_iter().collect(),
            highlighted_segments: Vec::new(),
        });
    }
}

/// The `WronglyOrderedWays` test: closed `natural=coastline`/`natural=land` ways must not be
/// clockwise (land has to stay on the left).
pub fn run_wrongly_ordered(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for way in &ds.ways {
        if !way.is_closed() {
            continue;
        }
        let message = match way.tags.get("natural") {
            Some("coastline")
                if crate::validate::mapcss::expr::ring_is_clockwise(ds, &way.nodes)
                    == Some(true) =>
            {
                Some((
                    "Reversed coastline: land not on left side",
                    WRONGLY_ORDERED_COAST,
                ))
            }
            Some("land")
                if crate::validate::mapcss::expr::ring_is_clockwise(ds, &way.nodes)
                    == Some(true) =>
            {
                Some(("Reversed land: land not on left side", WRONGLY_ORDERED_LAND))
            }
            _ => None,
        };
        if let Some((message, _)) = message {
            errors.push(TestError {
                message: message.to_string(),
                description: None,
                code: java_string_hash(WRONGLY_ORDERED_CLASS),
                fixable: false,
                fix: None,
                severity: Severity::Warning,
                test: WRONGLY_ORDERED_NAME,
                primitives: vec![Prim::Way(way.id)],
                highlighted: Vec::new(),
                highlighted_segments: Vec::new(),
            });
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::Tags;

    fn square(ds: &mut DataSet, id: i64, clockwise: bool) -> i64 {
        let corners = if clockwise {
            vec![(0.0, 0.0), (0.0, 1.0), (1.0, 1.0), (1.0, 0.0)]
        } else {
            vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
        };
        let mut nodes = Vec::new();
        for (index, (lon, lat)) in corners.iter().enumerate() {
            let node_id = id * 10 + index as i64;
            ds.nodes.push(crate::osm::Node {
                id: node_id,
                lon: *lon,
                lat: *lat,
                tags: Tags::new(),
            });
            nodes.push(node_id);
        }
        nodes.push(nodes[0]);
        ds.ways.push(Way {
            id,
            nodes,
            tags: Tags::new(),
        });
        id
    }

    #[test]
    fn clockwise_coastline_is_reported() {
        let mut ds = DataSet::default();
        let id = square(&mut ds, 100, true);
        ds.ways[0].tags.put("natural", "coastline");
        let errors = run_wrongly_ordered(&ds);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].message,
            "Reversed coastline: land not on left side"
        );
        assert_eq!(errors[0].primitives, vec![Prim::Way(id)]);
    }

    #[test]
    fn anticlockwise_coastline_is_fine() {
        let mut ds = DataSet::default();
        square(&mut ds, 100, false);
        ds.ways[0].tags.put("natural", "coastline");
        assert!(run_wrongly_ordered(&ds).is_empty());
    }

    #[test]
    fn clockwise_land_is_reported() {
        let mut ds = DataSet::default();
        square(&mut ds, 100, true);
        ds.ways[0].tags.put("natural", "land");
        let errors = run_wrongly_ordered(&ds);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].message, "Reversed land: land not on left side");
    }

    fn add_node(ds: &mut DataSet, id: i64, lon: f64, lat: f64) {
        ds.nodes.push(crate::osm::Node {
            id,
            lon,
            lat,
            tags: Tags::new(),
        });
    }

    fn add_way(ds: &mut DataSet, id: i64, nodes: &[i64]) -> i64 {
        ds.ways.push(Way {
            id,
            nodes: nodes.to_vec(),
            tags: Tags::new(),
        });
        id
    }

    fn add_coastline(ds: &mut DataSet, id: i64, nodes: &[i64]) -> i64 {
        add_way(ds, id, nodes);
        ds.ways.last_mut().unwrap().tags.put("natural", "coastline");
        id
    }

    #[test]
    fn open_coastline_end_is_unordered() {
        let mut ds = DataSet::default();
        add_node(&mut ds, 1, 0.0, 0.0);
        add_node(&mut ds, 2, 1.0, 0.0);
        add_coastline(&mut ds, 10, &[1, 2]);
        add_coastline(&mut ds, 11, &[1, 2]);
        let errors = run_coastlines(&ds);
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Unordered coastline"),
            "{errors:?}"
        );
    }

    #[test]
    fn free_coastline_ends_are_unconnected() {
        // No `<bounds>` in the data model means a null download area, and `isIn(null)` is
        // true in the original, so both free ends are reported.
        let mut ds = DataSet::default();
        add_node(&mut ds, 1, 0.0, 0.0);
        add_node(&mut ds, 2, 1.0, 0.0);
        let way = add_coastline(&mut ds, 10, &[1, 2]);
        let errors = run_coastlines(&ds);
        let unconnected: Vec<_> = errors
            .iter()
            .filter(|error| error.message == "Unconnected coastline")
            .collect();
        assert_eq!(unconnected.len(), 2, "{errors:?}");
        for error in unconnected {
            assert_eq!(error.primitives, vec![Prim::Way(way)]);
            assert_eq!(error.severity, Severity::Error);
            assert!(!error.fixable);
            assert_eq!(error.highlighted.len(), 1);
        }
    }

    #[test]
    fn closed_coastline_touching_unclosed_is_unordered() {
        let mut ds = DataSet::default();
        add_node(&mut ds, 1, 0.0, 0.0);
        add_node(&mut ds, 2, 0.0, 1.0);
        add_node(&mut ds, 3, 1.0, 1.0);
        add_node(&mut ds, 4, 1.0, 0.0);
        add_coastline(&mut ds, 10, &[1, 2, 3, 4, 1]);
        add_coastline(&mut ds, 11, &[1, 2]);
        let errors = run_coastlines(&ds);
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Unordered coastline"),
            "{errors:?}"
        );
    }

    #[test]
    fn reversed_way_between_two_coastlines_is_fixable() {
        let mut ds = DataSet::default();
        add_node(&mut ds, 1, 0.0, 0.0);
        add_node(&mut ds, 2, 1.0, 0.0);
        add_node(&mut ds, 3, 0.0, 1.0);
        add_node(&mut ds, 4, 1.0, 1.0);
        let way = add_coastline(&mut ds, 10, &[1, 2]);
        add_coastline(&mut ds, 11, &[1, 3]);
        add_coastline(&mut ds, 12, &[4, 2]);
        let errors = run_coastlines(&ds);
        let reversed: Vec<_> = errors
            .iter()
            .filter(|error| error.message == "Reversed coastline")
            .collect();
        assert_eq!(reversed.len(), 1, "{errors:?}");
        assert_eq!(reversed[0].primitives, vec![Prim::Way(way)]);
        assert!(reversed[0].fixable);
        assert!(reversed[0].highlighted.is_empty());
    }

    #[test]
    fn clockwise_coastline_chain_is_reversed() {
        // A clockwise ring split in two ways: land would be on the right.
        let mut ds = DataSet::default();
        add_node(&mut ds, 1, 0.0, 0.0);
        add_node(&mut ds, 2, 0.0, 1.0);
        add_node(&mut ds, 3, 1.0, 1.0);
        add_node(&mut ds, 4, 1.0, 0.0);
        add_coastline(&mut ds, 10, &[1, 2, 3]);
        add_coastline(&mut ds, 11, &[3, 4, 1]);
        let errors = run_coastlines(&ds);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(
            errors[0].message,
            "Reversed coastline: land not on left side"
        );
        assert_eq!(errors[0].severity, Severity::Warning);
        assert_eq!(errors[0].primitives, vec![Prim::Way(10), Prim::Way(11)]);
    }

    #[test]
    fn interior_shared_node_is_unordered() {
        let mut ds = DataSet::default();
        for id in 1..=5 {
            add_node(&mut ds, id, id as f64, 0.0);
        }
        add_coastline(&mut ds, 10, &[1, 2, 3]);
        add_coastline(&mut ds, 11, &[4, 2, 5]);
        let errors = run_coastlines(&ds);
        let count = |message: &str| {
            errors
                .iter()
                .filter(|error| error.message == message)
                .count()
        };
        // The second way's interior node repeats the first error (same node, same primitive
        // set), so the original's repeated-error check keeps only one.
        assert_eq!(count("Unordered coastline"), 1, "{errors:?}");
        assert_eq!(count("Unconnected coastline"), 4, "{errors:?}");
    }

    #[test]
    fn unconnected_end_outside_bounds_is_not_reported() {
        let mut ds = DataSet::default();
        add_node(&mut ds, 1, 0.0, 0.0);
        add_node(&mut ds, 2, 5.0, 5.0);
        add_coastline(&mut ds, 10, &[1, 2]);
        ds.bounds = Some(crate::osm::Bounds {
            min_lat: -1.0,
            min_lon: -1.0,
            max_lat: 1.0,
            max_lon: 1.0,
        });
        let errors = run_coastlines(&ds);
        let unconnected = errors
            .iter()
            .filter(|error| error.message == "Unconnected coastline")
            .count();
        assert_eq!(unconnected, 1, "{errors:?}");
    }

    #[test]
    fn wrongly_ordered_runs_in_its_own_slot() {
        let mut ds = DataSet::default();
        let way = square(&mut ds, 100, true);
        ds.ways[0].tags.put("natural", "coastline");
        // A single closed way is not a chain, so Coastlines stays quiet.
        assert!(run(&ds).is_empty());
        let errors = run_wrongly_ordered(&ds);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].primitives, vec![Prim::Way(way)]);
    }
}
