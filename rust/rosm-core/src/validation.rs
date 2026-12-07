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

/// Runs every check, in JOSM's tree order (by test name).
pub fn validate(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    errors.extend(direction_nodes(data));
    errors.extend(duplicate_nodes(data));
    errors.extend(duplicate_relations(data));
    errors.extend(duplicate_ways(data));
    errors.extend(duplicated_way_nodes(data));
    errors.extend(long_segments(data));
    errors.extend(name_mismatch(data));
    errors.extend(self_intersecting_ways(data));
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

fn live_relations(data: &DataSet) -> impl Iterator<Item = &crate::model::Relation> {
    data.relations.values().filter(|relation| !relation.deleted)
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
                for way in live_ways(data) {
                    if !way.nodes.contains(&node.id) {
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
                        message =
                            Some(format!("Node with {tag} should be connected to a linear way"));
                        severity = Severity::Warning;
                    }
                } else if ways.len() == 1 {
                    let way = ways[0];
                    if way.nodes.first() == Some(&node.id)
                        || way.nodes.last() == Some(&node.id)
                    {
                        message = Some(format!("Node with {tag} on end of way"));
                        severity = Severity::Other;
                    }
                } else if ways.len() > 1 {
                    message =
                        Some(format!("Node with {tag} on a connection of multiple ways"));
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
// Duplicated ways
// ----------------------------------------------------------------------

struct WayGroup {
    coords: Vec<(f64, f64)>,
    tags: Vec<(String, String)>,
    ways: Vec<i64>,
}

fn duplicate_ways(data: &DataSet) -> Vec<ValidationError> {
    const TEST: &str = "Duplicated ways";
    let mut by_tags: Vec<WayGroup> = Vec::new();
    let mut by_coords: Vec<WayGroup> = Vec::new();
    for way in live_ways(data) {
        let Some(coords) = ordered_coords(data, way) else {
            continue;
        };
        let coords = canonical_coords(coords, has_direction_keys(&way.tags));
        let tags = cleaned_tags(&way.tags);
        insert_way_group(&mut by_tags, &coords, &tags, way.id);
        insert_way_group(&mut by_coords, &coords, &[], way.id);
    }
    let mut errors = Vec::new();
    for group in &by_tags {
        if group.ways.len() > 1 {
            let mut error = ValidationError::new(
                TEST,
                "Duplicated ways",
                None,
                Severity::Error,
                group
                    .ways
                    .iter()
                    .map(|id| Primitive::Way(*id))
                    .collect(),
            );
            if let Some(fix) = delete_duplicate_ways(data, &group.ways) {
                error = error.with_fix(fix);
            }
            errors.push(error);
        }
    }
    for group in &by_coords {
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
            errors.push(ValidationError::new(
                TEST,
                "Ways with same position",
                None,
                Severity::Warning,
                group
                    .ways
                    .iter()
                    .map(|id| Primitive::Way(*id))
                    .collect(),
            ));
        }
    }
    errors
}

fn insert_way_group(
    groups: &mut Vec<WayGroup>,
    coords: &[(f64, f64)],
    tags: &[(String, String)],
    way: i64,
) {
    if let Some(group) = groups
        .iter_mut()
        .find(|group| group.coords == coords && group.tags == tags)
    {
        group.ways.push(way);
    } else {
        groups.push(WayGroup {
            coords: coords.to_vec(),
            tags: tags.to_vec(),
            ways: vec![way],
        });
    }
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
    for i in lowest_index..coords.len().saturating_sub(1) {
        result.push(coords[i]);
    }
    for i in 0..lowest_index {
        result.push(coords[i]);
    }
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
            let cmp = a
                .0
                .partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(
                    a.1.partial_cmp(&b.1)
                        .unwrap_or(std::cmp::Ordering::Equal),
                );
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
    if tags
        .get("waterway")
        .is_some_and(|value| ["stream", "river", "ditch", "drain", "tidal_channel"].contains(&value))
    {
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
    if tags
        .get("aerialway")
        .is_some_and(|value| {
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
        })
        && !oneway_false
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
        let mut by_tags: Vec<(Vec<(String, String)>, Vec<i64>)> = Vec::new();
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
                primitives.iter().all(|id| {
                    error
                        .primitives
                        .contains(&Primitive::Relation(*id))
                })
            })
        {
            errors.push(ValidationError::new(
                TEST,
                "Relations with same members",
                None,
                Severity::Other,
                primitives.iter().map(|id| Primitive::Relation(*id)).collect(),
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
        relations.iter().map(|id| Primitive::Relation(*id)).collect(),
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
        errors.push(
            ValidationError::new(
                TEST,
                "Nodes at same position",
                None,
                Severity::Warning,
                nodes
                    .iter()
                    .map(|node| Primitive::Node(node.id))
                    .collect(),
            )
            .with_fix(Fix::MergeNodes(nodes.iter().map(|node| node.id).collect())),
        );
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
        errors.push(
            ValidationError::new(
                TEST,
                "Unconnected nodes without physical tags",
                description,
                Severity::Warning,
                vec![Primitive::Node(node.id)],
            )
            .with_fix(Fix::Delete(Primitive::Node(node.id))),
        );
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
            errors.push(
                ValidationError::new(
                    TEST,
                    message,
                    None,
                    Severity::Warning,
                    vec![Primitive::Way(way.id)],
                )
                .with_fix(Fix::Delete(Primitive::Way(way.id))),
            );
        }
        if way.nodes.is_empty() {
            errors.push(
                ValidationError::new(
                    TEST,
                    "Empty ways",
                    None,
                    Severity::Error,
                    vec![Primitive::Way(way.id)],
                )
                .with_fix(Fix::Delete(Primitive::Way(way.id))),
            );
        } else if way.nodes.len() == 1 {
            errors.push(
                ValidationError::new(
                    TEST,
                    "One node ways",
                    None,
                    Severity::Error,
                    vec![Primitive::Way(way.id)],
                )
                .with_fix(Fix::Delete(Primitive::Way(way.id))),
            );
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
        assert_eq!(
            error.fixes,
            vec![Fix::RemoveWayNode { way: 10, node: 2 }]
        );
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
        let data = parse(
            "<osm><node id='1' lat='1' lon='1'><tag k='name:en' v='Bench'/></node></osm>",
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
        assert!(error.fixes.iter().any(|fix| matches!(fix, Fix::DeleteAll(_))));
    }
}
