//! Data validation: a small, honest slice of JOSM's validator ported from the
//! checks in `rust/app/src/validate`.
//!
//! The checks here are the ones that are useful on any data set and cheap to
//! run: untagged and unconnected nodes, untagged/empty/one-node ways, unclosed
//! ways whose tags imply an area, and duplicated nodes. Every error carries the
//! primitives to select in the GUI.

use std::collections::HashSet;

use crate::model::{DataSet, Tags, Way};

/// JOSM's error levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    Other,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warning => "Warning",
            Self::Other => "Other",
        }
    }
}

/// A primitive an error points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primitive {
    Node(i64),
    Way(i64),
    Relation(i64),
}

impl Primitive {
    pub fn id(self) -> i64 {
        match self {
            Self::Node(id) | Self::Way(id) | Self::Relation(id) => id,
        }
    }

    pub fn kind(self) -> &'static str {
        match self {
            Self::Node(_) => "node",
            Self::Way(_) => "way",
            Self::Relation(_) => "relation",
        }
    }

    pub fn label(self) -> String {
        format!("{} {}", self.kind(), self.id())
    }
}

/// One validator finding.
#[derive(Clone, Debug, PartialEq)]
pub struct ValidationError {
    /// The JOSM test name, e.g. "Unclosed Ways".
    pub test: &'static str,
    pub message: String,
    pub description: Option<String>,
    pub severity: Severity,
    /// The primitives to show (the GUI selects the first).
    pub primitives: Vec<Primitive>,
}

impl ValidationError {
    pub fn summary(&self) -> String {
        match &self.description {
            Some(description) if !description.is_empty() => {
                format!("{}: {description}", self.message)
            }
            _ => self.message.clone(),
        }
    }

    fn new(
        test: &'static str,
        message: impl Into<String>,
        description: Option<String>,
        severity: Severity,
        primitives: Vec<Primitive>,
    ) -> Self {
        Self {
            test,
            message: message.into(),
            description,
            severity,
            primitives,
        }
    }
}

/// Runs every check, in JOSM's tree order (by test name).
pub fn validate(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    errors.extend(duplicate_nodes(data));
    errors.extend(unclosed_ways(data));
    errors.extend(untagged_nodes(data));
    errors.extend(untagged_ways(data));
    errors.sort_by(|a, b| {
        a.test
            .cmp(b.test)
            .then_with(|| a.severity.cmp(&b.severity))
            .then_with(|| {
                a.primitives
                    .first()
                    .map(|p| p.id())
                    .cmp(&b.primitives.first().map(|p| p.id()))
            })
    });
    errors
}

/// `OsmPrimitive.isTagged()`: has at least one "interesting" key.
pub fn is_tagged(tags: &Tags) -> bool {
    tags.iter().any(|(key, _)| !is_uninteresting_key(key))
}

/// `AbstractPrimitive.isUninterestingKey`.
pub fn is_uninteresting_key(key: &str) -> bool {
    let uninteresting: &[&str] = &[
        "source", "source_ref", "source:", "comment", "import", "watch", "watch:",
        "description", "attribution", "gpx:", "note", "fixme", "FIXME",
    ];
    if uninteresting.contains(&key) {
        return true;
    }
    if let Some(position) = key.find(':')
        && position > 0
    {
        return uninteresting.contains(&&key[..=position]);
    }
    false
}

/// `OsmUtils.getOsmBoolean`.
pub fn osm_boolean(value: &str) -> Option<bool> {
    match value {
        "yes" | "true" | "1" => Some(true),
        "no" | "false" | "0" => Some(false),
        _ => None,
    }
}

/// Node ids referenced by at least one way or relation.
pub fn referrer_nodes(data: &DataSet) -> HashSet<i64> {
    let mut nodes = HashSet::new();
    for way in data.ways.values() {
        nodes.extend(way.nodes.iter().copied());
    }
    for relation in data.relations.values() {
        for member in &relation.members {
            if member.kind == "node" {
                nodes.insert(member.id);
            }
        }
    }
    nodes
}

