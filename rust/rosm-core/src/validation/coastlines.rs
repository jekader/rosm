//! Port of `org.openstreetmap.josm.data.validation.tests.Coastlines`.
//!
//! Checks that coastline ways connect end to end, are not unordered, and that
//! closed coastline rings run counter-clockwise (land on the left). A reversed
//! way offers JOSM's reverse fix.

use crate::model::{DataSet, Way};

use super::{is_clockwise, Fix, Primitive, Severity, ValidationError};

const TEST_NAME: &str = "Coastlines";

const UNCONNECTED: &str = "Unconnected coastline";
const UNORDERED: &str = "Unordered coastline";
const REVERSED: &str = "Reversed coastline";

pub(super) fn run(data: &DataSet) -> Vec<ValidationError> {
    let ways: Vec<&Way> = data
        .ways
        .values()
        .filter(|way| !way.deleted && way.tags.get("natural") == Some("coastline"))
        .collect();
    let mut errors = Vec::new();
    check_connections(data, &ways, &mut errors);
    check_direction(data, &ways, &mut errors);
    errors
}

/// The other coastline ways that reference `node`.
fn coastline_ways_at<'a>(ways: &[&'a Way], node: i64, except: i64) -> Vec<&'a Way> {
    ways.iter()
        .copied()
        .filter(|way| way.id != except && way.nodes.contains(&node))
        .collect()
}

fn in_downloaded_area(data: &DataSet, node: i64) -> bool {
    let Some(bounds) = data.bounds else {
        return true;
    };
    data.node(node)
        .is_some_and(|node| bounds.contains(node.lon, node.lat))
}

fn error(message: &str, ways: &[&Way], node: Option<i64>) -> ValidationError {
    let mut primitives: Vec<Primitive> = ways.iter().map(|way| Primitive::Way(way.id)).collect();
    if let Some(node) = node {
        primitives.push(Primitive::Node(node));
    }
    ValidationError::new(TEST_NAME, message, None, Severity::Error, primitives)
}

fn add(error: ValidationError, errors: &mut Vec<ValidationError>) {
    if errors
        .iter()
        .any(|existing| existing.message == error.message && existing.primitives == error.primitives)
    {
        return;
    }
    errors.push(error);
}

/// JOSM's `checkConnections`: every coastline end must meet exactly one other
/// coastline end, and inner nodes must not touch another coastline.
fn check_connections(data: &DataSet, ways: &[&Way], errors: &mut Vec<ValidationError>) {
    for &way in ways {
        let count = way.nodes.len();
        for (index, node) in way.nodes.iter().copied().enumerate() {
            let connected = coastline_ways_at(ways, node, way.id);
            if index == 0 {
                if connected.is_empty()
                    && Some(node) != way.nodes.last().copied()
                    && in_downloaded_area(data, node)
                {
                    add(error(UNCONNECTED, &[way], Some(node)), errors);
                }
                if connected.len() == 1 {
                    let other = connected[0];
                    if Some(node) != other.nodes.last().copied() {
                        check_if_reversed(ways, way, other, node, errors);
                    }
                    if way.is_closed() && other.is_closed() {
                        add(error(UNORDERED, &[way, other], Some(node)), errors);
                    }
                }
            } else if index == count - 1 {
                if connected.is_empty()
                    && Some(node) != way.nodes.first().copied()
                    && in_downloaded_area(data, node)
                {
                    add(error(UNCONNECTED, &[way], Some(node)), errors);
                }
                if connected.len() == 1 {
                    let other = connected[0];
                    if Some(node) != other.nodes.first().copied() {
                        check_if_reversed(ways, way, other, node, errors);
                    }
                }
            } else if !connected.is_empty() {
                let mut involved = vec![way];
                involved.extend(connected);
                add(error(UNORDERED, &involved, Some(node)), errors);
            }
        }
    }
}

