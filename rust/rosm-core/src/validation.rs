//! Data validation: a small, honest slice of JOSM's validator ported from the
//! checks in `rust/app/src/validate`.
//!
//! The checks here are the ones that are useful on any data set and cheap to
//! run: untagged and unconnected nodes, untagged/empty/one-node ways, unclosed
//! ways whose tags imply an area, and duplicated nodes. Every error carries the
//! primitives to select in the GUI.

use std::collections::{HashMap, HashSet};

use crate::model::{DataSet, Tags, Way};

mod addresses;
mod coastlines;
mod conditional_keys;
mod connectivity_relations;
mod crossing_ways;
mod cycle_detector;
mod highways;
mod internet_tags;
mod multipolygon;
mod power_lines;
mod relation_checker;
mod right_angle_building;
mod similar_named_ways;
mod turnrestrictions;
mod wrongly_ordered_ways;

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

/// An automatic fix the validator offers for one error. The GUI applies each
/// one through [`crate::editor::Editor::apply_validation_fix`], so every fix is
/// a single undoable command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fix {
    /// Delete the primitive, detaching it from its referrers.
    Delete(Primitive),
    /// Delete several primitives in one command.
    DeleteAll(Vec<Primitive>),
    /// Close an open way (append its first node).
    CloseWay(i64),
    /// Merge every listed node into the first one.
    MergeNodes(Vec<i64>),
    /// Remove one duplicated occurrence of a node from a way.
    RemoveWayNode { way: i64, node: i64 },
    /// Remove repeated relation members, keeping the first occurrence of each.
    RemoveRepeatedRelationMembers {
        relation: i64,
        members: Vec<Primitive>,
    },
    /// Reverse a way's node order (JOSM's `Coastlines` reverse fix).
    ReverseWay(i64),
    /// Remove members from a relation (JOSM's `RelationChecker` loop fix).
    RemoveRelationMembers {
        relation: i64,
        members: Vec<Primitive>,
    },
    /// Replace one tag value (JOSM's `ChangePropertyCommand` fixes, e.g. the
    /// prettified opening_hours value).
    SetTag {
        primitive: Primitive,
        key: String,
        value: String,
    },
    /// Add or replace one tag (MapCSS `fixAdd`).
    AddTag {
        primitive: Primitive,
        key: String,
        value: String,
    },
    /// Remove one tag (MapCSS `fixRemove`).
    RemoveTag { primitive: Primitive, key: String },
    /// Rename a tag key, keeping its value (MapCSS `fixChangeKey`).
    ChangeKey {
        primitive: Primitive,
        old_key: String,
        new_key: String,
    },
}

impl Fix {
    /// A short button label.
    pub fn label(&self) -> String {
        match self {
            Self::Delete(primitive) => format!("Delete {}", primitive.label()),
            Self::DeleteAll(primitives) => format!("Delete {} duplicates", primitives.len()),
            Self::CloseWay(way) => format!("Close way {way}"),
            Self::MergeNodes(nodes) => format!("Merge {} nodes", nodes.len()),
            Self::RemoveWayNode { way, node } => {
                format!("Remove node {node} from way {way}")
            }
            Self::RemoveRepeatedRelationMembers { relation, members } => {
                format!(
                    "Remove {} repeated member(s) from relation {relation}",
                    members.len()
                )
            }
            Self::ReverseWay(way) => format!("Reverse way {way}"),
            Self::RemoveRelationMembers { relation, members } => {
                format!(
                    "Remove {} member(s) from relation {relation}",
                    members.len()
                )
            }
            Self::SetTag {
                primitive,
                key,
                value,
            } => format!("Set {key}={value} on {}", primitive.label()),
            Self::AddTag {
                primitive,
                key,
                value,
            } => format!("Add {key}={value} to {}", primitive.label()),
            Self::RemoveTag { primitive, key } => {
                format!("Remove {key} from {}", primitive.label())
            }
            Self::ChangeKey {
                primitive,
                old_key,
                new_key,
            } => format!("Change {old_key} to {new_key} on {}", primitive.label()),
        }
    }

    /// The primitives this fix reads or changes. The GUI uses it to skip a
    /// second fix that would touch an already fixed primitive in one batch.
    pub fn targets(&self) -> Vec<Primitive> {
        match self {
            Self::Delete(primitive)
            | Self::SetTag { primitive, .. }
            | Self::AddTag { primitive, .. }
            | Self::RemoveTag { primitive, .. }
            | Self::ChangeKey { primitive, .. } => vec![*primitive],
            Self::DeleteAll(primitives) => primitives.clone(),
            Self::CloseWay(way) | Self::ReverseWay(way) => vec![Primitive::Way(*way)],
            Self::MergeNodes(nodes) => nodes.iter().copied().map(Primitive::Node).collect(),
            Self::RemoveWayNode { way, .. } => vec![Primitive::Way(*way)],
            Self::RemoveRepeatedRelationMembers { relation, .. }
            | Self::RemoveRelationMembers { relation, .. } => vec![Primitive::Relation(*relation)],
        }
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
    /// The automatic fixes offered for this error.
    pub fixes: Vec<Fix>,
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
            fixes: Vec::new(),
        }
    }

    /// Offers one automatic fix for this error.
    fn with_fix(mut self, fix: Fix) -> Self {
        self.fixes.push(fix);
        self
    }
}

/// Options matching JOSM's validator preferences.
#[derive(Clone, Copy, Debug)]
pub struct ValidationOptions {
    /// `validator.other`: report the Other-severity findings of the checks
    /// that gate them (opening-hours prettifying, sharp angles, overlapping
    /// ways, unconnected ways). JOSM's default is off.
    pub include_other: bool,
}

impl Default for ValidationOptions {
    fn default() -> Self {
        Self {
            include_other: false,
        }
    }
}

/// Checks whose Other-severity findings JOSM only reports when
/// `validator.other` is on (`includeOtherSeverityChecks` call sites).
const OTHER_GATED_TESTS: &[&str] = &[
    "Opening hours syntax",
    "Overlapping ways",
    "Sharp angles",
    "Unconnected highways",
    "Unconnected power ways",
    "Unconnected waterways",
];

/// Runs every check with JOSM's default preferences.
pub fn validate(data: &DataSet) -> Vec<ValidationError> {
    validate_with(data, ValidationOptions::default())
}