fn live_nodes(data: &DataSet) -> impl Iterator<Item = &crate::model::Node> {
    data.nodes.values().filter(|node| !node.deleted)
}

fn live_ways(data: &DataSet) -> impl Iterator<Item = &Way> {
    data.ways.values().filter(|way| !way.deleted)
}

// ----------------------------------------------------------------------
// Duplicated nodes
// ----------------------------------------------------------------------

fn duplicate_nodes(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Duplicated nodes";
    let mut groups: Vec<((i64, i64), Vec<i64>)> = Vec::new();
    for node in live_nodes(data) {
        // Java's Math.round to OSM precision.
        let key = (
            (node.lat * 1e7 + 0.5).floor() as i64,
            (node.lon * 1e7 + 0.5).floor() as i64,
        );
        match groups.iter_mut().find(|(group, _)| *group == key) {
            Some((_, members)) => members.push(node.id),
            None => groups.push((key, vec![node.id])),
        }
    }
    let mut errors = Vec::new();
    for (_, members) in groups {
        if members.len() < 2 {
            continue;
        }
        let nodes: Vec<&crate::model::Node> = members
            .iter()
            .filter_map(|id| data.node(*id))
            .collect();
        // Nodes with distinct elevations are a legitimate stack, as in JOSM.
        let mut elevations: Vec<&str> = nodes
            .iter()
            .filter_map(|node| node.tags.get("ele"))
            .collect();
        elevations.sort_unstable();
        elevations.dedup();
        if elevations.len() == nodes.len() {
            continue;
        }
        errors.push(ValidationError::new(
            TEST,
            "Nodes at same position",
            None,
            Severity::Warning,
            nodes
                .iter()
                .map(|node| Primitive::Node(node.id))
                .collect(),
        ));
    }
    errors
}

// ----------------------------------------------------------------------
// Untagged and unconnected nodes
// ----------------------------------------------------------------------

fn untagged_nodes(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Untagged and unconnected nodes";
    let referenced = referrer_nodes(data);
    let mut errors = Vec::new();
    for node in live_nodes(data) {
        if is_tagged(&node.tags) || referenced.contains(&node.id) {
            continue;
        }
        let description = if node.tags.is_empty() {
            Some("No tags".to_owned())
        } else {
            node.tags.iter().find_map(|(key, value)| {
                let key_lower = key.to_lowercase();
                let value_lower = value.to_lowercase();
                if key_lower.contains("fixme") || value_lower.contains("fixme") {
                    Some("Has tag containing 'fixme'".to_owned())
                } else if key.starts_with("note")
                    || key.starts_with("comment")
                    || key.starts_with("description")
                {
                    Some("Has key 'note' or 'comment' or 'description'".to_owned())
                } else if key.starts_with("created_by") {
                    Some("Has key 'created_by'".to_owned())
                } else if key.starts_with("watch") {
                    Some("Has key 'watch'".to_owned())
                } else if key.starts_with("source") {
                    Some("Has key 'source'".to_owned())
                } else {
                    None
                }
            })
        };
        errors.push(ValidationError::new(
            TEST,
            "Unconnected nodes without physical tags",
            description,
            Severity::Warning,
            vec![Primitive::Node(node.id)],
        ));
    }
    errors
}

// ----------------------------------------------------------------------
// Untagged, empty and one node ways
// ----------------------------------------------------------------------

fn untagged_ways(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Untagged, empty and one node ways";
    let mut used_in_relations = HashSet::new();
    for relation in data.relations.values().filter(|relation| !relation.deleted) {
        let multipolygon = relation.tags.get("type") == Some("multipolygon");
        for member in &relation.members {
            if member.kind != "way" {
                continue;
            }
            if multipolygon || ["outer", "inner", "perimeter", "edge", "outline"].contains(&member.role.as_str()) {
                used_in_relations.insert(member.id);
            }
        }
    }
    let mut errors = Vec::new();
    for way in live_ways(data) {
        if !is_tagged(&way.tags)
            && way.tags.get("area") != Some("yes")
            && !used_in_relations.contains(&way.id)
        {
            let message = if way.tags.is_empty() {
                "Untagged ways"
            } else {
                "Untagged ways (commented)"
            };
            errors.push(ValidationError::new(
                TEST,
                message,
                None,
                Severity::Warning,
                vec![Primitive::Way(way.id)],
            ));
        }
        if way.nodes.is_empty() {
            errors.push(ValidationError::new(
                TEST,
                "Empty ways",
                None,
                Severity::Error,
                vec![Primitive::Way(way.id)],
            ));
        } else if way.nodes.len() == 1 {
            errors.push(ValidationError::new(
                TEST,
                "One node ways",
                None,
                Severity::Error,
                vec![Primitive::Way(way.id)],
            ));
        }
    }
    errors
}