/// JOSM's `checkIfReversed`: would reversing `way` connect both ends? Then
/// offer the reverse fix, otherwise report it as unordered.
fn check_if_reversed(
    ways: &[&Way],
    way: &Way,
    other: &Way,
    node: i64,
    errors: &mut Vec<ValidationError>,
) {
    let mut head_fixed_with_reverse = false;
    let mut tail_fixed_with_reverse = false;
    let mut other_coastline_ways = 0;
    let mut connected_to_first: Option<i64> = None;
    for i in 0..2 {
        let Some(end) = (if i == 0 {
            way.nodes.first()
        } else {
            way.nodes.last()
        })
        .copied() else {
            continue;
        };
        for connected in coastline_ways_at(ways, end, way.id) {
            if i == 0 && connected.nodes.first() == Some(&end) {
                head_fixed_with_reverse = true;
                connected_to_first = Some(connected.id);
            } else if i == 1 && connected.nodes.last() == Some(&end) {
                if Some(connected.id) != connected_to_first {
                    tail_fixed_with_reverse = true;
                }
            } else {
                other_coastline_ways += 1;
            }
        }
    }
    if other_coastline_ways == 0 && head_fixed_with_reverse && tail_fixed_with_reverse {
        let mut reversed = error(REVERSED, &[way], None);
        reversed.fixes.push(Fix::ReverseWay(way.id));
        add(reversed, errors);
    } else {
        add(error(UNORDERED, &[way, other], Some(node)), errors);
    }
}

/// JOSM's `checkDirection`: follow connected coastline ways into rings and
/// report clockwise rings made of more than one way.
fn check_direction(data: &DataSet, ways: &[&Way], errors: &mut Vec<ValidationError>) {
    let mut done: Vec<i64> = Vec::new();
    for &way in ways {
        if done.contains(&way.id) {
            continue;
        }
        done.push(way.id);
        let mut visited: Vec<&Way> = vec![way];
        let mut nodes: Vec<i64> = way.nodes.clone();
        let mut current: &Way = way;
        while nodes.first() != nodes.last() {
            let Some(last) = nodes.last().copied() else {
                break;
            };
            let mut continuation = None;
            for other in ways {
                if other.id == current.id || done.contains(&other.id) {
                    continue;
                }
                if other.nodes.first() == Some(&last) {
                    continuation = Some(*other);
                    break;
                }
            }
            let Some(other) = continuation else {
                break;
            };
            done.push(other.id);
            visited.push(other);
            nodes.pop(); // the shared connection node
            nodes.extend(other.nodes.iter().copied());
            current = other;
        }
        // Simple closed ways are reported by WronglyOrderedWays.
        if visited.len() > 1 && nodes.first() == nodes.last() && is_clockwise(data, &nodes) {
            errors.push(ValidationError::new(
                TEST_NAME,
                "Reversed coastline: land not on left side",
                None,
                Severity::Warning,
                visited.iter().map(|way| Primitive::Way(way.id)).collect(),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_unconnected_coastline_ends() {
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"/><node id="2" lat="0" lon="1"/>
                 <way id="10"><nd ref="1"/><nd ref="2"/><tag k="natural" v="coastline"/></way>
               </osm>"#,
        );
        let errors = run(&data);
        assert!(
            errors.iter().all(|error| error.message == UNCONNECTED),
            "{errors:?}"
        );
        assert_eq!(errors.len(), 2, "both ends are unconnected");
    }

    #[test]
    fn offers_the_reverse_fix_when_reversing_connects_both_ends() {
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"/><node id="2" lat="0" lon="1"/>
                 <node id="3" lat="1" lon="0"/><node id="4" lat="-1" lon="1"/>
                 <way id="10"><nd ref="1"/><nd ref="2"/><tag k="natural" v="coastline"/></way>
                 <way id="11"><nd ref="1"/><nd ref="3"/><tag k="natural" v="coastline"/></way>
                 <way id="12"><nd ref="4"/><nd ref="2"/><tag k="natural" v="coastline"/></way>
               </osm>"#,
        );
        let errors = run(&data);
        let reversed = errors
            .iter()
            .find(|error| error.message == REVERSED)
            .expect("a reversed error");
        assert_eq!(reversed.primitives, vec![Primitive::Way(10)]);
        assert_eq!(reversed.fixes, vec![Fix::ReverseWay(10)]);
    }

    #[test]
    fn reports_a_clockwise_ring_of_several_ways() {
        // A clockwise square split into two ways.
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"/><node id="2" lat="1" lon="0"/>
                 <node id="3" lat="1" lon="1"/><node id="4" lat="0" lon="1"/>
                 <way id="10"><nd ref="1"/><nd ref="2"/><nd ref="3"/><tag k="natural" v="coastline"/></way>
                 <way id="11"><nd ref="3"/><nd ref="4"/><nd ref="1"/><tag k="natural" v="coastline"/></way>
               </osm>"#,
        );
        let errors = run(&data);
        assert!(
            errors.iter().any(|error| {
                error.message == "Reversed coastline: land not on left side"
                    && error.severity == Severity::Warning
                    && error.primitives == vec![Primitive::Way(10), Primitive::Way(11)]
            }),
            "{errors:?}"
        );
    }
}