/// Runs every check, in JOSM's tree order (by test name).
pub fn validate_with(data: &DataSet, options: ValidationOptions) -> Vec<ValidationError> {
    // `ROSM_VALIDATOR_TIMING` prints one line per check (the GUI's part split
    // uses the same switch), like the paint timing switch.
    let timing = std::env::var_os("ROSM_VALIDATOR_TIMING").is_some();
    let mut errors = Vec::new();
    macro_rules! check {
        ($name:expr, $check:expr) => {{
            let start = std::time::Instant::now();
            let before = errors.len();
            errors.extend($check);
            if timing {
                eprintln!(
                    "check {:<24} {:9.1} ms  {} errors",
                    $name,
                    start.elapsed().as_secs_f64() * 1000.0,
                    errors.len() - before,
                );
            }
        }};
    }
    check!("Barriers and entrances", barriers_entrances(data));
    check!("Addresses", addresses::run(data));
    check!("Coastlines", coastlines::run(data));
    check!("Conditional keys", conditional_keys::run(data));
    check!("Connectivity relations", connectivity_relations::run(data));
    check!("Crossing ways", crossing_ways::run(data));
    check!("Cycle detector", cycle_detector::run(data));
    check!("Direction nodes", direction_nodes(data));
    check!("Duplicated nodes", duplicate_nodes(data));
    check!("Duplicated relations", duplicate_relations(data));
    check!("Duplicated ways", duplicate_ways(data));
    check!("Duplicated way nodes", duplicated_way_nodes(data));
    check!("Highways", highways::run(data));
    check!("Internet tags", internet_tags::run(data));
    check!("Lanes", lanes(data));
    check!("Long segments", long_segments(data));
    check!("Multipolygon", multipolygon::run(data));
    check!("Name mismatch", name_mismatch(data));
    check!("Opening hours", opening_hours_syntax(data));
    check!("Overlapping ways", overlapping_ways(data));
    check!("Power lines", power_lines::run(data));
    check!("Public transport routes", public_transport_routes(data));
    check!("Relation checker", relation_checker::run(data));
    check!("Right angle buildings", right_angle_building::run(data));
    check!("Self intersecting ways", self_intersecting_ways(data));
    check!("Sharp angles", sharp_angles(data));
    check!("Similar named ways", similar_named_ways::run(data));
    check!("Turn restrictions", turnrestrictions::run(data));
    check!("Unclosed ways", unclosed_ways(data));
    check!("Unconnected ways", unconnected_ways(data));
    check!("Untagged nodes", untagged_nodes(data));
    check!("Untagged ways", untagged_ways(data));
    check!("Way connected to area", way_connected_to_area(data));
    check!("Wrongly ordered ways", wrongly_ordered_ways::run(data));
    if !options.include_other {
        errors.retain(|error| {
            error.severity != Severity::Other
                || !OTHER_GATED_TESTS.iter().any(|test| *test == error.test)
        });
    }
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

/// Ways that reference each node, in way-id order. Several checks ask "which
/// ways use this node" once per node; scanning the whole way map for each node
/// is quadratic, so build the parent index once per validation run. A way that
/// repeats a node appears once, matching a `nodes.contains(&node)` filter.
pub(crate) fn ways_by_node(data: &DataSet) -> HashMap<i64, Vec<&Way>> {
    let mut by_node: HashMap<i64, Vec<&Way>> = HashMap::new();
    // JOSM's `Node.getParentWays()` follows the order the ways were read.
    let ordered: Vec<&Way> = if data.way_order.is_empty() {
        data.ways.values().collect()
    } else {
        let mut ways: Vec<&Way> = data
            .way_order
            .iter()
            .filter_map(|id| data.ways.get(id))
            .collect();
        if ways.len() != data.ways.len() {
            let seen: std::collections::HashSet<i64> = ways.iter().map(|way| way.id).collect();
            ways.extend(data.ways.values().filter(|way| !seen.contains(&way.id)));
        }
        ways
    };
    for way in ordered {
        for node in &way.nodes {
            let list = by_node.entry(*node).or_default();
            if list.last().map(|existing| existing.id) != Some(way.id) {
                list.push(way);
            }
        }
    }
    by_node
}

fn live_nodes(data: &DataSet) -> impl Iterator<Item = &crate::model::Node> {
    data.nodes.values().filter(|node| !node.deleted)
}

fn live_ways(data: &DataSet) -> impl Iterator<Item = &Way> {
    data.ways.values().filter(|way| !way.deleted)
}

fn live_relations(data: &DataSet) -> impl Iterator<Item = &crate::model::Relation> {
    data.relations.values().filter(|relation| !relation.deleted)
}

/// `Relation.hasIncompleteMembers`: at least one member primitive is not in the
/// data set (not downloaded), so geometry/type checks on it would be guesses.
pub(crate) fn has_incomplete_members(data: &DataSet, relation: &crate::model::Relation) -> bool {
    relation.members.iter().any(|member| match member.kind.as_str() {
        "node" => data.node(member.id).is_none(),
        "way" => data.way(member.id).is_none(),
        "relation" => data.relations.get(&member.id).is_none(),
        _ => true,
    })
}

/// `AbstractPrimitive.getDiscardableKeys()` defaults, used when comparing
/// duplicates: a way or relation differing only in these keys is a duplicate.
const DISCARDABLE: &[&str] = &[
    "created_by",
    "current_id",
    "geobase:datasetName",
    "geobase:uuid",
    "KSJ2:ADS",
    "KSJ2:ARE",
    "KSJ2:AdminArea",
    "KSJ2:COP_label",
    "KSJ2:DFD",
    "KSJ2:INT",
    "KSJ2:INT_label",
    "KSJ2:LOC",
    "KSJ2:LPN",
    "KSJ2:OPC",
    "KSJ2:PubFacAdmin",
    "KSJ2:RAC",
    "KSJ2:RAC_label",
    "KSJ2:RIC",
    "KSJ2:RIN",
    "KSJ2:WSC",
    "KSJ2:coordinate",
    "KSJ2:curve_id",
    "KSJ2:curve_type",
    "KSJ2:filename",
    "KSJ2:lake_id",
    "KSJ2:lat",
    "KSJ2:long",
    "KSJ2:river_id",
    "LINZ:dataset",
    "LINZ:layer",
    "LINZ:source_version",
    "LINZ2OSM:dataset",
    "LINZ2OSM:layer",
    "linz2osm:objectid",
    "LINZ2OSM:source_version",
    "fid",
    "odbl",
    "odbl:note",
    "osmarender:nameDirection",
    "osmarender:renderName",
    "osmarender:renderRef",
    "osmarender:rendernames",
    "SK53_bulk:load",
    "sub_sea:type",
    "tiger:source",
    "tiger:separated",
    "tiger:tlid",
    "tiger:upload_uuid",
    "import_uuid",
    "gnis:import_uuid",
    "yh:LINE_NAME",
    "yh:LINE_NUM",
    "yh:STRUCTURE",
    "yh:TOTYUMONO",
    "yh:TYPE",
    "yh:WIDTH",
    "yh:WIDTH_RANK",
];

/// The tags that matter when comparing duplicates, sorted.
fn cleaned_tags(tags: &Tags) -> Vec<(String, String)> {
    let mut result: Vec<(String, String)> = tags
        .iter()
        .filter(|(key, _)| !DISCARDABLE.contains(key))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect();
    result.sort();
    result
}

// ----------------------------------------------------------------------
// Duplicated way nodes
// ----------------------------------------------------------------------

fn duplicated_way_nodes(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Duplicated way nodes";
    let mut errors = Vec::new();
    for way in live_ways(data) {
        if let Some(pair) = way.nodes.windows(2).find(|pair| pair[0] == pair[1]) {
            errors.push(
                ValidationError::new(
                    TEST,
                    "Duplicated way nodes",
                    None,
                    Severity::Error,
                    vec![Primitive::Way(way.id)],
                )
                .with_fix(Fix::RemoveWayNode {
                    way: way.id,
                    node: pair[1],
                }),
            );
        }
    }
    errors
}

// ----------------------------------------------------------------------
// Self-intersecting ways
// ----------------------------------------------------------------------

fn self_intersecting_ways(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Self-intersecting ways";
    let mut errors = Vec::new();
    for way in live_ways(data) {
        let last = way.nodes.len();
        if last < 2 {
            continue;
        }
        let first = way.nodes[0];
        let mut nodes: HashSet<i64> = HashSet::new();
        nodes.insert(first);
        let mut count_first = 0;
        let mut count_last = 0;
        for i in 1..last {
            let node = way.nodes[i];
            if nodes.contains(&node) {
                // A repeated first node (closed way) and a repeated last node
                // are fine once; anything else intersects itself.
                let mut ok = false;
                if node == first {
                    if count_first == 0 {
                        ok = true;
                    }
                    count_first += 1;
                } else if i + 1 == last {
                    if count_last == 0 {
                        ok = true;
                    }
                    count_last += 1;
                }
                if !ok || count_first + count_last > 1 {
                    errors.push(ValidationError::new(
                        TEST,
                        "Self-intersecting ways",
                        None,
                        Severity::Warning,
                        vec![Primitive::Way(way.id)],
                    ));
                    break;
                }
            } else {
                nodes.insert(node);
            }
        }
    }
    errors
}

// ----------------------------------------------------------------------
// Long segments
// ----------------------------------------------------------------------

/// `validator.maximum.segment.length` default, in metres.
const MAX_SEGMENT_LENGTH: f64 = 15_000.0;
/// `WGS84.a`, the semi-major axis used by `ILatLon.greatCircleDistance`.
const WGS84_A: f64 = 6_378_137.0;

fn long_segments(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Long segments";
    let mut errors = Vec::new();
    for way in live_ways(data) {
        let ignored = way.tags.contains_key("boundary")
            || way.tags.get("route") == Some("ferry")
            || way.tags.get("bay") == Some("fjord")
            || way.tags.get("natural") == Some("strait");
        if ignored {
            continue;
        }
        for pair in way.nodes.windows(2) {
            let (Some(first), Some(second)) = (data.node(pair[0]), data.node(pair[1])) else {
                continue;
            };
            let length = great_circle_distance(first.lat, first.lon, second.lat, second.lon);
            if length > MAX_SEGMENT_LENGTH {
                errors.push(ValidationError::new(
                    TEST,
                    "Long segments",
                    Some(format!(
                        "Very long segment of {} kilometers",
                        (length / 1000.0) as i64
                    )),
                    Severity::Warning,
                    vec![Primitive::Way(way.id)],
                ));
            }
        }
    }
    errors
}

/// `ILatLon.greatCircleDistance`: Haversine on `WGS84.a`.
fn great_circle_distance(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let sin_half_lat = ((lat2 - lat1).to_radians() / 2.0).sin();
    let sin_half_lon = ((lon2 - lon1).to_radians() / 2.0).sin();
    let d = 2.0
        * WGS84_A
        * (sin_half_lat * sin_half_lat
            + lat1.to_radians().cos() * lat2.to_radians().cos() * sin_half_lon * sin_half_lon)
            .sqrt()
            .asin();
    if d.is_nan() {
        std::f64::consts::PI * WGS84_A
    } else {
        d
    }
}

/// JOSM's `Geometry.isClockwise(List<? extends INode>)`: the sign of the
/// shoelace area over the node list, which must be closed. Uses raw lon/lat like
/// JOSM (not projected coordinates).
pub(crate) fn is_clockwise(data: &DataSet, nodes: &[i64]) -> bool {
    let count = nodes.len();
    if count < 3 || nodes.first() != nodes.last() {
        return false;
    }
    let mut area2 = 0.0;
    for index in 1..=count {
        let (Some(previous), Some(current)) =
            (data.node(nodes[index - 1]), data.node(nodes[index % count]))
        else {
            continue;
        };
        area2 += previous.lon * current.lat;
        area2 -= current.lon * previous.lat;
    }
    area2 < 0.0
}

// ----------------------------------------------------------------------
// Direction nodes
// ----------------------------------------------------------------------

const CLASSIFIED_HIGHWAYS: &[&str] = &[
    "motorway",
    "motorway_link",
    "trunk",
    "trunk_link",
    "primary",
    "primary_link",
    "secondary",
    "secondary_link",
    "tertiary",
    "tertiary_link",
    "unclassified",
    "residential",
    "living_street",
];

fn direction_nodes(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Direction nodes";
    const INVALID_USE: &str = "Invalid usage of direction on node";
    const DISPUTED_USE: &str = "Disputed usage of direction on node";
    let by_node = ways_by_node(data);
    let mut errors = Vec::new();
    for node in live_nodes(data) {
        if !is_tagged(&node.tags) {
            continue;
        }
        for (key, value) in node.tags.iter() {
            if (value == "forward" || value == "backward")
                && (key == "direction" || key.ends_with(":direction"))
            {
                let tag = format!("{key}=forward|backward");
                let mut ways: Vec<&Way> = Vec::new();
                let mut count = 0;
                let mut count_highways = 0;
                for way in by_node.get(&node.id).map_or(&[][..], Vec::as_slice) {
                    if way.deleted {
                        continue;
                    }
                    let suitable = way.tags.contains_key("highway")
                        || way.tags.contains_key("railway")
                        || way.tags.contains_key("waterway")
                        || way.tags.get("man_made") == Some("pipeline");
                    if suitable {
                        ways.push(way);
                        if way.tags.contains_key("highway") {
                            count_highways += 1;
                        }
                    }
                    count += 1;
                }
                // Ignore minor highways (footway, path, ...) next to a major one.
                if count_highways > 1
                    && (node.tags.contains_key("highway")
                        || node.tags.get("traffic_sign") == Some("city_limit"))
                {
                    let minor: Vec<i64> = ways
                        .iter()
                        .filter(|way| {
                            way.tags
                                .get("highway")
                                .is_none_or(|highway| !CLASSIFIED_HIGHWAYS.contains(&highway))
                        })
                        .map(|way| way.id)
                        .collect();
                    if minor.len() != count_highways {
                        ways.retain(|way| !minor.contains(&way.id));
                    }
                }
                // Every node here is new (negative id), so parent ways are needed.
                let needs_parent_ways = node.id <= 0;
                let mut message = None;
                let mut severity = Severity::Error;
                if ways.is_empty() && needs_parent_ways {
                    if count == 0 {
                        message = Some(format!(
                            "Unconnected node with {tag}. Use angle or cardinal direction"
                        ));
                    } else {
                        message = Some(format!(
                            "Node with {tag} should be connected to a linear way"
                        ));
                        severity = Severity::Warning;
                    }
                } else if ways.len() == 1 {
                    let way = ways[0];
                    if way.nodes.first() == Some(&node.id) || way.nodes.last() == Some(&node.id) {
                        message = Some(format!("Node with {tag} on end of way"));
                        severity = Severity::Other;
                    }
                } else if ways.len() > 1 {
                    message = Some(format!("Node with {tag} on a connection of multiple ways"));
                    severity = Severity::Other;
                }
                let Some(description) = message else {
                    continue;
                };
                let message = if severity == Severity::Other {
                    DISPUTED_USE
                } else {
                    INVALID_USE
                };
                let mut primitives = vec![Primitive::Node(node.id)];
                primitives.extend(ways.iter().map(|way| Primitive::Way(way.id)));
                errors.push(ValidationError::new(
                    TEST,
                    message,
                    Some(description),
                    severity,
                    primitives,
                ));
            }
        }
    }
    errors
}

// ----------------------------------------------------------------------
// Missing name:* translation
// ----------------------------------------------------------------------

const NAME_EXCLUSIONS: &[&str] = &[
    "name:botanical",
    "name:etymology:wikidata",
    "name:full",
    "name:genitive",
    "name:left",
    "name:prefix",
    "name:right",
    "name:source",
];

fn name_mismatch(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Missing name:* translation";
    let mut errors = Vec::new();
    let mut check = |primitive: Primitive, tags: &Tags| {
        if !is_tagged(tags) {
            return;
        }
        let names: HashSet<&str> = tags
            .iter()
            .filter(|(key, _)| key.starts_with("name:") && !NAME_EXCLUSIONS.contains(key))
            .map(|(_, value)| value)
            .collect();
        if names.is_empty() {
            return;
        }
        let mut push = |description: String| {
            errors.push(ValidationError::new(
                TEST,
                "Missing name:* translation",
                Some(description),
                Severity::Other,
                vec![primitive],
            ));
        };
        let Some(name) = tags.get("name") else {
            push("A name is missing, even though name:* exists.".to_owned());
            return;
        };
        if names.contains(name) {
            return;
        }
        let parts: Vec<&str> = name.split(" - ").collect();
        if parts.len() == 1 {
            push(format!(
                "Missing name:*={name}. Add tag with correct language key."
            ));
            return;
        }
        for part in parts {
            if !names.contains(part) {
                push(format!(
                    "Missing name:*={part}. Add tag with correct language key."
                ));
            }
        }
    };
    for node in live_nodes(data) {
        check(Primitive::Node(node.id), &node.tags);
    }
    for way in live_ways(data) {
        check(Primitive::Way(way.id), &way.tags);
    }
    for relation in live_relations(data) {
        check(Primitive::Relation(relation.id), &relation.tags);
    }
    errors
}

// ----------------------------------------------------------------------
// Opening hours
// ----------------------------------------------------------------------

/// `OpeningHourTest`: checks `opening_hours`, `collection_times` and
/// `service_times` (and the special `opening_hours:covid19` values) with the
/// hand-ported grammar in [`crate::opening_hours`].
fn opening_hours_syntax(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let mut check = |primitive: Primitive, tags: &Tags| {
        for key in ["opening_hours", "collection_times", "service_times"] {
            if let Some(value) = tags.get(key) {
                check_opening_hours_value(&mut errors, primitive, key, value);
            }
        }
        if let Some(value) = tags.get("opening_hours:covid19")
            && !matches!(value, "same" | "restricted" | "open" | "off")
        {
            check_opening_hours_value(&mut errors, primitive, "opening_hours:covid19", value);
        }
    };
    for node in live_nodes(data) {
        check(Primitive::Node(node.id), &node.tags);
    }
    for way in live_ways(data) {
        check(Primitive::Way(way.id), &way.tags);
    }
    for relation in live_relations(data) {
        check(Primitive::Relation(relation.id), &relation.tags);
    }
    errors
}

fn check_opening_hours_value(
    errors: &mut Vec<ValidationError>,
    primitive: Primitive,
    key: &str,
    value: &str,
) {
    const TEST: &str = "Opening hours syntax";
    if value.is_empty() {
        return;
    }
    let rules = match crate::opening_hours::parse(value) {
        Ok(rules) => rules,
        Err(error) => {
            errors.push(ValidationError::new(
                TEST,
                format!("{key}: {error}"),
                None,
                Severity::Warning,
                vec![primitive],
            ));
            return;
        }
    };
    let pretty = crate::opening_hours::rules_to_string(&rules);
    if pretty == value {
        return;
    }
    // Like JOSM: re-parse strictly to get a detailed message when the value
    // is not merely non-canonical.
    if let Err(error) = crate::opening_hours::parse_strict(value) {
        errors.push(ValidationError::new(
            TEST,
            format!("{key}: {error}"),
            None,
            Severity::Warning,
            vec![primitive],
        ));
        return;
    }
    let mut error = ValidationError::new(
        TEST,
        format!("{key} value can be prettified"),
        None,
        Severity::Other,
        vec![primitive],
    );
    error.fixes.push(Fix::SetTag {
        primitive,
        key: key.to_owned(),
        value: pretty,
    });
    errors.push(error);
}

// ----------------------------------------------------------------------
// Duplicated ways
// ----------------------------------------------------------------------

struct WayGroup {
    coords: Vec<(f64, f64)>,
    tags: Vec<(String, String)>,
    ways: Vec<i64>,
}

/// Duplicate-way groups in first-seen order, with a hash index so a way is only
/// compared against groups that share its coordinate/tag fingerprint.
#[derive(Default)]
struct WayGroups {
    groups: Vec<WayGroup>,
    by_hash: HashMap<u64, Vec<usize>>,
}

impl WayGroups {
    fn insert(&mut self, coords: &[(f64, f64)], tags: &[(String, String)], way: i64) {
        let hash = way_group_hash(coords, tags);
        if let Some(indices) = self.by_hash.get(&hash) {
            for &index in indices {
                let group = &mut self.groups[index];
                if group.coords == coords && group.tags == tags {
                    group.ways.push(way);
                    return;
                }
            }
        }
        let index = self.groups.len();
        self.groups.push(WayGroup {
            coords: coords.to_vec(),
            tags: tags.to_vec(),
            ways: vec![way],
        });
        self.by_hash.entry(hash).or_default().push(index);
    }
}

fn way_group_hash(coords: &[(f64, f64)], tags: &[(String, String)]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    coords.len().hash(&mut hasher);
    for (lat, lon) in coords {
        // `f64 ==` treats -0.0 and 0.0 as the same coordinate.
        let lat = if *lat == 0.0 { 0.0 } else { *lat };
        let lon = if *lon == 0.0 { 0.0 } else { *lon };
        lat.to_bits().hash(&mut hasher);
        lon.to_bits().hash(&mut hasher);
    }
    tags.hash(&mut hasher);
    hasher.finish()
}

fn duplicate_ways(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Duplicated ways";
    let mut by_tags = WayGroups::default();
    let mut by_coords = WayGroups::default();
    for way in live_ways(data) {
        let Some(coords) = ordered_coords(data, way) else {
            continue;
        };
        let coords = canonical_coords(coords, has_direction_keys(&way.tags));
        let tags = cleaned_tags(&way.tags);
        by_tags.insert(&coords, &tags, way.id);
        by_coords.insert(&coords, &[], way.id);
    }
    let mut errors = Vec::new();
    for group in &by_tags.groups {
        if group.ways.len() > 1 {
            let mut error = ValidationError::new(
                TEST,
                "Duplicated ways",
                None,
                Severity::Error,
                group.ways.iter().map(|id| Primitive::Way(*id)).collect(),
            );
            if let Some(fix) = delete_duplicate_ways(data, &group.ways) {
                error = error.with_fix(fix);
            }
            errors.push(error);
        }
    }
    for group in &by_coords.groups {
        if group.ways.len() <= 1 {
            continue;
        }
        // Report only when at least some tags differ; identical ones were an
        // error in the tag grouping above.
        let mut first: Option<Vec<(String, String)>> = None;
        let mut differs = false;
        for id in &group.ways {
            let tags = cleaned_tags(&data.way(*id).expect("grouped way").tags);
            match &first {
                None => first = Some(tags),
                Some(other) if other.as_slice() != tags.as_slice() => {
                    differs = true;
                    break;
                }
                Some(_) => {}
            }
        }
        if differs {
            let mut error = ValidationError::new(
                TEST,
                "Ways with same position",
                None,
                Severity::Warning,
                group.ways.iter().map(|id| Primitive::Way(*id)).collect(),
            );
            // Ways with exactly the same nodes are the same geometry. When
            // every tag of the removed way is already on the kept one, deleting
            // it loses nothing.
            let identical_nodes = group.ways.iter().all(|id| {
                data.way(*id).map(|way| &way.nodes)
                    == data.way(group.ways[0]).map(|way| &way.nodes)
            });
            if identical_nodes
                && let Some(fix) = delete_redundant_identical_ways(data, &group.ways)
            {
                error = error.with_fix(fix);
            }
            errors.push(error);
        }
    }
    errors
}

/// One way is kept (the one a relation uses, else the first) and the others
/// are deleted in one command. No fix when more than one is in a relation.
fn delete_duplicate_ways(data: &DataSet, ways: &[i64]) -> Option<Fix> {
    let referenced: Vec<i64> = ways
        .iter()
        .copied()
        .filter(|id| {
            live_relations(data).any(|relation| {
                relation
                    .members
                    .iter()
                    .any(|member| member.kind == "way" && member.id == *id)
            })
        })
        .collect();
    if referenced.len() > 1 {
        return None;
    }
    let keep = referenced.first().copied().unwrap_or(ways[0]);
    let extra: Vec<Primitive> = ways
        .iter()
        .filter(|id| **id != keep)
        .map(|id| Primitive::Way(*id))
        .collect();
    (!extra.is_empty()).then_some(Fix::DeleteAll(extra))
}

/// Ways sharing the same node list: keep one and delete the rest only when
/// every tag of each removed way already exists on the kept way. A relation
/// member is preferred as the kept way, otherwise the way with the most tags.
fn delete_redundant_identical_ways(data: &DataSet, ways: &[i64]) -> Option<Fix> {
    let referenced: Vec<i64> = ways
        .iter()
        .copied()
        .filter(|id| {
            live_relations(data).any(|relation| {
                relation
                    .members
                    .iter()
                    .any(|member| member.kind == "way" && member.id == *id)
            })
        })
        .collect();
    if referenced.len() > 1 {
        return None;
    }
    let keep = referenced.first().copied().unwrap_or_else(|| {
        ways.iter()
            .copied()
            .max_by_key(|id| data.way(*id).map(|way| way.tags.len()).unwrap_or(0))
            .unwrap_or(ways[0])
    });
    let keep_tags = &data.way(keep)?.tags;
    for id in ways.iter().filter(|id| **id != keep) {
        let tags = &data.way(*id)?.tags;
        if !tags
            .iter()
            .all(|(key, value)| keep_tags.get(key) == Some(value))
        {
            return None;
        }
    }
    let extra: Vec<Primitive> = ways
        .iter()
        .filter(|id| **id != keep)
        .map(|id| Primitive::Way(*id))
        .collect();
    (!extra.is_empty()).then_some(Fix::DeleteAll(extra))
}

/// `DuplicateWay.getOrderedNodes`: a closed way is rotated to start at its
/// lowest node id so the same ring compares equal from any starting node.
fn ordered_coords(data: &DataSet, way: &Way) -> Option<Vec<(f64, f64)>> {
    let coords: Vec<(f64, f64)> = way
        .nodes
        .iter()
        .map(|id| data.node(*id).map(|node| (node.lat, node.lon)))
        .collect::<Option<Vec<_>>>()?;
    if !way.is_closed() || way.nodes.len() < 2 {
        return Some(coords);
    }
    let mut lowest_index = 0;
    let mut lowest_id = i64::MAX;
    for (index, id) in way.nodes.iter().enumerate() {
        if *id < lowest_id {
            lowest_id = *id;
            lowest_index = index;
        }
    }
    let mut result = Vec::with_capacity(coords.len());
    result.extend_from_slice(&coords[lowest_index..coords.len().saturating_sub(1)]);
    result.extend_from_slice(&coords[..lowest_index]);
    result.push(coords[lowest_index]);
    Some(result)
}

/// Directionless ways are equivalent to their reverse, so compare the smaller.
fn canonical_coords(coords: Vec<(f64, f64)>, directional: bool) -> Vec<(f64, f64)> {
    if directional {
        return coords;
    }
    let mut reversed = coords.clone();
    reversed.reverse();
    if coords_less(&reversed, &coords) {
        reversed
    } else {
        coords
    }
}

fn coords_less(a: &[(f64, f64)], b: &[(f64, f64)]) -> bool {
    a.iter()
        .zip(b)
        .find_map(|(a, b)| {
            let cmp =
                a.0.partial_cmp(&b.0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            (cmp != std::cmp::Ordering::Equal).then_some(cmp == std::cmp::Ordering::Less)
        })
        .unwrap_or(a.len() < b.len())
}

/// `Way.hasDirectionKeys()` for the default direction-key search pattern.
fn has_direction_keys(tags: &Tags) -> bool {
    let oneway = tags.get("oneway");
    let oneway_false = oneway == Some("no");
    if oneway.is_some_and(|value| !["no", "false", "0"].contains(&value)) {
        return true;
    }
    if tags.get("waterway").is_some_and(|value| {
        ["stream", "river", "ditch", "drain", "tidal_channel"].contains(&value)
    }) {
        return true;
    }
    if tags
        .get("piste:type")
        .is_some_and(|value| ["downhill", "sled"].contains(&value))
        && tags.get("area") != Some("yes")
    {
        return true;
    }
    if tags.get("man_made") == Some("piste:halfpipe") && tags.get("area") != Some("yes") {
        return true;
    }
    if tags.get("junction") == Some("circular") && tags.get("oneway") != Some("no") {
        return true;
    }
    if tags.get("junction") == Some("roundabout") {
        return true;
    }
    if tags
        .get("highway")
        .is_some_and(|value| ["motorway", "motorway_link"].contains(&value))
        && !oneway_false
        && tags.get("oneway") != Some("reversible")
    {
        return true;
    }
    if tags.get("aerialway").is_some_and(|value| {
        [
            "chair_lift",
            "rope_tow",
            "magic_carpet",
            "zip_line",
            "drag_lift",
            "t-bar",
            "j-bar",
            "platter",
        ]
        .contains(&value)
    }) && !oneway_false
    {
        return true;
    }
    false
}

// ----------------------------------------------------------------------
// Duplicated relations
// ----------------------------------------------------------------------

type RelationMemberKey = (String, i64, String);

fn type_rank(kind: &str) -> u8 {
    match kind {
        "node" => 0,
        "way" => 1,
        _ => 2,
    }
}

fn sorted_member_keys(relation: &crate::model::Relation) -> Vec<RelationMemberKey> {
    let mut members: Vec<RelationMemberKey> = relation
        .members
        .iter()
        .map(|member| (member.kind.clone(), member.id, member.role.clone()))
        .collect();
    members.sort_by(|a, b| {
        type_rank(&a.0)
            .cmp(&type_rank(&b.0))
            .then(a.1.cmp(&b.1))
            .then(a.2.cmp(&b.2))
    });
    members
}

fn ignored_relation_type(relation: &crate::model::Relation) -> bool {
    matches!(
        relation.tags.get("type"),
        Some("tmc") | Some("TMC") | Some("destination_sign")
    )
}

fn duplicate_relations(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Duplicated relations";
    let mut groups: Vec<(Vec<RelationMemberKey>, Vec<i64>)> = Vec::new();
    for relation in live_relations(data) {
        if relation.members.is_empty() {
            continue;
        }
        let key = sorted_member_keys(relation);
        if let Some((_, ids)) = groups.iter_mut().find(|(group_key, _)| *group_key == key) {
            ids.push(relation.id);
        } else {
            groups.push((key, vec![relation.id]));
        }
    }
    let mut errors = Vec::new();
    for (_, ids) in groups {
        if ids.len() < 2 {
            continue;
        }
        // Relations with identical cleaned tags.
        type TaggedRelationIds = (Vec<(String, String)>, Vec<i64>);
        let mut by_tags: Vec<TaggedRelationIds> = Vec::new();
        for id in &ids {
            let tags = cleaned_tags(&data.relation(*id).expect("grouped relation").tags);
            if let Some((_, list)) = by_tags.iter_mut().find(|(key, _)| *key == tags) {
                list.push(*id);
            } else {
                by_tags.push((tags, vec![*id]));
            }
        }
        for (_, duplicated) in &by_tags {
            if duplicated.len() > 1 {
                push_relation_error(
                    data,
                    &mut errors,
                    "Duplicated relations",
                    Severity::Error,
                    duplicated,
                    true,
                );
            }
        }
        // Relations with the same member order.
        let mut by_order: Vec<(Vec<RelationMemberKey>, Vec<i64>)> = Vec::new();
        for id in &ids {
            let key = data
                .relation(*id)
                .expect("grouped relation")
                .members
                .iter()
                .map(|member| (member.kind.clone(), member.id, member.role.clone()))
                .collect();
            if let Some((_, list)) = by_order.iter_mut().find(|(group_key, _)| *group_key == key) {
                list.push(*id);
            } else {
                by_order.push((key, vec![*id]));
            }
        }
        for (_, duplicated) in &by_order {
            if duplicated.len() > 1 {
                push_relation_error(
                    data,
                    &mut errors,
                    "Identical members",
                    Severity::Other,
                    duplicated,
                    false,
                );
            }
        }
        let primitives: Vec<i64> = ids
            .iter()
            .copied()
            .filter(|id| !ignored_relation_type(data.relation(*id).expect("grouped relation")))
            .collect();
        if primitives.len() > 1
            && !errors.iter().any(|error| {
                primitives
                    .iter()
                    .all(|id| error.primitives.contains(&Primitive::Relation(*id)))
            })
        {
            errors.push(ValidationError::new(
                TEST,
                "Relations with same members",
                None,
                Severity::Other,
                primitives
                    .iter()
                    .map(|id| Primitive::Relation(*id))
                    .collect(),
            ));
        }
    }
    errors
}

fn push_relation_error(
    data: &DataSet,
    errors: &mut Vec<ValidationError>,
    message: &str,
    severity: Severity,
    relations: &[i64],
    fixable: bool,
) {
    const TEST: &str = "Duplicated relations";
    let mut error = ValidationError::new(
        TEST,
        message,
        None,
        severity,
        relations
            .iter()
            .map(|id| Primitive::Relation(*id))
            .collect(),
    );
    if fixable && let Some(fix) = delete_duplicate_relations(data, relations) {
        error = error.with_fix(fix);
    }
    errors.push(error);
}

/// One relation is kept (the one another relation uses, else the first) and
/// the rest are deleted in one command.
fn delete_duplicate_relations(data: &DataSet, relations: &[i64]) -> Option<Fix> {
    let referenced: Vec<i64> = relations
        .iter()
        .copied()
        .filter(|id| {
            live_relations(data).any(|relation| {
                relation
                    .members
                    .iter()
                    .any(|member| member.kind == "relation" && member.id == *id)
            })
        })
        .collect();
    if referenced.len() > 1 {
        return None;
    }
    let keep = referenced.first().copied().unwrap_or(relations[0]);
    let extra: Vec<Primitive> = relations
        .iter()
        .filter(|id| **id != keep)
        .map(|id| Primitive::Relation(*id))
        .collect();
    (!extra.is_empty()).then_some(Fix::DeleteAll(extra))
}

// ----------------------------------------------------------------------
// Unconnected ways
// ----------------------------------------------------------------------

/// A Web Mercator (EPSG:3857) projection in metres, the frame JOSM measures
/// distances and angles in.
fn project_web_mercator(lat: f64, lon: f64) -> (f64, f64) {
    const RADIUS: f64 = 6_378_137.0;
    let x = lon.to_radians() * RADIUS;
    let y = (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0)
        .tan()
        .ln()
        * RADIUS;
    (x, y)
}

const UNCONNECTED_MINDIST: f64 = 10.0;
const DETOUR_FACTOR: f64 = 4.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnconnectedClass {
    Highway,
    Railway,
    Waterway,
    NaturalOrLanduse,
    Power,
}

const UNCONNECTED_CLASSES: &[UnconnectedClass] = &[
    UnconnectedClass::Highway,
    UnconnectedClass::Railway,
    UnconnectedClass::Waterway,
    UnconnectedClass::NaturalOrLanduse,
    UnconnectedClass::Power,
];

impl UnconnectedClass {
    fn test_name(self) -> &'static str {
        match self {
            Self::Highway => "Unconnected highways",
            Self::Railway => "Unconnected railways",
            Self::Waterway => "Unconnected waterways",
            Self::NaturalOrLanduse => "Unconnected natural lands and landuses",
            Self::Power => "Unconnected power ways",
        }
    }

    fn message(self) -> &'static str {
        if self == Self::Highway {
            "Way end node near other highway"
        } else {
            "Way end node near other way"
        }
    }

    fn is_highway(self) -> bool {
        self == Self::Highway
    }

    fn candidate(self, tags: &Tags) -> bool {
        match self {
            Self::Highway => tags.contains_key("highway"),
            Self::Railway => {
                if tags.get("railway") == Some("construction") && tags.contains_key("construction")
                {
                    !matches!(
                        tags.get("construction"),
                        Some("platform")
                            | Some("platform_edge")
                            | Some("service_station")
                            | Some("station")
                    )
                } else {
                    tags.get("railway").is_some_and(|value| {
                        ![
                            "proposed",
                            "planned",
                            "abandoned",
                            "razed",
                            "disused",
                            "no",
                            "platform",
                            "platform_edge",
                            "service_station",
                            "station",
                        ]
                        .contains(&value)
                    })
                }
            }
            Self::Waterway => tags
                .get("waterway")
                .is_some_and(|value| !["dam", "lock_gate", "weir"].contains(&value)),
            Self::NaturalOrLanduse => {
                tags.contains_key("landuse")
                    || tags.get("natural").is_some_and(|value| {
                        !["arete", "cliff", "ridge", "tree_row"].contains(&value)
                    })
            }
            Self::Power => tags
                .get("power")
                .is_some_and(|value| ["line", "minor_line", "cable"].contains(&value)),
        }
    }

    fn ignore_end_node(
        self,
        data: &DataSet,
        node: &crate::model::Node,
        by_node: &HashMap<i64, Vec<&Way>>,
    ) -> bool {
        match self {
            Self::Highway => highway_ignore(node, by_node),
            Self::Railway => {
                if node.tags.get("railway") == Some("buffer_stop")
                    || osm_boolean(node.tags.get("noexit").unwrap_or("")) == Some(true)
                {
                    return true;
                }
                if let Some(parent) = wanted_parent_way(node.id, Self::Railway, by_node) {
                    let next = if parent.nodes.first() == Some(&node.id) {
                        parent.nodes.get(1)
                    } else if parent.nodes.last() == Some(&node.id) {
                        parent.nodes.get(parent.nodes.len().saturating_sub(2))
                    } else {
                        None
                    };
                    if let Some(next) = next.and_then(|id| data.node(*id)) {
                        return next.tags.get("railway") == Some("buffer_stop");
                    }
                }
                false
            }
            Self::Power => {
                node.tags.get("power") == Some("terminal")
                    || node.tags.get("location:transition") == Some("yes")
                    || matches!(
                        node.tags.get("line_management"),
                        Some("transition") | Some("termination")
                    )
            }
            Self::Waterway | Self::NaturalOrLanduse => false,
        }
    }
}