// ----------------------------------------------------------------------
// Unclosed ways
// ----------------------------------------------------------------------

struct Check {
    key: &'static str,
    message: &'static str,
    special: &'static [&'static str],
    /// `true`: special values are ignored; `false`: only special values count.
    ignore: bool,
    boolean: bool,
}

const CHECKS: &[Check] = &[
    Check {
        key: "natural",
        message: "natural type {0}",
        special: &[
            "arete", "bay", "cave", "cliff", "coastline", "earth_bank", "gorge", "gully",
            "mountain_range", "peak", "ridge", "saddle", "strait", "tree", "tree_row", "valley",
            "volcano",
        ],
        ignore: true,
        boolean: false,
    },
    Check { key: "landuse", message: "landuse type {0}", special: &[], ignore: true, boolean: false },
    Check {
        key: "amenity",
        message: "amenity type {0}",
        special: &["bench", "bicycle_parking", "weighbridge"],
        ignore: true,
        boolean: false,
    },
    Check {
        key: "sport",
        message: "sport type {0}",
        special: &[
            "water_slide", "climbing", "skiing", "toboggan", "bobsleigh", "karting", "motor",
            "motocross", "cycling", "running",
        ],
        ignore: true,
        boolean: false,
    },
    Check {
        key: "tourism",
        message: "tourism type {0}",
        special: &["attraction", "artwork"],
        ignore: true,
        boolean: false,
    },
    Check { key: "shop", message: "shop type {0}", special: &[], ignore: true, boolean: false },
    Check {
        key: "leisure",
        message: "leisure type {0}",
        special: &["track", "slipway", "barefoot"],
        ignore: true,
        boolean: false,
    },
    Check {
        key: "waterway",
        message: "waterway type {0}",
        special: &["riverbank"],
        ignore: false,
        boolean: false,
    },
    Check { key: "boundary", message: "boundary type {0}", special: &[], ignore: true, boolean: false },
    Check {
        key: "area:highway",
        message: "area:highway type {0}",
        special: &[],
        ignore: true,
        boolean: false,
    },
    Check { key: "place", message: "place type {0}", special: &[], ignore: true, boolean: false },
    Check { key: "building", message: "building", special: &[], ignore: true, boolean: true },
    Check { key: "area", message: "area", special: &[], ignore: true, boolean: true },
];

fn unclosed_ways(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    for way in live_ways(data) {
        if way.is_closed() {
            continue;
        }
        for check in CHECKS {
            if check.key == "boundary" && is_multipolygon_member(data, way.id) {
                break;
            }
            if let Some(error) = unclosed_error(way, check) {
                errors.push(error);
                break;
            }
        }
    }
    errors
}

fn unclosed_error(way: &Way, check: &Check) -> Option<ValidationError> {
    let value = way.tags.get(check.key)?;
    let erroneous = if check.boolean {
        osm_boolean(value) != Some(false)
    } else if check.ignore {
        !check.special.contains(&value)
    } else {
        check.special.contains(&value)
    };
    if !erroneous {
        return None;
    }
    let severity = if (check.ignore && !check.special.is_empty()) || check.key == "boundary" {
        Severity::Warning
    } else {
        Severity::Error
    };
    let description = if check.message.contains("{0}") {
        check.message.replace("{0}", value)
    } else {
        check.message.to_owned()
    };
    Some(ValidationError::new(
        "Unclosed Ways",
        "Unclosed way",
        Some(description),
        severity,
        vec![Primitive::Way(way.id)],
    ))
}

