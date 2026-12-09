//! The small plugins that ship with ROSM.
//!
//! They exist to make the two hooks real: the FIXME checker adds validator
//! findings and map markers, and the oneway plugin draws direction arrows.
//! Both are off by default and can be switched on in Preferences → Plugins.

use crate::model::{DataSet, Node, Way};
use crate::plugin::{MapOverlay, Plugin};
use crate::validation::{Primitive, Severity, ValidationError};

/// The validator test name the FIXME checker reports under.
pub const FIXME_TEST: &str = "FIXME tags";

/// The compiled-in plugins, in the order Preferences shows them.
pub(super) fn all() -> Vec<Box<dyn Plugin>> {
    vec![Box::new(FixmeChecker), Box::new(OnewayArrows)]
}

struct FixmeChecker;

impl Plugin for FixmeChecker {
    fn id(&self) -> &'static str {
        "fixme-checker"
    }

    fn name(&self) -> &'static str {
        "FIXME checker"
    }

    fn description(&self) -> &'static str {
        "Lists every fixme tag in the Validator and marks the object on the map."
    }

    fn validate(&self, data: &DataSet) -> Vec<ValidationError> {
        let mut errors = Vec::new();
        for node in data.nodes.values().filter(|node| !node.deleted) {
            if let Some(value) = node.tags.get("fixme") {
                errors.push(fixme_error(
                    format!("Node {}: {value}", node.id),
                    Primitive::Node(node.id),
                ));
            }
        }
        for way in data.ways.values().filter(|way| !way.deleted) {
            if let Some(value) = way.tags.get("fixme") {
                errors.push(fixme_error(
                    format!("Way {}: {value}", way.id),
                    Primitive::Way(way.id),
                ));
            }
        }
        for relation in data.relations.values().filter(|relation| !relation.deleted) {
            if let Some(value) = relation.tags.get("fixme") {
                errors.push(fixme_error(
                    format!("Relation {}: {value}", relation.id),
                    Primitive::Relation(relation.id),
                ));
            }
        }
        errors
    }

    fn map_overlays(&self, data: &DataSet) -> Vec<MapOverlay> {
        let mut overlays = Vec::new();
        for node in data.nodes.values().filter(|node| !node.deleted) {
            if node.tags.contains_key("fixme") {
                overlays.push(marker(node));
            }
        }
        for way in data.ways.values().filter(|way| !way.deleted) {
            if way.tags.contains_key("fixme")
                && let Some(node) = way_midpoint(data, way)
            {
                overlays.push(marker(node));
            }
        }
        overlays
    }
}

fn fixme_error(message: String, primitive: Primitive) -> ValidationError {
    ValidationError {
        test: FIXME_TEST,
        message,
        description: Some(
            "The fixme tag records a mapping task or an uncertainty that needs a survey."
                .to_owned(),
        ),
        severity: Severity::Warning,
        primitives: vec![primitive],
        fixes: Vec::new(),
    }
}

fn marker(node: &Node) -> MapOverlay {
    MapOverlay::Marker {
        lat: node.lat,
        lon: node.lon,
        radius: 7.0,
        color: [232, 72, 64, 220],
    }
}

fn way_midpoint<'a>(data: &'a DataSet, way: &Way) -> Option<&'a Node> {
    let middle = way.nodes.get(way.nodes.len() / 2)?;
    data.node(*middle)
}

struct OnewayArrows;