fn unconnected_ways(data: &DataSet) -> Vec<ValidationError> {
    let by_node = ways_by_node(data);
    let mut errors = Vec::new();
    for class in UNCONNECTED_CLASSES {
        errors.extend(unconnected_class(data, *class, &by_node));
    }
    errors
}

/// A grid of the candidate segments, so a node within `mindist` of a segment
/// only tests that segment instead of every segment of every way. A segment is
/// added to the cells its bounding box covers once expanded by `mindist`; the
/// cell of any point close enough to the segment therefore holds it.
struct SegmentBuckets {
    cell: f64,
    cells: HashMap<(i64, i64), Vec<u32>>,
}

impl SegmentBuckets {
    fn new(cell: f64) -> Self {
        Self {
            cell: cell.max(1e-9),
            cells: HashMap::new(),
        }
    }

    fn key(&self, x: f64, y: f64) -> (i64, i64) {
        ((x / self.cell).floor() as i64, (y / self.cell).floor() as i64)
    }

    fn insert(&mut self, a: (f64, f64), b: (f64, f64), margin: f64, id: u32) {
        let min = self.key(a.0.min(b.0) - margin, a.1.min(b.1) - margin);
        let max = self.key(a.0.max(b.0) + margin, a.1.max(b.1) + margin);
        for row in min.1..=max.1 {
            for col in min.0..=max.0 {
                self.cells.entry((col, row)).or_default().push(id);
            }
        }
    }