fn is_multipolygon_member(data: &DataSet, way_id: i64) -> bool {
    data.relations.values().any(|relation| {
        relation.tags.get("type") == Some("multipolygon")
            && relation
                .members
                .iter()
                .any(|member| member.kind == "way" && member.id == way_id)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(xml: &str) -> DataSet {
        crate::xml::parse_str(xml)
    }

    #[test]
    fn a_clean_data_set_has_no_errors() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'><tag k='amenity' v='bench'/></node>\
             <node id='2' lat='2' lon='2'><tag k='amenity' v='bench'/></node>\
             <way id='10'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way></osm>",
        );
        assert_eq!(validate(&data), Vec::new());
    }

    #[test]
    fn untagged_unconnected_nodes_are_reported() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/>\
             <node id='2' lat='2' lon='2'><tag k='source' v='survey'/></node></osm>",
        );
        let errors = validate(&data);
        assert_eq!(errors.len(), 2);
        assert!(errors.iter().all(|error| error.test == "Untagged and unconnected nodes"));
        assert_eq!(errors[0].primitives[0], Primitive::Node(1));
        assert_eq!(errors[1].description.as_deref(), Some("Has key 'source'"));
    }

    #[test]
    fn a_referenced_node_is_not_unconnected() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='2' lon='2'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/></way></osm>",
        );
        let errors = validate(&data);
        // The way itself is untagged, but neither node is unconnected.
        assert!(
            errors
                .iter()
                .all(|error| error.test != "Untagged and unconnected nodes")
        );
    }

    #[test]
    fn untagged_and_empty_ways_are_reported() {
        let data = parse(
            "<osm><way id='10'/>\
             <way id='11'><nd ref='1'/></way></osm>",
        );
        let errors = validate(&data);
        let messages: Vec<&str> = errors.iter().map(|error| error.message.as_str()).collect();
        assert!(messages.contains(&"Untagged ways"));
        assert!(messages.contains(&"Empty ways"));
        assert!(messages.contains(&"One node ways"));
    }

    #[test]
    fn an_unclosed_building_is_reported() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='2' lon='2'/>\
             <node id='3' lat='3' lon='3'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/>\
             <tag k='building' v='yes'/></way></osm>",
        );
        let errors = validate(&data);
        let unclosed = errors
            .iter()
            .find(|error| error.test == "Unclosed Ways")
            .expect("unclosed way");
        assert_eq!(unclosed.severity, Severity::Error);
        assert_eq!(unclosed.primitives, vec![Primitive::Way(10)]);
    }

    #[test]
    fn a_closed_building_is_fine() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='2' lon='2'/>\
             <node id='3' lat='3' lon='3'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='1'/>\
             <tag k='building' v='yes'/></way></osm>",
        );
        assert!(
            validate(&data)
                .iter()
                .all(|error| error.test != "Unclosed Ways")
        );
    }

    #[test]
    fn duplicated_nodes_are_grouped_but_distinct_elevations_are_kept() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='1'/></osm>",
        );
        let errors = validate(&data);
        let duplicated = errors
            .iter()
            .find(|error| error.test == "Duplicated nodes")
            .expect("duplicated nodes");
        assert_eq!(duplicated.primitives.len(), 2);

        let data = parse(
            "<osm><node id='1' lat='1' lon='1'><tag k='ele' v='10'/></node>\
             <node id='2' lat='1' lon='1'><tag k='ele' v='20'/></node></osm>",
        );
        assert!(
            validate(&data)
                .iter()
                .all(|error| error.test != "Duplicated nodes")
        );
    }

    #[test]
    fn errors_are_sorted_by_test_then_severity() {
        let data = parse("<osm><node id='1' lat='1' lon='1'/><way id='10'/></osm>");
        let errors = validate(&data);
        let tests: Vec<&str> = errors.iter().map(|error| error.test).collect();
        let mut sorted = tests.clone();
        sorted.sort_unstable();
        assert_eq!(tests, sorted);
    }
}