impl Plugin for OnewayArrows {
    fn id(&self) -> &'static str {
        "oneway-arrows"
    }

    fn name(&self) -> &'static str {
        "Oneway arrows"
    }

    fn description(&self) -> &'static str {
        "Draws a direction arrow on every highway way that carries a oneway tag."
    }

    fn map_overlays(&self, data: &DataSet) -> Vec<MapOverlay> {
        let mut overlays = Vec::new();
        for way in data.ways.values().filter(|way| !way.deleted) {
            if !way.tags.contains_key("highway") {
                continue;
            }
            let Some(direction) = way.tags.get("oneway") else {
                continue;
            };
            let reverse = match direction {
                "yes" | "true" | "1" => false,
                "-1" | "reverse" => true,
                _ => continue,
            };
            if way.nodes.len() < 2 {
                continue;
            }
            let middle = (way.nodes.len() - 1) / 2;
            let Some(first) = data.node(way.nodes[middle]) else {
                continue;
            };
            let Some(second) = data.node(way.nodes[middle + 1]) else {
                continue;
            };
            let (from, to) = if reverse {
                ((second.lat, second.lon), (first.lat, first.lon))
            } else {
                ((first.lat, first.lon), (second.lat, second.lon))
            };
            overlays.push(MapOverlay::Arrow {
                from,
                to,
                width: 2.0,
                color: [240, 132, 52, 235],
            });
        }
        overlays
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Tags, Way};

    fn node(id: i64, lat: f64, lon: f64) -> Node {
        Node::new(id, lat, lon)
    }

    fn tagged(mut node: Node, key: &str, value: &str) -> Node {
        node.tags.put(key, value);
        node
    }

    fn way(id: i64, nodes: &[i64], tags: &[(&str, &str)]) -> Way {
        let mut way = Way::new(id);
        way.nodes = nodes.to_vec();
        for (key, value) in tags {
            way.tags.put(*key, *value);
        }
        way
    }

    #[test]
    fn fixme_checker_reports_every_primitive_and_marks_its_position() {
        let mut data = DataSet::default();
        data.insert_node(tagged(node(1, 52.5, 13.4), "fixme", "survey name"));
        data.insert_node(node(2, 52.6, 13.5));
        data.insert_way(way(3, &[1, 2], &[("highway", "residential")]));
        data.insert_relation(crate::model::Relation {
            tags: {
                let mut tags = Tags::new();
                tags.put("fixme", "check members");
                tags
            },
            ..crate::model::Relation::new(4)
        });

        let checker = FixmeChecker;
        let errors = checker.validate(&data);
        assert_eq!(errors.len(), 2, "one tagged node and one tagged relation");
        assert_eq!(errors[0].test, FIXME_TEST);
        assert_eq!(errors[0].severity, Severity::Warning);
        assert_eq!(errors[0].primitives, vec![Primitive::Node(1)]);
        assert!(errors[0].message.contains("survey name"));
        assert_eq!(errors[1].primitives, vec![Primitive::Relation(4)]);

        let overlays = checker.map_overlays(&data);
        assert_eq!(overlays.len(), 1);
        assert_eq!(
            overlays[0],
            MapOverlay::Marker {
                lat: 52.5,
                lon: 13.4,
                radius: 7.0,
                color: [232, 72, 64, 220],
            }
        );

        // A fixme on a way is reported once and marked at the middle node.
        let mut data = DataSet::default();
        data.insert_node(node(1, 52.5, 13.4));
        data.insert_node(node(2, 52.6, 13.5));
        data.insert_node(node(3, 52.7, 13.6));
        data.insert_way(way(
            4,
            &[1, 2, 3],
            &[("highway", "residential"), ("fixme", "check alignment")],
        ));
        let errors = checker.validate(&data);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].primitives, vec![Primitive::Way(4)]);
        assert_eq!(
            checker.map_overlays(&data),
            vec![MapOverlay::Marker {
                lat: 52.6,
                lon: 13.5,
                radius: 7.0,
                color: [232, 72, 64, 220],
            }]
        );
    }

    #[test]
    fn oneway_arrows_follow_the_tag_direction() {
        let mut data = DataSet::default();
        data.insert_node(node(1, 52.5, 13.4));
        data.insert_node(node(2, 52.51, 13.4));
        data.insert_node(node(3, 52.52, 13.4));
        data.insert_way(way(
            4,
            &[1, 2, 3],
            &[("highway", "residential"), ("oneway", "yes")],
        ));
        data.insert_way(way(
            5,
            &[1, 2, 3],
            &[("highway", "residential"), ("oneway", "-1")],
        ));
        data.insert_way(way(
            6,
            &[1, 2, 3],
            &[("highway", "residential"), ("oneway", "no")],
        ));
        data.insert_way(way(
            7,
            &[1, 2, 3],
            &[("waterway", "stream"), ("oneway", "yes")],
        ));

        let overlays = OnewayArrows.map_overlays(&data);
        assert_eq!(overlays.len(), 2);
        assert_eq!(
            overlays[0],
            MapOverlay::Arrow {
                from: (52.51, 13.4),
                to: (52.52, 13.4),
                width: 2.0,
                color: [240, 132, 52, 235],
            }
        );
        assert_eq!(
            overlays[1],
            MapOverlay::Arrow {
                from: (52.52, 13.4),
                to: (52.51, 13.4),
                width: 2.0,
                color: [240, 132, 52, 235],
            }
        );
        assert!(OnewayArrows.validate(&data).is_empty());
    }
}