    fn query(&self, point: (f64, f64), out: &mut Vec<u32>) {
        out.clear();
        if let Some(list) = self.cells.get(&self.key(point.0, point.1)) {
            out.extend_from_slice(list);
        }
    }
}

fn unconnected_class(
    data: &DataSet,
    class: UnconnectedClass,
    by_node: &HashMap<i64, Vec<&Way>>,
) -> Vec<ValidationError> {
    let mindist = if class == UnconnectedClass::Railway {
        1.0
    } else {
        UNCONNECTED_MINDIST
    };
    let wanted: Vec<&Way> = live_ways(data)
        .filter(|way| {
            class.candidate(&way.tags)
                && real_nodes(way) > 1
                && !osm_boolean(way.tags.get("disused").unwrap_or("")).unwrap_or(false)
        })
        .collect();

    // `UnconnectedWays.addNode`: a node is only tested when it is the end of
    // exactly one wanted way. End nodes that are also interior nodes of another
    // way, or the end of several ways, are collected in `othernodes` and
    // skipped. (JOSM interleaves the two sets in storage order; the LI extract
    // has no order-sensitive survivor.)
    let mut middlenodes: HashSet<i64> = HashSet::new();
    let mut end_count: HashMap<i64, usize> = HashMap::new();
    for way in &wanted {
        for node in way.nodes.get(1..way.nodes.len().saturating_sub(1)).unwrap_or(&[]) {
            middlenodes.insert(*node);
        }
        for id in [way.nodes.first(), way.nodes.last()].into_iter().flatten() {
            *end_count.entry(*id).or_default() += 1;
        }
    }
    let mut endnodes: Vec<i64> = end_count
        .into_iter()
        .filter(|(id, count)| *count == 1 && !middlenodes.contains(id))
        .map(|(id, _)| id)
        .collect();
    endnodes.sort_unstable();
    endnodes.retain(|id| {
        data.node(*id).is_some_and(|node| {
            !class.ignore_end_node(data, node, by_node)
                && data
                    .bounds
                    .is_none_or(|bounds| bounds.contains(node.lon, node.lat))
        })
    });

    // Project every candidate segment once and bucket it; `entries` keeps the
    // (way, segment) order, so candidate ids sort back into the same order the
    // exhaustive scan used. The margin is in Web Mercator units: at the
    // latitudes of an extract, ground metres are stretched by 1/cos(lat), so use
    // a conservative factor instead of the exact per-node scale.
    let grid_margin = mindist * 1.6;
    let mut buckets = SegmentBuckets::new(grid_margin * 2.0);
    // (way index, segment index, first lat/lon, second lat/lon): the candidate
    // scan needs both endpoints of every nearby segment, and re-looking them up
    // in the node map for every end node was repeated work.
    let mut entries: Vec<(usize, usize, (f64, f64), (f64, f64))> = Vec::new();
    for (way_index, way) in wanted.iter().enumerate() {
        for index in 0..way.nodes.len().saturating_sub(1) {
            let (Some(a), Some(b)) = (
                data.node(way.nodes[index]),
                data.node(way.nodes[index + 1]),
            ) else {
                continue;
            };
            let (a_ll, b_ll) = ((a.lat, a.lon), (b.lat, b.lon));
            buckets.insert(
                project_web_mercator(a_ll.0, a_ll.1),
                project_web_mercator(b_ll.0, b_ll.1),
                grid_margin,
                entries.len() as u32,
            );
            entries.push((way_index, index, a_ll, b_ll));
        }
    }

    let obstacles = class.is_highway().then(|| ObstacleGrid::build(data));

    let mut found: Vec<(i64, i64)> = Vec::new();
    let mut candidates = Vec::new();
    let mut visited = Vec::new();
    for node_id in &endnodes {
        let Some(node) = data.node(*node_id) else {
            continue;
        };
        let point = project_web_mercator(node.lat, node.lon);
        buckets.query(point, &mut candidates);
        // `addIfNewOrCloser`: keep the closest segment for this end node.
        let mut best: Option<(f64, usize, usize)> = None;
        for &seg in &candidates {
            let (way_index, index, a_ll, b_ll) = entries[seg as usize];
            let way = wanted[way_index];
            if class.is_highway() && way.tags.get("highway") == Some("platform") {
                continue;
            }
            if way.nodes.contains(node_id) {
                continue;
            }
            if !class.is_highway() && has_area_tags(&way.tags) {
                continue;
            }
            // `MyWaySegment.nearbyNodes` searches a lat/lon BBox grown by the
            // metre threshold converted with the equatorial circumference, not
            // by the local longitude scale. A node inside the metric radius but
            // outside that degree box is never a candidate in JOSM.
            let fudge = mindist * 360.0 / (WGS84_A * 2.0 * std::f64::consts::PI);
            if node.lat < a_ll.0.min(b_ll.0) - fudge
                || node.lat > a_ll.0.max(b_ll.0) + fudge
                || node.lon < a_ll.1.min(b_ll.1) - fudge
                || node.lon > a_ll.1.max(b_ll.1) + fudge
            {
                continue;
            }
            // JOSM measures great-circle metres; the segment grid is in Web
            // Mercator units, so unproject the closest point before measuring.
            let distance = segment_ground_distance(
                node,
                project_web_mercator(a_ll.0, a_ll.1),
                project_web_mercator(b_ll.0, b_ll.1),
            );
            if distance >= mindist {
                continue;
            }
            let Some(parent) = wanted_parent_way(*node_id, class, by_node) else {
                continue;
            };
            if class.is_highway() {
                if parent.tags.get("highway") == Some("platform")
                    || get_layer(&parent.tags) != get_layer(&way.tags)
                {
                    continue;
                }
            } else if class == UnconnectedClass::Power && way.tags.contains_key("power") {
                let bad = ["voltage", "frequency"].iter().any(|key| {
                    matches!(
                        (way.tags.get(key), parent.tags.get(key)),
                        (Some(v1), Some(v2)) if v1 != v2
                    )
                });
                if bad {
                    continue;
                }
            }
            if connected(data, by_node, class, way, index, *node_id, mindist, &mut visited) {
                continue;
            }
            if class.is_highway()
                && obstacles.as_ref().is_some_and(|grid| {
                    grid.obstacle_between(data, *node_id, way, index, by_node)
                })
            {
                continue;
            }
            // JOSM `addIfNewOrCloser` keeps the later segment on an exact tie.
            // JOSM `addIfNewOrCloser` keeps the later segment on an exact tie.
            if best.is_none_or(|(old, _, _)| distance <= old) {
                best = Some((distance, way_index, index));
            }
        }
        if let Some((_, way_index, _)) = best {
            found.push((*node_id, wanted[way_index].id));
        }
    }
    found
        .into_iter()
        .map(|(node, way)| {
            ValidationError::new(
                class.test_name(),
                class.message(),
                None,
                Severity::Warning,
                vec![Primitive::Node(node), Primitive::Way(way)],
            )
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

fn highway_ignore(node: &crate::model::Node, by_node: &HashMap<i64, Vec<&Way>>) -> bool {
    if matches!(
        node.tags.get("highway"),
        Some("turning_circle") | Some("bus_stop") | Some("elevator")
    ) || matches!(
        node.tags.get("amenity"),
        Some("parking_entrance") | Some("ferry_terminal")
    ) || osm_boolean(node.tags.get("noexit").unwrap_or("")) == Some(true)
        || node.tags.contains_key("entrance")
        || node.tags.contains_key("barrier")
    {
        return true;
    }
    by_node.get(&node.id).is_some_and(|ways| {
        ways.iter().filter(|way| !way.deleted).any(|way| {
            is_building(&way.tags)
                || matches!(
                    way.tags.get("railway"),
                    Some("platform") | Some("platform_edge")
                )
        })
    })
}

fn is_building(tags: &Tags) -> bool {
    tags.get("building")
        .is_some_and(|value| value != "no" && value != "entrance")
}

fn has_area_tags(tags: &Tags) -> bool {
    tags.contains_key("building")
        || tags.contains_key("landuse")
        || tags.contains_key("amenity")
        || tags.contains_key("shop")
        || tags.contains_key("building:part")
        || tags.contains_key("boundary")
        || tags.contains_key("historic")
        || tags.contains_key("place")
        || tags.contains_key("area:highway")
        || tags.get("area") == Some("yes")
        || tags.get("waterway") == Some("riverbank")
        || matches!(
            tags.get("highway"),
            Some("rest_area") | Some("services") | Some("platform")
        )
        || tags.get("railway") == Some("platform")
        || tags
            .get("leisure")
            .is_some_and(|value| !["picnic_table", "slipway", "firepit"].contains(&value))
        || matches!(
            tags.get("natural"),
            Some("water")
                | Some("wood")
                | Some("scrub")
                | Some("wetland")
                | Some("grassland")
                | Some("heath")
                | Some("rock")
                | Some("bare_rock")
                | Some("sand")
                | Some("beach")
                | Some("scree")
                | Some("bay")
                | Some("glacier")
                | Some("shingle")
                | Some("fell")
                | Some("reef")
                | Some("stone")
                | Some("mud")
                | Some("landslide")
                | Some("sinkhole")
                | Some("crevasse")
                | Some("desert")
        )
        || tags.get("aeroway") == Some("aerodrome")
}

fn wanted_parent_way<'a>(
    node: i64,
    class: UnconnectedClass,
    by_node: &'a HashMap<i64, Vec<&'a Way>>,
) -> Option<&'a Way> {
    by_node
        .get(&node)?
        .iter()
        .copied()
        .find(|way| !way.deleted && class.candidate(&way.tags))
}

fn get_layer(tags: &Tags) -> Option<&str> {
    tags.get("layer").filter(|layer| *layer != "0")
}


/// Inverse of [`project_web_mercator`].
fn unproject_web_mercator(x: f64, y: f64) -> (f64, f64) {
    const RADIUS: f64 = 6_378_137.0;
    let lon = (x / RADIUS).to_degrees();
    let lat = (2.0 * (y / RADIUS).exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees();
    (lat, lon)
}

/// `MyWaySegment.getDist`: great-circle distance from the node to the closest
/// point of the projected segment (`greatCircleDistance` on the lat/lon the
/// projection returns).
fn segment_ground_distance(node: &crate::model::Node, a: (f64, f64), b: (f64, f64)) -> f64 {
    let point = project_web_mercator(node.lat, node.lon);
    let closest = closest_point_on_segment(point, a, b);
    let (lat, lon) = unproject_web_mercator(closest.0, closest.1);
    great_circle_distance(node.lat, node.lon, lat, lon)
}

fn connected(
    data: &DataSet,
    by_node: &HashMap<i64, Vec<&Way>>,
    class: UnconnectedClass,
    way: &Way,
    index: usize,
    start: i64,
    mindist: f64,
    visited: &mut Vec<i64>,
) -> bool {
    let (Some(first), Some(second)) = (way.nodes.get(index), way.nodes.get(index + 1)) else {
        return false;
    };
    let (Some(a), Some(b)) = (data.node(*first), data.node(*second)) else {
        return false;
    };
    visited.clear();
    visited.push(start);
    connected_rec(
        data,
        by_node,
        class,
        *first,
        *second,
        &(
            project_web_mercator(a.lat, a.lon),
            project_web_mercator(b.lat, b.lon),
        ),
        start,
        way,
        visited,
        0.0,
        mindist,
    )
}

/// `MyWaySegment.isConnectedTo`: walk along ways of the same test class for at
/// most a detour of `4 * mindist` metres and report whether the end node can
/// reach an endpoint of the segment that way. The final hop from the reached
/// endpoint back to the closest point on the segment counts toward the detour.
#[allow(clippy::too_many_arguments)]
fn connected_rec<'a>(
    data: &'a DataSet,
    by_node: &HashMap<i64, Vec<&'a Way>>,
    class: UnconnectedClass,
    target1: i64,
    target2: i64,
    segment: &((f64, f64), (f64, f64)),
    node: i64,
    parent_way: &'a Way,
    visited: &mut Vec<i64>,
    length: f64,
    mindist: f64,
) -> bool {
    let max_len = DETOUR_FACTOR * mindist;
    if length > max_len {
        return false;
    }
    if node == target1 || node == target2 {
        let Some(start) = visited.first().and_then(|id| data.node(*id)) else {
            return false;
        };
        let start_point = project_web_mercator(start.lat, start.lon);
        let closest = closest_point_on_segment(start_point, segment.0, segment.1);
        let (closest_lat, closest_lon) = unproject_web_mercator(closest.0, closest.1);
        let direct = great_circle_distance(start.lat, start.lon, closest_lat, closest_lon);
        let Some(reached) = data.node(node) else {
            return false;
        };
        let back = great_circle_distance(reached.lat, reached.lon, closest_lat, closest_lon);
        if length + back > max_len {
            return false;
        }
        if direct <= 0.1 {
            return false;
        }
        return direct > 0.5 || (visited.len() == 2 && direct * 1.5 > length + back);
    }
    let Some(current) = data.node(node) else {
        return false;
    };
    let Some(ways) = by_node.get(&node) else {
        return false;
    };
    // JOSM's `wantedParents`: candidate ways in referrer order, with the way
    // we arrived through moved to the end. If the parent is not among them
    // (the initial call passes the nearby segment's way) JOSM appends it.
    let mut wanted: Vec<&Way> = ways
        .iter()
        .copied()
        .filter(|way| !way.deleted && class.candidate(&way.tags))
        .collect();

    if wanted.len() > 1 {
        let index = wanted.iter().position(|way| way.id == parent_way.id);
        if index != Some(wanted.len() - 1) {
            if let Some(index) = index {
                let parent = wanted.remove(index);
                wanted.push(parent);
            } else {
                // JOSM appends the way it arrived through even when that way
                // does not contain this node (indexOf == -1).
                wanted.push(parent_way);
            }
        }
    }
    for way in wanted {
        let position = way.nodes.iter().position(|id| *id == node);
        let mut next_indices = Vec::with_capacity(2);
        match position {
            Some(position) => {
                if position > 0 {
                    next_indices.push(position - 1);
                }
                if position + 1 < way.nodes.len() {
                    next_indices.push(position + 1);
                }
            }
            // `indexOf` is -1: JOSM still adds `getNode(0)`.
            None => {
                if !way.nodes.is_empty() {
                    next_indices.push(0);
                }
            }
        }
        for next_index in next_indices {
            let next = way.nodes[next_index];
            if visited.contains(&next) {
                continue;
            }
            let Some(next_node) = data.node(next) else {
                continue;
            };
            let step = great_circle_distance(current.lat, current.lon, next_node.lat, next_node.lon);
            visited.push(next);
            if connected_rec(
                data,
                by_node,
                class,
                target1,
                target2,
                segment,
                next,
                way,
                visited,
                length + step,
                mindist,
            ) {
                return true;
            }
        }
    }
    false
}

/// Spatial index of ways that can hide an unconnected end node from the way it
/// is close to: barriers, waterways, buildings and embankments/dykes.
struct ObstacleGrid {
    cell: f64,
    cells: HashMap<(i64, i64), Vec<u32>>,
    segments: Vec<(i64, (f64, f64), (f64, f64))>,
}

impl ObstacleGrid {
    fn build(data: &DataSet) -> Self {
        let mut grid = Self {
            cell: 100.0,
            cells: HashMap::new(),
            segments: Vec::new(),
        };
        for way in live_ways(data) {
            if real_nodes(way) < 2 || !is_obstacle(&way.tags) {
                continue;
            }
            for pair in way.nodes.windows(2) {
                let (Some(a), Some(b)) = (data.node(pair[0]), data.node(pair[1])) else {
                    continue;
                };
                let a = project_web_mercator(a.lat, a.lon);
                let b = project_web_mercator(b.lat, b.lon);
                let index = grid.segments.len() as u32;
                let min = grid.cell_of(a.0.min(b.0), a.1.min(b.1));
                let max = grid.cell_of(a.0.max(b.0), a.1.max(b.1));
                for row in min.1..=max.1 {
                    for col in min.0..=max.0 {
                        grid.cells.entry((col, row)).or_default().push(index);
                    }
                }
                grid.segments.push((way.id, a, b));
            }
        }
        grid
    }
    fn cell_of(&self, x: f64, y: f64) -> (i64, i64) {
        ((x / self.cell).floor() as i64, (y / self.cell).floor() as i64)
    }

    fn obstacle_between(
        &self,
        data: &DataSet,
        node_id: i64,
        way: &Way,
        index: usize,
        by_node: &HashMap<i64, Vec<&Way>>,
    ) -> bool {
        let Some(node) = data.node(node_id) else {
            return false;
        };
        let (Some(a), Some(b)) = (data.node(way.nodes[index]), data.node(way.nodes[index + 1]))
        else {
            return false;
        };
        let p = project_web_mercator(node.lat, node.lon);
        let a = project_web_mercator(a.lat, a.lon);
        let b = project_web_mercator(b.lat, b.lon);
        let closest = closest_point_on_segment(p, a, b);
        let min = self.cell_of(p.0.min(closest.0), p.1.min(closest.1));
        let max = self.cell_of(p.0.max(closest.0), p.1.max(closest.1));
        let mut candidates: Vec<u32> = Vec::new();
        for row in min.1..=max.1 {
            for col in min.0..=max.0 {
                if let Some(list) = self.cells.get(&(col, row)) {
                    candidates.extend_from_slice(list);
                }
            }
        }
        candidates.sort_unstable();
        candidates.dedup();
        let parents = by_node.get(&node_id);
        for candidate in candidates {
            let (way_id, sa, sb) = self.segments[candidate as usize];
            if way_id == way.id {
                continue;
            }
            if parents.is_some_and(|ways| ways.iter().any(|parent| parent.id == way_id)) {
                continue;
            }
            if segments_intersect(p, closest, sa, sb) {
                return true;
            }
        }
        false
    }
}

fn closest_point_on_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length_sq = dx * dx + dy * dy;
    let t = if length_sq == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length_sq).clamp(0.0, 1.0)
    };
    (a.0 + t * dx, a.1 + t * dy)
}

/// `Geometry.getSegmentSegmentIntersection` for two segments, endpoint-touching
/// included.
fn segments_intersect(p1: (f64, f64), p2: (f64, f64), p3: (f64, f64), p4: (f64, f64)) -> bool {
    fn cross(o: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    }
    fn on_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> bool {
        p.0 >= a.0.min(b.0)
            && p.0 <= a.0.max(b.0)
            && p.1 >= a.1.min(b.1)
            && p.1 <= a.1.max(b.1)
    }
    let d1 = cross(p3, p4, p1);
    let d2 = cross(p3, p4, p2);
    let d3 = cross(p1, p2, p3);
    let d4 = cross(p1, p2, p4);
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return true;
    }
    (d1 == 0.0 && on_segment(p1, p3, p4))
        || (d2 == 0.0 && on_segment(p2, p3, p4))
        || (d3 == 0.0 && on_segment(p3, p1, p2))
        || (d4 == 0.0 && on_segment(p4, p1, p2))
}

fn is_obstacle(tags: &Tags) -> bool {
    tags.contains_key("barrier")
        || tags.contains_key("waterway")
        || is_building(tags)
        || matches!(tags.get("man_made"), Some("embankment") | Some("dyke"))
}

// ----------------------------------------------------------------------
// Sharp angles
// ----------------------------------------------------------------------

const SHARP_MAX_ANGLE: f64 = 45.0;
const SHARP_MAX_LENGTH: f64 = 10.0;

const SHARP_IGNORE_HIGHWAYS: &[&str] = &["platform", "rest_area", "services", "via_ferrata"];
const SHARP_IGNORE_RAILWAY: &[&str] = &[
    "crossing_box",
    "loading_ramp",
    "platform",
    "roundhouse",
    "signal_box",
    "station",
    "traverser",
    "wash",
    "workshop",
];

fn sharp_angles(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    for way in live_ways(data) {
        if should_test_angle(&way.tags) {
            check_way_angles(data, way, &mut errors);
        }
    }
    errors
}

fn should_test_angle(tags: &Tags) -> bool {
    if tags.get("area") == Some("yes") {
        return false;
    }
    (tags.contains_key("highway")
        && !tags.contains_key("via_ferrata_scale")
        && !tags
            .get("highway")
            .is_some_and(|value| SHARP_IGNORE_HIGHWAYS.contains(&value)))
        || (tags.contains_key("railway")
            && !tags
                .get("railway")
                .is_some_and(|value| SHARP_IGNORE_RAILWAY.contains(&value)))
}

fn check_way_angles(data: &DataSet, way: &Way, errors: &mut Vec<ValidationError>) {
    let mut node2: Option<i64> = None;
    let mut node3: Option<i64> = None;
    let mut i: i32 = -2;
    for &node in &way.nodes {
        check_angle(data, way, node2, node3, Some(node), i, false, errors);
        node2 = node3;
        node3 = Some(node);
        i += 1;
    }
    if way.is_closed() && way.nodes.len() > 2 {
        check_angle(
            data,
            way,
            node2,
            node3,
            way.nodes.get(1).copied(),
            i,
            true,
            errors,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn check_angle(
    data: &DataSet,
    way: &Way,
    node1: Option<i64>,
    node2: Option<i64>,
    node3: Option<i64>,
    i: i32,
    last: bool,
    errors: &mut Vec<ValidationError>,
) {
    let (Some(node1), Some(node2), Some(node3)) = (node1, node2, node3) else {
        return;
    };
    let (Some(p1), Some(p2), Some(p3)) = (
        east_north(data, node1),
        east_north(data, node2),
        east_north(data, node3),
    ) else {
        return;
    };
    let angle = corner_angle(p1, p2, p3).abs().to_degrees();
    if angle >= SHARP_MAX_ANGLE {
        return;
    }
    let ws1 = i;
    let ws2 = if last { 0 } else { i + 1 };
    let (Some(&a1), Some(&a2), Some(&b1), Some(&b2)) = (
        way.nodes.get(ws1 as usize),
        way.nodes.get(ws1 as usize + 1),
        way.nodes.get(ws2 as usize),
        way.nodes.get(ws2 as usize + 1),
    ) else {
        return;
    };
    let (Some(d1), Some(d2)) = (segment_length(data, a1, a2), segment_length(data, b1, b2)) else {
        return;
    };
    if d1.min(d2) >= SHARP_MAX_LENGTH {
        return;
    }
    // `validator.other` defaults to false, so 30..45 degrees stays silent.
    if angle >= SHARP_MAX_ANGLE * 2.0 / 3.0 {
        return;
    }
    errors.push(ValidationError::new(
        "Sharp angles",
        "Sharp angle",
        None,
        Severity::Warning,
        vec![Primitive::Way(way.id)],
    ));
}

fn east_north(data: &DataSet, id: i64) -> Option<(f64, f64)> {
    let node = data.node(id)?;
    Some(project_web_mercator(node.lat, node.lon))
}

fn segment_length(data: &DataSet, a: i64, b: i64) -> Option<f64> {
    let (ax, ay) = east_north(data, a)?;
    let (bx, by) = east_north(data, b)?;
    Some(((ax - bx).powi(2) + (ay - by).powi(2)).sqrt())
}

/// `Geometry.getCornerAngle`: `segmentAngle(common, p1) - segmentAngle(common, p3)`.
fn corner_angle(p1: (f64, f64), common: (f64, f64), p3: (f64, f64)) -> f64 {
    let mut result = segment_angle(common, p1) - segment_angle(common, p3);
    if result <= -std::f64::consts::PI {
        result += 2.0 * std::f64::consts::PI;
    }
    if result > std::f64::consts::PI {
        result -= 2.0 * std::f64::consts::PI;
    }
    result
}

fn segment_angle(common: (f64, f64), other: (f64, f64)) -> f64 {
    (other.1 - common.1).atan2(other.0 - common.0)
}

fn barriers_entrances(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Barriers and entrances";
    let mut errors = Vec::new();
    for node in live_nodes(data) {
        if node.tags.get("barrier") != Some("entrance") {
            continue;
        }
        // A fully downloaded data set is assumed, so only a parent way with a
        // barrier key makes the entrance valid.
        let has_barrier_parent = live_ways(data)
            .any(|way| way.nodes.contains(&node.id) && way.tags.contains_key("barrier"));
        if !has_barrier_parent {
            errors.push(ValidationError::new(
                TEST,
                "Barrier entrance not set on a barrier",
                None,
                Severity::Warning,
                vec![Primitive::Node(node.id)],
            ));
        }
    }
    errors
}

// ----------------------------------------------------------------------
// Way connected to area
// ----------------------------------------------------------------------

fn way_connected_to_area(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Way connected to Area";
    let by_node = ways_by_node(data);
    // Multipolygon/boundary relations with landuse/natural tags: a way member of
    // one of them is an area even without area tags of its own.
    let mut area_relations: HashMap<i64, Vec<&crate::model::Relation>> = HashMap::new();
    for relation in data.relations.values().filter(|relation| !relation.deleted) {
        if !matches!(
            relation.tags.get("type"),
            Some("multipolygon") | Some("boundary")
        ) || !(relation.tags.contains_key("landuse") || relation.tags.contains_key("natural"))
        {
            continue;
        }
        for member in &relation.members {
            if member.kind == "way" {
                area_relations.entry(member.id).or_default().push(relation);
            }
        }
    }
    let mut errors = Vec::new();
    for way in live_ways(data) {
        if way.is_closed() || !way.tags.contains_key("highway") {
            continue;
        }
        let (Some(first), Some(last)) = (way.nodes.first(), way.nodes.last()) else {
            continue;
        };
        for node_id in [*first, *last] {
            let Some(node) = data.node(node_id) else {
                continue;
            };
            // `Node.isOutsideDownloadArea`: nodes beyond the extract box are not
            // judged, their surroundings are not in the file.
            if data
                .bounds
                .is_some_and(|bounds| !bounds.contains(node.lon, node.lat))
            {
                continue;
            }
            let referrers: Vec<&Way> = by_node
                .get(&node_id)
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .copied()
                .filter(|other| !other.deleted)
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
            for other in referrers {
                // Legal cases (#10655, #17036).
                if node.tags.get("leisure") == Some("slipway")
                    && other.tags.get("natural") == Some("water")
                {
                    continue;
                }
                if node.tags.get("noexit") == Some("yes") {
                    continue;
                }
                if is_area(other)
                    || area_relations
                        .get(&other.id)
                        .is_some_and(|relations| !relations.is_empty())
                {
                    errors.push(ValidationError::new(
                        TEST,
                        "Way terminates on Area",
                        None,
                        Severity::Warning,
                        vec![Primitive::Way(way.id), Primitive::Way(other.id)],
                    ));
                }
            }
        }
    }
    errors
}

/// `WayConnectedToArea.isArea`: an area style on a `landuse`/`natural` way.
/// The GUI has no map paint styles, so a closed way is the area test.
fn is_area(way: &Way) -> bool {
    way.is_closed() && (way.tags.contains_key("landuse") || way.tags.contains_key("natural"))
}

// ----------------------------------------------------------------------
// Lane tags
// ----------------------------------------------------------------------

const LANE_BLACKLIST: &[&str] = &[
    "source:lanes",
    "note:lanes",
    "proposed:lanes",
    "source:proposed:lanes",
    "piste:lanes",
];

fn lanes(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    for way in live_ways(data) {
        if !is_tagged(&way.tags) || !way.tags.contains_key("highway") {
            continue;
        }
        check_lanes_by_key(
            &mut errors,
            way,
            "lanes",
            "Number of lane dependent values inconsistent",
        );
        check_lanes_by_key(
            &mut errors,
            way,
            "lanes:forward",
            "Number of lane dependent values inconsistent in forward direction",
        );
        check_lanes_by_key(
            &mut errors,
            way,
            "lanes:backward",
            "Number of lane dependent values inconsistent in backward direction",
        );
        check_lanes_sum(&mut errors, way);
    }
    errors
}

/// `Lanes.getLanesCount`: `|` separates the values, so the count is separators + 1.
fn lanes_count(value: &str) -> i64 {
    if value.is_empty() {
        0
    } else {
        value.matches('|').count() as i64 + 1
    }
}

fn check_lanes_by_key(
    errors: &mut Vec<ValidationError>,
    way: &Way,
    lanes_key: &str,
    message: &str,
) {
    let suffix = format!(":{lanes_key}");
    let mut counts: HashSet<i64> = HashSet::new();
    for (key, value) in way.tags.iter() {
        if key.ends_with(&suffix) && !LANE_BLACKLIST.contains(&key) {
            counts.insert(lanes_count(value));
        }
    }
    if counts.len() > 1 {
        errors.push(lane_error(way.id, message));
    } else if counts.len() == 1
        && let Some(value) = way.tags.get(lanes_key)
        && let Ok(lanes) = value.parse::<i64>()
        && lanes > *counts.iter().next().expect("one count")
    {
        errors.push(lane_error(
            way.id,
            &format!("Number of {lanes_key} greater than *:{lanes_key}"),
        ));
    }
}

fn check_lanes_sum(errors: &mut Vec<ValidationError>, way: &Way) {
    let Some(lanes) = way.tags.get("lanes") else {
        return;
    };
    let forward = way.tags.get("lanes:forward").unwrap_or("0");
    let backward = way.tags.get("lanes:backward").unwrap_or("0");
    if let (Ok(lanes), Ok(forward), Ok(backward)) = (
        lanes.parse::<i64>(),
        forward.parse::<i64>(),
        backward.parse::<i64>(),
    ) && lanes < forward + backward
    {
        errors.push(lane_error(
            way.id,
            "Number of lanes:forward+lanes:backward greater than lanes",
        ));
    }
}

fn lane_error(way_id: i64, message: &str) -> ValidationError {
    ValidationError::new(
        "Lane tags",
        message,
        None,
        Severity::Warning,
        vec![Primitive::Way(way_id)],
    )
}

// ----------------------------------------------------------------------
// Public transport routes
// ----------------------------------------------------------------------

fn public_transport_routes(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Public Transport Route";
    let mut errors = Vec::new();
    for relation in live_relations(data) {
        if relation.tags.get("type") != Some("route")
            || !relation.tags.contains_key("route")
            || relation.tags.get("public_transport:version") != Some("2")
            || has_incomplete_members(data, relation)
        {
            continue;
        }
        let mut forbidden = |message: &str, severity: Severity, primitives: Vec<Primitive>| {
            errors.push(ValidationError::new(
                TEST, message, None, severity, primitives,
            ));
        };
        if relation
            .members
            .iter()
            .any(|member| matches!(member.role.as_str(), "forward" | "backward" | "alternate"))
        {
            forbidden(
                "Route relation contains a 'forward/backward/alternate' role",
                Severity::Error,
                vec![Primitive::Relation(relation.id)],
            );
            continue;
        }
        let mut members_to_check: Vec<i64> = Vec::new();
        let mut route_nodes: Vec<i64> = Vec::new();
        for member in &relation.members {
            if member.kind == "way" && matches!(member.role.as_str(), "" | "hail_and_ride") {
                members_to_check.push(member.id);
                if let Some(way) = data.way(member.id) {
                    route_nodes.extend(way.nodes.iter().copied());
                }
            }
        }
        if members_to_check.is_empty() {
            continue;
        }
        // Simplified `WayConnectionTypeCalculator`: consecutive ways must
        // share a node, otherwise the route has a gap.
        let mut gap = false;
        for pair in members_to_check.windows(2) {
            let (Some(a), Some(b)) = (data.way(pair[0]), data.way(pair[1])) else {
                gap = true;
                break;
            };
            if !a.nodes.iter().any(|node| b.nodes.contains(node)) {
                gap = true;
                break;
            }
        }
        if gap {
            forbidden(
                "Route relation contains a gap",
                Severity::Warning,
                vec![Primitive::Relation(relation.id)],
            );
            continue;
        }
        for member in &relation.members {
            if member.kind == "node"
                && matches!(
                    member.role.as_str(),
                    "stop" | "stop_exit_only" | "stop_entry_only"
                )
                && !route_nodes.contains(&member.id)
            {
                forbidden(
                    "Stop position not part of route",
                    Severity::Warning,
                    vec![Primitive::Node(member.id), Primitive::Relation(relation.id)],
                );
            }
        }
    }
    errors
}

// ----------------------------------------------------------------------
// Overlapping ways
// ----------------------------------------------------------------------

const OVERLAP_IGNORED_KEYS: &[&str] = &[
    "barrier",
    "indoor",
    "building",
    "building:part",
    "historic:building",
    "demolished:building",
    "removed:building",
    "disused:building",
    "abandoned:building",
    "proposed:building",
    "man_made",
];

fn overlapping_ways(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Overlapping ways";
    let mut errors = Vec::new();
    let mut pairs: Vec<((i64, i64), Vec<i64>)> = Vec::new();
    // Index into `pairs` by segment. A linear scan over a growing list is
    // quadratic on a country extract; the index keeps the insertion order the
    // output depends on while making each lookup constant time.
    let mut pair_index: HashMap<(i64, i64), usize> = HashMap::new();

    for way in live_ways(data) {
        let mut seen: HashSet<(i64, i64)> = HashSet::new();
        let mut has_duplicate = false;
        for pair in way.nodes.windows(2) {
            let key = (pair[0].min(pair[1]), pair[0].max(pair[1]));
            if !seen.insert(key) {
                has_duplicate = true;
            }
        }
        if has_duplicate {
            errors.push(ValidationError::new(
                TEST,
                "Way contains segment twice",
                None,
                Severity::Error,
                vec![Primitive::Way(way.id)],
            ));
            continue;
        }
        if overlap_ignored(&way.tags) || concerns_area(&way.tags) || !is_tagged(&way.tags) {
            continue;
        }
        for pair in way.nodes.windows(2) {
            let key = (pair[0].min(pair[1]), pair[0].max(pair[1]));
            match pair_index.get(&key) {
                Some(&index) => {
                    let list = &mut pairs[index].1;
                    if !list.contains(&way.id) {
                        list.push(way.id);
                    }
                }
                None => {
                    pair_index.insert(key, pairs.len());
                    pairs.push((key, vec![way.id]));
                }
            }
        }
    }

    let mut seen_ways: Vec<Vec<i64>> = Vec::new();
    for (_, ways) in pairs {
        if ways.len() <= 1 {
            continue;
        }
        // Group by layer (null and "0" are the same).
        let mut layers: Vec<(Option<String>, Vec<i64>)> = Vec::new();
        for id in &ways {
            let layer = data
                .way(*id)
                .and_then(|way| way.tags.get("layer"))
                .filter(|layer| *layer != "0")
                .map(str::to_owned);
            if let Some((_, list)) = layers.iter_mut().find(|(value, _)| *value == layer) {
                list.push(*id);
            } else {
                layers.push((layer, vec![*id]));
            }
        }
        for (_, group) in layers {
            if group.len() <= 1 {
                continue;
            }
            analyse_overlap(data, &group, &mut seen_ways, &mut errors);
        }
    }
    errors
}

fn overlap_ignored(tags: &Tags) -> bool {
    OVERLAP_IGNORED_KEYS
        .iter()
        .any(|key| tags.contains_key(key))
        || tags.get("tourism") == Some("camp_site")
}

fn concerns_area(tags: &Tags) -> bool {
    // `Way.concernsArea()` is `OsmPrimitive.hasAreaTags()`: the same predicate
    // the unconnected-way tests use, not every `natural=*`/`waterway=*` value.
    has_area_tags(tags)
}

fn other_linear(tags: &Tags) -> bool {
    tags.contains_key("barrier")
        || tags.contains_key("addr:interpolation")
        || tags.contains_key("route")
        || tags.contains_key("ford")
        || matches!(
            tags.get("natural"),
            Some("tree_row") | Some("cliff") | Some("ridge")
        )
        || matches!(
            tags.get("power"),
            Some("line") | Some("minor_line") | Some("cable") | Some("portal")
        )
        || tags.get("man_made") == Some("pipeline")
}

fn analyse_overlap(
    data: &DataSet,
    group: &[i64],
    seen_ways: &mut Vec<Vec<i64>>,
    errors: &mut Vec<ValidationError>,
) {
    let ways: Vec<i64> = group.to_vec();
    if seen_ways.contains(&ways) {
        return;
    }
    let mut count_highway = 0;
    let mut count_railway = 0;
    let mut count_waterway = 0;
    let mut count_other = 0;
    let mut areas = 0;
    for id in group {
        let Some(way) = data.way(*id) else {
            continue;
        };
        let area = concerns_area(&way.tags);
        if way.tags.contains_key("highway") {
            if !area {
                count_highway += 1;
            }
        } else if way.tags.contains_key("railway") {
            if !area {
                count_railway += 1;
            }
        } else if way.tags.contains_key("waterway") {
            if !area {
                count_waterway += 1;
            }
        } else if !area && other_linear(&way.tags) {
            count_other += 1;
        }
        if area {
            areas += 1;
        }
    }
    if areas == group.len() {
        return;
    }
    let all_known = count_highway + count_railway + count_waterway + count_other;
    let (message, severity) = if count_highway > 1 {
        ("Overlapping highways", Severity::Error)
    } else if count_railway > 1 {
        ("Overlapping railways", Severity::Error)
    } else if count_waterway > 1 {
        ("Overlapping waterways", Severity::Error)
    } else if count_highway > 0 && count_highway < all_known {
        ("Highway shares segment with linear way", Severity::Warning)
    } else if count_railway > 0 && count_railway < all_known {
        ("Railway shares segment with linear way", Severity::Warning)
    } else if count_waterway > 0 && count_waterway < all_known {
        ("Waterway shares segment with linear way", Severity::Warning)
    } else {
        return;
    };
    seen_ways.push(ways.clone());
    errors.push(ValidationError::new(
        "Overlapping ways",
        message,
        None,
        severity,
        ways.into_iter().map(Primitive::Way).collect(),
    ));
}

// ----------------------------------------------------------------------
// Duplicated nodes
// ----------------------------------------------------------------------

fn duplicate_nodes(data: &DataSet) -> Vec<ValidationError> {
    // Group nodes by OSM coordinate. A linear scan over a growing group list
    // is quadratic: a country extract has hundreds of thousands of nodes, so
    // sort one (coordinate, id) vector instead and walk the equal-key runs.
    let mut points: Vec<((i64, i64), i64)> = live_nodes(data)
        .map(|node| {
            // Java's Math.round to OSM precision.
            let key = (
                (node.lat * 1e7 + 0.5).floor() as i64,
                (node.lon * 1e7 + 0.5).floor() as i64,
            );
            (key, node.id)
        })
        .collect();
    // Live nodes arrive in id order and the sort is stable, so each run keeps
    // its members in id order, exactly like the old insertion-order grouping.
    points.sort_by_key(|(key, _)| *key);
    let by_node = ways_by_node(data);
    let mut errors = Vec::new();
    let mut start = 0;
    while start < points.len() {
        let mut end = start + 1;
        while end < points.len() && points[end].0 == points[start].0 {
            end += 1;
        }
        if end - start >= 2 {
            let members: Vec<i64> = points[start..end].iter().map(|(_, id)| *id).collect();
            let nodes: Vec<&crate::model::Node> =
                members.iter().filter_map(|id| data.node(*id)).collect();
            // Nodes with distinct elevations are a legitimate stack, as in JOSM.
            let mut elevations: Vec<&str> = nodes
                .iter()
                .filter_map(|node| node.tags.get("ele"))
                .collect();
            elevations.sort_unstable();
            elevations.dedup();
            if elevations.len() != nodes.len() {
                errors.extend(duplicate_node_groups(&nodes, &by_node));
            }
        }
        start = end;
    }
    errors
}

/// `DuplicateNode.buildTestErrors`: split a coordinate group by identical tag
/// set. Same-tag groups are classified by the tags of their parent ways
/// (highway/railway/... make the duplicate an error, mixed or untyped parents a
/// warning). The remaining nodes with differing tags get one warning.
fn duplicate_node_groups(
    nodes: &[&crate::model::Node],
    by_node: &HashMap<i64, Vec<&Way>>,
) -> Vec<ValidationError> {
    const TEST: &str = "Duplicated nodes";
    let mut errors = Vec::new();
    let mut groups: Vec<(Vec<(&str, &str)>, Vec<i64>)> = Vec::new();
    for node in nodes {
        let tags = node.tags.sorted();
        if let Some((_, ids)) = groups.iter_mut().find(|(existing, _)| *existing == tags) {
            ids.push(node.id);
        } else {
            groups.push((tags, vec![node.id]));
        }
    }
    let mut remaining: Vec<i64> = Vec::new();
    for (_, ids) in &groups {
        if ids.len() < 2 {
            remaining.extend(ids.iter().copied());
            continue;
        }
        let mut flags = [false; 9];
        for id in ids {
            if let Some(ways) = by_node.get(id) {
                for way in ways {
                    let mut typed = false;
                    for (index, key) in DUPLICATE_PARENT_TYPES.iter().enumerate() {
                        if way.tags.contains_key(key) {
                            flags[index] = true;
                            typed = true;
                        }
                    }
                    if !typed {
                        flags[0] = true;
                    }
                }
            }
        }
        let count = flags.iter().filter(|flag| **flag).count();
        let (message, severity) = if count > 1 {
            ("Mixed type duplicated nodes", Severity::Warning)
        } else if flags[1] {
            ("Highway duplicated nodes", Severity::Error)
        } else if flags[2] {
            ("Railway duplicated nodes", Severity::Error)
        } else if flags[3] {
            ("Waterway duplicated nodes", Severity::Error)
        } else if flags[4] {
            ("Boundary duplicated nodes", Severity::Error)
        } else if flags[5] {
            ("Power duplicated nodes", Severity::Error)
        } else if flags[6] {
            ("Natural duplicated nodes", Severity::Error)
        } else if flags[8] {
            ("Building duplicated nodes", Severity::Error)
        } else if flags[7] {
            ("Landuse duplicated nodes", Severity::Error)
        } else {
            ("Other duplicated nodes", Severity::Warning)
        };
        let error = ValidationError::new(
            TEST,
            message,
            None,
            severity,
            ids.iter().map(|id| Primitive::Node(*id)).collect(),
        );
        // JOSM can merge same-tag duplicates; only the different-tag
        // "Nodes at same position" error is not fixable.
        errors.push(error.with_fix(Fix::MergeNodes(ids.clone())));
    }
    if remaining.len() > 1 {
        errors.push(ValidationError::new(
            TEST,
            "Nodes at same position",
            None,
            Severity::Warning,
            remaining.iter().map(|id| Primitive::Node(*id)).collect(),
        ));
    }
    errors
}

/// `DuplicateNode.TYPES`: index 0 is "none", the others are checked in the
/// original's priority order (building before landuse).
const DUPLICATE_PARENT_TYPES: [&str; 9] = [
    "none",
    "highway",
    "railway",
    "waterway",
    "boundary",
    "power",
    "natural",
    "landuse",
    "building",
];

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
        // `UntaggedNode.isFixable`: only a blank node and the created_by,
        // watch and source keys are deleted automatically. A note, comment,
        // description, fixme or unknown key may carry information, so those
        // findings stay report-only.
        let (description, fixable) = if node.tags.is_empty() {
            (Some("No tags".to_owned()), true)
        } else {
            node.tags
                .iter()
                .find_map(|(key, value)| {
                    let key_lower = key.to_lowercase();
                    let value_lower = value.to_lowercase();
                    if key_lower.contains("fixme") || value_lower.contains("fixme") {
                        Some(("Has tag containing 'fixme'".to_owned(), false))
                    } else if key.starts_with("note")
                        || key.starts_with("comment")
                        || key.starts_with("description")
                    {
                        Some((
                            "Has key 'note' or 'comment' or 'description'".to_owned(),
                            false,
                        ))
                    } else if key.starts_with("created_by") {
                        Some(("Has key 'created_by'".to_owned(), true))
                    } else if key.starts_with("watch") {
                        Some(("Has key 'watch'".to_owned(), true))
                    } else if key.starts_with("source") {
                        Some(("Has key 'source'".to_owned(), true))
                    } else {
                        None
                    }
                })
                .map(|(description, fixable)| (Some(description), fixable))
                .unwrap_or((None, false))
        };
        let error = ValidationError::new(
            TEST,
            "Unconnected nodes without physical tags",
            description,
            Severity::Warning,
            vec![Primitive::Node(node.id)],
        );
        errors.push(if fixable {
            error.with_fix(Fix::Delete(Primitive::Node(node.id)))
        } else {
            error
        });
    }
    errors
}

// ----------------------------------------------------------------------
// Untagged, empty and one node ways
// ----------------------------------------------------------------------

fn untagged_ways(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Untagged, empty and one node ways";
    /// `UntaggedWay.NAMED_WAYS`: road types that should carry a name.
    const NAMED_WAYS: &[&str] = &[
        "motorway",
        "trunk",
        "primary",
        "secondary",
        "tertiary",
        "residential",
        "pedestrian",
    ];
    let mut used_in_relations = HashSet::new();
    let mut referenced_ways = HashSet::new();
    for relation in data.relations.values().filter(|relation| !relation.deleted) {
        let multipolygon = matches!(
            relation.tags.get("type"),
            Some("multipolygon") | Some("boundary")
        );
        for member in &relation.members {
            if member.kind != "way" {
                continue;
            }
            referenced_ways.insert(member.id);
            if multipolygon
                || ["outer", "inner", "perimeter", "edge", "outline"]
                    .contains(&member.role.as_str())
            {
                used_in_relations.insert(member.id);
            }
        }
    }
    let mut errors = Vec::new();
    for way in live_ways(data) {
        // `UntaggedWay.visit`: named road types need a name or ref. A junction
        // key makes it "Unnamed junction" (Other) instead.
        if !way.tags.is_empty()
            && let Some(highway) = way.tags.get("highway")
            && NAMED_WAYS.contains(&highway)
            && !way.tags.contains_key("name")
            && !way.tags.contains_key("ref")
            && way.tags.get("noname") != Some("yes")
        {
            let mut has_name = false;
            let mut is_junction = false;
            for (key, _) in way.tags.iter() {
                if key.starts_with("name:") || key.ends_with("_name") || key.ends_with("_ref") {
                    has_name = true;
                    break;
                }
                if key == "junction" {
                    is_junction = true;
                    break;
                }
            }
            if !has_name && !is_junction {
                errors.push(ValidationError::new(
                    TEST,
                    "Unnamed ways",
                    None,
                    Severity::Warning,
                    vec![Primitive::Way(way.id)],
                ));
            } else if is_junction {
                errors.push(ValidationError::new(
                    TEST,
                    "Unnamed junction",
                    None,
                    Severity::Other,
                    vec![Primitive::Way(way.id)],
                ));
            }
        }
        if !is_tagged(&way.tags)
            && way.tags.get("area") != Some("yes")
            && !used_in_relations.contains(&way.id)
        {
            let message = if way.tags.is_empty() {
                "Untagged ways"
            } else {
                "Untagged ways (commented)"
            };
            // `UntaggedWay.isFixable` only covers empty and one-node ways; an
            // untagged way with geometry may still be finished by hand.
            errors.push(ValidationError::new(
                TEST,
                message,
                None,
                Severity::Warning,
                vec![Primitive::Way(way.id)],
            ));
        }
        // Empty and one-node ways are deletable, but only when no relation
        // references the way: deleting a member would silently change it.
        let deletable = !referenced_ways.contains(&way.id);
        if way.nodes.is_empty() {
            let error = ValidationError::new(
                TEST,
                "Empty ways",
                None,
                Severity::Error,
                vec![Primitive::Way(way.id)],
            );
            errors.push(if deletable {
                error.with_fix(Fix::Delete(Primitive::Way(way.id)))
            } else {
                error
            });
        } else if way.nodes.len() == 1 {
            let error = ValidationError::new(
                TEST,
                "One node ways",
                None,
                Severity::Error,
                vec![Primitive::Way(way.id)],
            );
            errors.push(if deletable {
                error.with_fix(Fix::Delete(Primitive::Way(way.id)))
            } else {
                error
            });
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
            "arete",
            "bay",
            "cave",
            "cliff",
            "coastline",
            "earth_bank",
            "gorge",
            "gully",
            "mountain_range",
            "peak",
            "ridge",
            "saddle",
            "strait",
            "tree",
            "tree_row",
            "valley",
            "volcano",
        ],
        ignore: true,
        boolean: false,
    },
    Check {
        key: "landuse",
        message: "landuse type {0}",
        special: &[],
        ignore: true,
        boolean: false,
    },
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
            "water_slide",
            "climbing",
            "skiing",
            "toboggan",
            "bobsleigh",
            "karting",
            "motor",
            "motocross",
            "cycling",
            "running",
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
    Check {
        key: "shop",
        message: "shop type {0}",
        special: &[],
        ignore: true,
        boolean: false,
    },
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
    Check {
        key: "boundary",
        message: "boundary type {0}",
        special: &[],
        ignore: true,
        boolean: false,
    },
    Check {
        key: "area:highway",
        message: "area:highway type {0}",
        special: &[],
        ignore: true,
        boolean: false,
    },
    Check {
        key: "place",
        message: "place type {0}",
        special: &[],
        ignore: true,
        boolean: false,
    },
    Check {
        key: "building",
        message: "building",
        special: &[],
        ignore: true,
        boolean: true,
    },
    Check {
        key: "area",
        message: "area",
        special: &[],
        ignore: true,
        boolean: true,
    },
];

fn unclosed_ways(data: &DataSet) -> Vec<ValidationError> {
    // Relations are scanned once rather than once per candidate way.
    let multipolygon_members: HashSet<i64> = data
        .relations
        .values()
        .filter(|relation| {
            matches!(
                relation.tags.get("type"),
                Some("multipolygon") | Some("boundary")
            )
        })
        .flat_map(|relation| relation.members.iter())
        .filter(|member| member.kind == "way")
        .map(|member| member.id)
        .collect();
    let mut errors = Vec::new();
    for way in live_ways(data) {
        if way.is_closed() {
            continue;
        }
        for check in CHECKS {
            if check.key == "boundary" && multipolygon_members.contains(&way.id) {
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
    let error = ValidationError::new(
        "Unclosed Ways",
        "Unclosed way",
        Some(description),
        severity,
        vec![Primitive::Way(way.id)],
    );
    // Appending the first node needs at least three nodes.
    Some(if way.nodes.len() >= 3 {
        error.with_fix(Fix::CloseWay(way.id))
    } else {
        error
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(xml: &str) -> DataSet {
        crate::xml::parse_str(xml)
    }

    #[test]
    fn opening_hours_values_are_checked() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'><tag k='opening_hours' v='Mo-Fr 8:00-18:00'/></node></osm>",
        );
        // JOSM's `validator.other=false` default hides the prettified-value
        // Other finding; the check itself still runs when Other is enabled.
        assert!(validate(&data).iter().all(|error| error.test != "Opening hours syntax"));
        let errors = validate_with(
            &data,
            ValidationOptions {
                include_other: true,
            },
        );
        let error = errors
            .iter()
            .find(|error| error.test == "Opening hours syntax")
            .unwrap_or_else(|| panic!("no opening hours error: {errors:?}"));
        assert_eq!(error.severity, Severity::Other);
        assert_eq!(error.message, "opening_hours value can be prettified");
        assert_eq!(
            error.fixes,
            vec![Fix::SetTag {
                primitive: Primitive::Node(1),
                key: "opening_hours".to_owned(),
                value: "Mo-Fr 08:00-18:00".to_owned(),
            }]
        );
    }

    #[test]
    fn a_bad_opening_hours_value_is_a_warning_without_a_fix() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'><tag k='opening_hours' v='Mo-Fr 25:00-26:00'/></node></osm>",
        );
        let errors = validate(&data);
        let error = errors
            .iter()
            .find(|error| error.test == "Opening hours syntax")
            .unwrap_or_else(|| panic!("no opening hours error: {errors:?}"));
        assert_eq!(error.severity, Severity::Warning);
        assert!(error.fixes.is_empty());
    }

    #[test]
    fn a_valid_opening_hours_value_is_silent() {
        let data = parse(
            "<osm>
               <node id='1' lat='1' lon='1'><tag k='opening_hours' v='Mo-Fr 08:00-18:00'/></node>
               <node id='2' lat='2' lon='2'><tag k='opening_hours' v='24/7'/></node>
               <node id='3' lat='3' lon='3'><tag k='collection_times' v='Mo-Sa 09:00'/></node>
               <node id='4' lat='4' lon='4'><tag k='opening_hours:covid19' v='same'/></node>
             </osm>",
        );
        let errors = validate(&data);
        assert!(
            errors
                .iter()
                .all(|error| error.test != "Opening hours syntax"),
            "{errors:?}"
        );
    }

    #[test]
    fn applying_the_opening_hours_fix_sets_the_tag() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'><tag k='opening_hours' v='Mo-Fr 8:00-18:00'/></node></osm>",
        );
        let mut editor = crate::editor::Editor::from_data(data);
        editor
            .apply_validation_fix(&Fix::SetTag {
                primitive: Primitive::Node(1),
                key: "opening_hours".to_owned(),
                value: "Mo-Fr 08:00-18:00".to_owned(),
            })
            .unwrap();
        assert_eq!(
            editor.data.node(1).unwrap().tags.get("opening_hours"),
            Some("Mo-Fr 08:00-18:00")
        );
        editor.undo();
        assert_eq!(
            editor.data.node(1).unwrap().tags.get("opening_hours"),
            Some("Mo-Fr 8:00-18:00")
        );
    }

    #[test]
    fn a_clean_data_set_has_no_errors() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'><tag k='amenity' v='bench'/></node>\
             <node id='2' lat='1.001' lon='1.001'><tag k='amenity' v='bench'/></node>\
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
        assert!(
            errors
                .iter()
                .all(|error| error.test == "Untagged and unconnected nodes")
        );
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
    fn untagged_node_fixes_match_what_josm_deletes() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/>\
             <node id='2' lat='2' lon='2'><tag k='note' v='check me'/></node>\
             <node id='3' lat='3' lon='3'><tag k='watch' v='me'/></node>\
             <node id='4' lat='4' lon='4'><tag k='fixme' v='survey'/></node></osm>",
        );
        let errors = validate(&data);
        let find = |description: &str| {
            errors
                .iter()
                .find(|error| error.description.as_deref() == Some(description))
                .unwrap_or_else(|| panic!("no {description:?} error: {errors:?}"))
        };
        assert_eq!(
            find("No tags").fixes,
            vec![Fix::Delete(Primitive::Node(1))]
        );
        assert!(
            find("Has key 'note' or 'comment' or 'description'")
                .fixes
                .is_empty()
        );
        assert_eq!(
            find("Has key 'watch'").fixes,
            vec![Fix::Delete(Primitive::Node(3))]
        );
        assert!(find("Has tag containing 'fixme'").fixes.is_empty());
    }

    #[test]
    fn untagged_way_fixes_only_cover_empty_and_one_node_ways() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='2' lon='2'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/></way>\
             <way id='11'/>\
             <way id='12'><nd ref='1'/></way></osm>",
        );
        let errors = validate(&data);
        let find = |message: &str| {
            errors
                .iter()
                .find(|error| error.message == message)
                .unwrap_or_else(|| panic!("no {message:?} error: {errors:?}"))
        };
        assert!(find("Untagged ways").fixes.is_empty());
        assert_eq!(
            find("Empty ways").fixes,
            vec![Fix::Delete(Primitive::Way(11))]
        );
        assert_eq!(
            find("One node ways").fixes,
            vec![Fix::Delete(Primitive::Way(12))]
        );
    }

    #[test]
    fn a_referenced_empty_way_has_no_delete_fix() {
        let data = parse(
            "<osm><way id='11'/>\
             <relation id='20'><member type='way' ref='11' role=''/></relation></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.message == "Empty ways")
            .expect("empty way");
        assert!(error.fixes.is_empty());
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
        let data = parse("<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='1'/></osm>");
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

    #[test]
    fn duplicated_way_nodes_offer_removing_the_repeat() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='2'/></way></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Duplicated way nodes")
            .expect("duplicated way nodes");
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(error.fixes, vec![Fix::RemoveWayNode { way: 10, node: 2 }]);
    }

    #[test]
    fn a_self_intersecting_way_is_reported() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1'/>\
             <node id='3' lat='1.002' lon='1'/><node id='4' lat='1.003' lon='1'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='2'/><nd ref='4'/></way></osm>",
        );
        assert!(
            validate(&data)
                .iter()
                .any(|error| error.test == "Self-intersecting ways")
        );
    }

    #[test]
    fn a_very_long_segment_is_reported_unless_it_is_a_boundary() {
        let data = parse(
            "<osm><node id='1' lat='0' lon='0'/><node id='2' lat='20' lon='0'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/></way></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Long segments")
            .expect("long segment");
        assert_eq!(error.severity, Severity::Warning);
        let data = parse(
            "<osm><node id='1' lat='0' lon='0'/><node id='2' lat='20' lon='0'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/>\
             <tag k='boundary' v='administrative'/></way></osm>",
        );
        assert!(
            !validate(&data)
                .iter()
                .any(|error| error.test == "Long segments")
        );
    }

    #[test]
    fn direction_nodes_need_a_suitable_parent_way() {
        let mut data = DataSet::default();
        let mut node = crate::model::Node::new(-1, 1.0, 1.0);
        node.tags.put("direction", "forward");
        node.tags.put("highway", "traffic_signals");
        data.insert_node(node);
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Direction nodes")
            .expect("direction node");
        assert_eq!(error.severity, Severity::Error);
        assert!(
            error
                .description
                .as_deref()
                .unwrap()
                .contains("Unconnected node")
        );
    }

    #[test]
    fn a_missing_name_translation_is_reported() {
        let data =
            parse("<osm><node id='1' lat='1' lon='1'><tag k='name:en' v='Bench'/></node></osm>");
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Missing name:* translation")
            .expect("missing name");
        assert!(
            error
                .description
                .as_deref()
                .unwrap()
                .contains("name is missing")
        );
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'><tag k='name' v='Bank'/>\
             <tag k='name:en' v='Bench'/></node></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Missing name:* translation")
            .expect("missing name");
        assert!(
            error
                .description
                .as_deref()
                .unwrap()
                .contains("name:*=Bank")
        );
    }

    #[test]
    fn duplicated_ways_offer_deleting_the_extra_one() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way>\
             <way id='11'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Duplicated ways")
            .expect("duplicated way");
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(error.fixes, vec![Fix::DeleteAll(vec![Primitive::Way(11)])]);
        // Same position but different tags: a warning without a fix.
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way>\
             <way id='11'><nd ref='1'/><nd ref='2'/><tag k='highway' v='track'/></way></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| {
                error.test == "Duplicated ways" && error.message == "Ways with same position"
            })
            .expect("same position");
        assert_eq!(error.severity, Severity::Warning);
        assert!(error.fixes.is_empty());
    }

    #[test]
    fn ways_with_same_nodes_offer_deleting_the_tag_subset_one() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way>\
             <way id='11'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/>\
               <tag k='name' v='A'/></way></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.message == "Ways with same position")
            .expect("same position");
        assert_eq!(error.fixes, vec![Fix::DeleteAll(vec![Primitive::Way(10)])]);
        // Conflicting tags: deleting either way would lose a value.
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><tag k='surface' v='asphalt'/></way>\
             <way id='11'><nd ref='1'/><nd ref='2'/><tag k='surface' v='grass'/></way></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.message == "Ways with same position")
            .expect("same position");
        assert!(error.fixes.is_empty());
    }

    #[test]
    fn duplicated_way_groups_keep_first_seen_order() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way>\
             <way id='11'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way>\
             <way id='12'><nd ref='1'/><nd ref='2'/><tag k='highway' v='path'/></way></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Duplicated ways")
            .expect("duplicated ways");
        assert_eq!(
            error.primitives,
            vec![
                Primitive::Way(10),
                Primitive::Way(11),
                Primitive::Way(12)
            ]
        );
        assert_eq!(
            error.fixes,
            vec![Fix::DeleteAll(vec![Primitive::Way(11), Primitive::Way(12)])]
        );
    }

    #[test]
    fn unclosed_boundary_way_inside_a_multipolygon_is_skipped() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><tag k='boundary' v='administrative'/></way></osm>",
        );
        assert!(
            validate(&data)
                .iter()
                .any(|error| error.test == "Unclosed Ways"),
            "a plain unclosed boundary way is reported"
        );
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><tag k='boundary' v='administrative'/></way>\
             <relation id='20'><member type='way' ref='10' role='outer'/>\
               <tag k='type' v='multipolygon'/></relation></osm>",
        );
        assert!(
            !validate(&data)
                .iter()
                .any(|error| error.test == "Unclosed Ways"),
            "a multipolygon member boundary way is not reported"
        );
    }

    #[test]
    fn duplicated_relations_offer_deleting_the_extra_one() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/>\
             <relation id='20'><member type='node' ref='1' role='stop'/>\
               <tag k='type' v='route'/></relation>\
             <relation id='21'><member type='node' ref='1' role='stop'/>\
               <tag k='type' v='route'/></relation></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Duplicated relations")
            .expect("duplicated relation");
        assert_eq!(error.message, "Duplicated relations");
        assert!(
            error
                .fixes
                .iter()
                .any(|fix| matches!(fix, Fix::DeleteAll(_)))
        );
    }

    #[test]
    fn a_barrier_entrance_needs_a_barrier_way() {
        let data =
            parse("<osm><node id='1' lat='1' lon='1'><tag k='barrier' v='entrance'/></node></osm>");
        assert!(
            validate(&data)
                .iter()
                .any(|error| error.test == "Barriers and entrances")
        );
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'><tag k='barrier' v='entrance'/></node>\
             <node id='2' lat='1.001' lon='1.001'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><tag k='barrier' v='fence'/></way></osm>",
        );
        assert!(
            !validate(&data)
                .iter()
                .any(|error| error.test == "Barriers and entrances")
        );
    }

    #[test]
    fn a_highway_ending_on_an_area_is_reported() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
             <node id='3' lat='1.002' lon='1.002'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/>\
               <tag k='highway' v='residential'/></way>\
             <way id='11'><nd ref='2'/><nd ref='3'/><nd ref='2'/>\
               <tag k='natural' v='water'/></way></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Way connected to Area")
            .expect("way connected to area");
        assert_eq!(error.message, "Way terminates on Area");
        assert_eq!(
            error.primitives,
            vec![Primitive::Way(10), Primitive::Way(11)]
        );
    }

    #[test]
    fn inconsistent_lane_counts_are_reported() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/>\
               <tag k='highway' v='residential'/><tag k='lanes' v='4'/>\
               <tag k='lanes:forward' v='3'/>\
               <tag k='turn:lanes:forward' v='left|right'/></way></osm>",
        );
        assert!(
            validate(&data)
                .iter()
                .any(|error| error.test == "Lane tags")
        );
    }

    #[test]
    fn a_public_transport_route_reports_bad_roles_and_gaps() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/></way>\
             <relation id='20'><member type='way' ref='10' role='forward'/>\
               <tag k='type' v='route'/><tag k='route' v='bus'/>\
               <tag k='public_transport:version' v='2'/></relation></osm>",
        );
        assert!(validate(&data).iter().any(
            |error| error.test == "Public Transport Route" && error.severity == Severity::Error
        ));
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
             <node id='3' lat='1.002' lon='1.002'/><node id='4' lat='1.003' lon='1.003'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/></way>\
             <way id='11'><nd ref='3'/><nd ref='4'/></way>\
             <relation id='20'><member type='way' ref='10' role=''/>\
               <member type='way' ref='11' role=''/>\
               <tag k='type' v='route'/><tag k='route' v='bus'/>\
               <tag k='public_transport:version' v='2'/></relation></osm>",
        );
        assert!(
            validate(&data).iter().any(
                |error| error.test == "Public Transport Route" && error.message.contains("gap")
            )
        );
    }

    #[test]
    fn overlapping_ways_are_reported() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><tag k='highway' v='residential'/></way>\
             <way id='11'><nd ref='2'/><nd ref='1'/><tag k='highway' v='residential'/></way></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Overlapping ways")
            .expect("overlapping ways");
        assert_eq!(error.message, "Overlapping highways");
        assert_eq!(error.severity, Severity::Error);
        // A way that uses the same segment twice is its own error.
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1.001' lon='1.001'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='1'/><nd ref='2'/>\
               <tag k='highway' v='residential'/></way></osm>",
        );
        assert!(
            validate(&data)
                .iter()
                .any(|error| error.test == "Overlapping ways"
                    && error.message == "Way contains segment twice")
        );
    }

    #[test]
    fn an_unconnected_highway_end_is_reported() {
        let data = parse(
            "<osm><node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='0.01'/>\
             <node id='3' lat='0.00003' lon='0.005'/>\
             <node id='4' lat='0.00003' lon='0.006'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/>\
               <tag k='highway' v='residential'/></way>\
             <way id='11'><nd ref='3'/><nd ref='4'/>\
               <tag k='highway' v='residential'/></way></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Unconnected highways")
            .expect("unconnected highway");
        assert_eq!(error.message, "Way end node near other highway");
        // A way end node near another way has no safe mechanical repair:
        // connecting it would change the network, so it stays report-only.
        assert!(error.fixes.is_empty());
    }

    #[test]
    fn the_unconnected_way_search_uses_josms_degree_bbox() {
        // The node is 9.9 m east of a north-south way, inside the 10 m radius,
        // but 0.00013 deg of longitude is outside JOSM's BBox fudge (about
        // 0.00009 deg). JOSM never searches it and reports nothing.
        let data = parse(
            "<osm><node id='1' lat='47.0' lon='9.5'/><node id='2' lat='47.001' lon='9.5'/>\
             <node id='3' lat='47.0005' lon='9.50013'/>\
             <node id='4' lat='47.0005' lon='9.502'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/>\
               <tag k='highway' v='residential'/></way>\
             <way id='11'><nd ref='3'/><nd ref='4'/>\
               <tag k='highway' v='residential'/></way></osm>",
        );
        assert!(
            validate(&data)
                .iter()
                .all(|error| error.test != "Unconnected highways"),
            "{:?}",
            validate(&data)
        );
    }

    #[test]
    fn a_sharp_angle_on_short_segments_is_reported() {
        let data = parse(
            "<osm><node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='0.00005'/>\
             <node id='3' lat='0.000005' lon='0'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/>\
               <tag k='highway' v='residential'/></way></osm>",
        );
        assert!(
            validate(&data)
                .iter()
                .any(|error| error.test == "Sharp angles")
        );
    }

    #[test]
    fn duplicate_nodes_on_a_highway_are_errors() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='1'/>\
             <node id='3' lat='2' lon='2'/>\
             <way id='10'><nd ref='1'/><nd ref='3'/>\
               <tag k='highway' v='service'/></way></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Duplicated nodes")
            .expect("duplicate node error");
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(error.message, "Highway duplicated nodes");
        assert_eq!(
            error.primitives,
            vec![Primitive::Node(1), Primitive::Node(2)]
        );
        assert!(matches!(error.fixes.as_slice(), [Fix::MergeNodes(_)]));
    }

    #[test]
    fn duplicate_nodes_with_different_tags_are_a_warning_without_a_fix() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'><tag k='amenity' v='bench'/></node>\
             <node id='2' lat='1' lon='1'><tag k='amenity' v='waste_basket'/></node></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Duplicated nodes")
            .expect("duplicate node error");
        assert_eq!(error.severity, Severity::Warning);
        assert_eq!(error.message, "Nodes at same position");
        assert!(error.fixes.is_empty());
    }

    #[test]
    fn duplicate_nodes_belonging_to_different_parent_types_are_mixed() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='1'/>\
             <node id='3' lat='2' lon='2'/><node id='4' lat='3' lon='3'/>\
             <way id='10'><nd ref='1'/><nd ref='3'/>\
               <tag k='highway' v='service'/></way>\
             <way id='11'><nd ref='2'/><nd ref='4'/><nd ref='3'/>\
               <tag k='building' v='yes'/></way></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Duplicated nodes")
            .expect("duplicate node error");
        assert_eq!(error.severity, Severity::Warning);
        assert_eq!(error.message, "Mixed type duplicated nodes");
    }

    #[test]
    fn an_unclosed_boundary_way_inside_a_boundary_relation_is_ignored() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='2'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/>\
               <tag k='boundary' v='administrative'/></way>\
             <relation id='20'><tag k='type' v='boundary'/>\
               <member type='way' ref='10' role='outer'/></relation></osm>",
        );
        assert!(
            !validate(&data)
                .iter()
                .any(|error| error.test == "Unclosed Ways")
        );
    }

    #[test]
    fn a_named_road_without_a_name_is_reported() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='2'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/>\
               <tag k='highway' v='residential'/></way></osm>",
        );
        assert!(validate(&data).iter().any(|error| {
            error.test == "Untagged, empty and one node ways" && error.message == "Unnamed ways"
        }));
    }

    #[test]
    fn a_named_junction_is_reported_as_other() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='2'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/>\
               <tag k='highway' v='primary'/><tag k='junction' v='roundabout'/></way></osm>",
        );
        let error = validate(&data)
            .into_iter()
            .find(|error| error.test == "Untagged, empty and one node ways")
            .expect("untagged way error");
        assert_eq!(error.message, "Unnamed junction");
        assert_eq!(error.severity, Severity::Other);
    }

    #[test]
    fn a_way_ending_on_a_multipolygon_member_area_is_reported() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='2'/>\
             <node id='3' lat='1.0001' lon='1.0001'/><node id='4' lat='1.0001' lon='1.9999'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/>\
               <tag k='highway' v='path'/></way>\
             <way id='11'><nd ref='1'/><nd ref='3'/><nd ref='4'/><nd ref='1'/></way>\
             <relation id='20'><tag k='type' v='multipolygon'/>\
               <tag k='landuse' v='forest'/>\
               <member type='way' ref='11' role='outer'/></relation></osm>",
        );
        assert!(validate(&data).iter().any(|error| {
            error.test == "Way connected to Area"
                && error.primitives.contains(&Primitive::Way(11))
        }));
    }

    #[test]
    fn a_highway_overlapping_a_linear_natural_way_is_a_warning() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='2'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/>\
               <tag k='highway' v='path'/></way>\
             <way id='11'><nd ref='2'/><nd ref='1'/>\
               <tag k='natural' v='cliff'/></way></osm>",
        );
        assert!(validate(&data).iter().any(|error| {
            error.test == "Overlapping ways"
                && error.message == "Highway shares segment with linear way"
        }));
    }

    #[test]
    fn an_incomplete_multipolygon_is_not_reported_as_unclosed() {
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'/><node id='2' lat='1' lon='2'/>\
             <way id='10'><nd ref='1'/><nd ref='2'/></way>\
             <relation id='20'><tag k='type' v='multipolygon'/>\
               <member type='way' ref='10' role='outer'/>\
               <member type='way' ref='99' role='outer'/></relation></osm>",
        );
        assert!(!validate(&data).iter().any(|error| {
            error.test == "Multipolygon" && error.message == "Multipolygon is not closed"
        }));
    }
}
