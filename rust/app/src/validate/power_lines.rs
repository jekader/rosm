//! Port of `org.openstreetmap.josm.data.validation.tests.PowerLines`.
//!
//! Checks power lines for missing support tags, bad connections, unusually long
//! segments, reference-numbering discontinuities and wrong line types. Water areas are
//! collected so a line crossing them is not reported for the hanging span.
//!
//! `InDataSourceArea` is always true here: the headless CLI loads files without a
//! `<bounds>` element (the original's data source bounds then do not restrict the check;
//! with explicit bounds it would). Our `DataSet` model does not track bounds yet.

use std::collections::HashSet;

use crate::osm::{DataSet, Tags, Way};
use crate::validate::{
    Prim, SegmentRef, Severity, TestError, great_circle_distance, java_string_hash,
};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.PowerLines";
const TEST_NAME: &str = "Power lines";

const POWER: &str = "power";
const MINOR_LINE: &str = "minor_line";
const BUILDING: &str = "building";

const POWER_LINE_TAGS: &[&str] = &["line", MINOR_LINE];
const POWER_TOWER_TAGS: &[&str] = &["catenary_mast", "pole", "portal", "tower"];
const POWER_STATION_TAGS: &[&str] = &["generator", "plant", "substation"];
const BUILDING_STATION_TAGS: &[&str] = &["transformer_tower"];
const POWER_INFRASTRUCTURE_TAGS: &[&str] = &[
    "compensator",
    "connection",
    "converter",
    "generator",
    "insulator",
    "switch",
    "switchgear",
    "terminal",
    "transformer",
];
const POWER_LINE_OR_CABLE_TAGS: &[&str] = &["line", MINOR_LINE, "cable"];

const HILLY_COMPENSATION: f64 = 0.2;
const HILLY_THRESHOLD: f64 = 4.0;

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut test = PowerLines::new(ds);
    for node in &ds.nodes {
        test.visit_node(node.id);
    }
    for way in &ds.ways {
        test.visit_way(way.id);
    }
    for relation in &ds.relations {
        test.visit_relation(relation.id);
    }
    test.end_test()
}

#[derive(Clone, Copy)]
struct WaterSegment {
    first: i64,
    second: i64,
}

struct PowerLines<'a> {
    ds: &'a DataSet,
    found_power_lines: Vec<i64>,
    power_stations: Vec<Prim>,
    bad_connections: Vec<(i64, Vec<Prim>)>,
    missing_tags: Vec<(i64, Vec<i64>)>,
    missing_nodes: Vec<SegmentRef>,
    ref_discontinuities: Vec<Prim>,
    segment_ref_discontinuities: Vec<Vec<i64>>,
    wrong_line_type: Vec<i64>,
    water_segments: Vec<WaterSegment>,
}

impl<'a> PowerLines<'a> {
    fn new(ds: &'a DataSet) -> Self {
        PowerLines {
            ds,
            found_power_lines: Vec::new(),
            power_stations: Vec::new(),
            bad_connections: Vec::new(),
            missing_tags: Vec::new(),
            missing_nodes: Vec::new(),
            ref_discontinuities: Vec::new(),
            segment_ref_discontinuities: Vec::new(),
            wrong_line_type: Vec::new(),
            water_segments: Vec::new(),
        }
    }

    fn tags(&self, prim: Prim) -> Option<&'a Tags> {
        crate::validate::mapcss::expr::tags_of(self.ds, prim)
    }

    fn coords(&self, node: i64) -> Option<(f64, f64)> {
        self.ds.node(node).map(|node| (node.lat, node.lon))
    }

    fn referrer_ways(&self, node: i64) -> Vec<&Way> {
        self.ds
            .referrers()
            .node_ways
            .get(&node)
            .into_iter()
            .flatten()
            .filter_map(|id| self.ds.way(*id))
            .collect()
    }

    fn visit_node(&mut self, id: i64) {
        let referrers = self.referrer_ways(id);
        if referrers.len() < 2 || !referrers.iter().any(|way| is_power_line_or_cable(way)) {
            return;
        }
        let unrelated: Vec<Prim> = referrers
            .iter()
            .filter(|way| !is_power_line_or_cable(way) && !self.is_related_to_power(way.id))
            .map(|way| Prim::Way(way.id))
            .collect();
        if unrelated.is_empty() {
            return;
        }
        if let Some(entry) = self
            .bad_connections
            .iter_mut()
            .find(|(node, _)| *node == id)
        {
            for way in unrelated {
                if !entry.1.contains(&way) {
                    entry.1.push(way);
                }
            }
        } else {
            self.bad_connections.push((id, unrelated));
        }
    }

    fn visit_way(&mut self, id: i64) {
        let Some(way) = self.ds.way(id) else {
            return;
        };
        if is_power_line(way)
            && !way.tags.contains_key("line")
            && way.tags.get("location") != Some("underground")
        {
            if !self.found_power_lines.contains(&id) {
                self.found_power_lines.push(id);
            }
        } else if way.is_closed() && is_power_station_tags(&way.tags) {
            self.power_stations.push(Prim::Way(id));
        } else if concerns_water_area(&way.tags) {
            self.add_water_way_segments(way);
        }
    }

    fn visit_relation(&mut self, id: i64) {
        let Some(relation) = self.ds.relation(id) else {
            return;
        };
        let multipolygon = matches!(
            relation.tags.get("type"),
            Some("multipolygon") | Some("boundary")
        );
        if multipolygon && is_power_station_tags(&relation.tags) {
            self.power_stations.push(Prim::Relation(id));
        } else if concerns_water_area(&relation.tags) {
            for (kind, member, _) in &relation.members {
                if kind == "way"
                    && let Some(way) = self.ds.way(*member)
                {
                    self.add_water_way_segments(way);
                }
            }
        }
    }

    fn add_water_way_segments(&mut self, way: &Way) {
        for pair in way.nodes.windows(2) {
            if self.coords(pair[0]).is_some() && self.coords(pair[1]).is_some() {
                self.water_segments.push(WaterSegment {
                    first: pair[0],
                    second: pair[1],
                });
            }
        }
    }

    fn end_test(&mut self) -> Vec<TestError> {
        let mut errors = Vec::new();
        let power_lines = self.found_power_lines.clone();
        for way in power_lines {
            self.powerline_checks(way);
        }
        let code = java_string_hash(TEST_CLASS);

        let missing_tags = self.missing_tags.clone();
        for (node, ways) in missing_tags {
            if self.is_in_power_station(node) {
                continue;
            }
            let mut primitives = vec![Prim::Node(node)];
            primitives.extend(ways.iter().map(|way| Prim::Way(*way)));
            errors.push(TestError {
                message: "missing tag".to_string(),
                description: Some("node without power=*".to_string()),
                code,
                fixable: false,
                fix: None,
                severity: Severity::Warning,
                test: TEST_NAME,
                primitives,
                highlighted: vec![Prim::Node(node)],
                highlighted_segments: Vec::new(),
            });
        }

        for (node, ways) in &self.bad_connections {
            let mut primitives = vec![Prim::Node(*node)];
            primitives.extend(ways.iter().copied());
            errors.push(TestError {
                message: "Node connects a power line or cable with an object which is not related to the power infrastructure".to_string(),
                description: None,
                code,
                fixable: false,
                fix: None,
                severity: Severity::Warning,
                test: TEST_NAME,
                primitives,
                highlighted: vec![Prim::Node(*node)],
                highlighted_segments: Vec::new(),
            });
        }

        for segment in &self.missing_nodes {
            errors.push(TestError {
                message: "Possibly missing line support node within power line".to_string(),
                description: None,
                code,
                fixable: false,
                fix: None,
                severity: Severity::Warning,
                test: TEST_NAME,
                primitives: vec![Prim::Node(segment.first), Prim::Node(segment.second)],
                highlighted: Vec::new(),
                highlighted_segments: vec![*segment],
            });
        }

        for primitive in &self.ref_discontinuities {
            if matches!(primitive, Prim::Way(_)) {
                errors.push(simple_error("Mixed reference numbering", *primitive, code));
            }
        }

        const DISCONTINUITY_MESSAGE: &str =
            "Reference numbering don't match majority of way's nodes";
        for primitive in &self.ref_discontinuities {
            if matches!(primitive, Prim::Node(_)) {
                errors.push(simple_error(DISCONTINUITY_MESSAGE, *primitive, code));
            }
        }
        for nodes in &self.segment_ref_discontinuities {
            let mut primitives: Vec<Prim> = nodes.iter().map(|node| Prim::Node(*node)).collect();
            primitives.dedup();
            errors.push(TestError {
                message: DISCONTINUITY_MESSAGE.to_string(),
                description: None,
                code,
                fixable: false,
                fix: None,
                severity: Severity::Warning,
                test: TEST_NAME,
                primitives,
                highlighted: Vec::new(),
                highlighted_segments: Vec::new(),
            });
        }

        for way in &self.wrong_line_type {
            errors.push(simple_error(
                "Possibly wrong power line type used",
                Prim::Way(*way),
                code,
            ));
        }
        errors
    }

    fn powerline_checks(&mut self, way_id: i64) {
        let Some(way) = self.ds.way(way_id) else {
            return;
        };
        if way.nodes.len() < 2 {
            return;
        }
        let segment_count = way.nodes.len() - 1;
        let lengths = self.segment_lengths(way);
        let total: f64 = lengths.iter().sum();
        let mean = total / segment_count as f64;
        let std_dev = standard_deviation(&lengths, mean);
        let is_continues_as_minor = self.is_continues_as_minor_line(way);
        let (crossing_water_ways, crossing_positions) = self.find_crossings(way);
        let is_crossing_water = !crossing_water_ways.is_empty();
        let mut pole_count = 0;
        let mut tower_count = 0;
        let mut previous = way.nodes.first().copied();
        let mut base_threshold = if way.tags.get(POWER) == Some("line") {
            1.6
        } else {
            1.8
        };
        if mean / std_dev < HILLY_THRESHOLD {
            base_threshold += HILLY_COMPENSATION;
        }
        for node in &way.nodes {
            if self.is_connected_to_station_line(*node, way_id)
                || self
                    .tags(Prim::Node(*node))
                    .is_some_and(|tags| tags.get(POWER) == Some("connection"))
            {
                previous = Some(*node);
                continue;
            }
            let tagged = self.tags(Prim::Node(*node));
            let tower = is_power_tower(tagged);
            let infrastructure = is_power_infrastructure(tagged);
            let in_area = in_downloaded_area();
            let first_last = way.nodes.first() == Some(node) || way.nodes.last() == Some(node);
            if !tower
                && !infrastructure
                && in_area
                && (!first_last || !is_power_station_tags(tagged.unwrap_or(&Tags::new())))
            {
                if let Some(entry) = self.missing_tags.iter_mut().find(|(n, _)| n == node) {
                    if !entry.1.contains(&way_id) {
                        entry.1.push(way_id);
                    }
                } else {
                    self.missing_tags.push((*node, vec![way_id]));
                }
            }

            let mut segment_len = match (previous, self.coords(*node)) {
                (Some(previous), Some(second)) => match self.coords(previous) {
                    Some(first) => great_circle_distance(first.0, first.1, second.0, second.1),
                    None => 0.0,
                },
                _ => 0.0,
            };
            if is_crossing_water {
                segment_len -= calculate_intersecting_len(
                    previous.and_then(|node| self.coords(node)),
                    &crossing_positions,
                );
            }
            if segment_count > 4
                && segment_len > mean * base_threshold
                && !infrastructure
                && in_area
                && let Some(previous) = previous
            {
                let segment = SegmentRef {
                    way: way_id,
                    first: previous,
                    second: *node,
                };
                if !self.missing_nodes.contains(&segment) {
                    self.missing_nodes.push(segment);
                }
            }

            if tagged.is_some_and(|tags| tags.get(POWER) == Some("pole")) {
                pole_count += 1;
            } else if tagged
                .is_some_and(|tags| matches!(tags.get(POWER), Some("tower") | Some("portal")))
            {
                tower_count += 1;
            }
            previous = Some(*node);
        }

        let mut node_discontinuities = Vec::new();
        let mut segment_discontinuities = Vec::new();
        if detect_discontinuity(
            self.ds,
            way,
            &mut node_discontinuities,
            &mut segment_discontinuities,
        ) {
            self.ref_discontinuities.push(Prim::Way(way_id));
        }
        for node in node_discontinuities {
            if !self.ref_discontinuities.contains(&node) {
                self.ref_discontinuities.push(node);
            }
        }
        for nodes in segment_discontinuities {
            self.segment_ref_discontinuities.push(nodes);
        }

        let wrong_type = ((pole_count > tower_count && way.tags.get(POWER) == Some("line"))
            || (pole_count < tower_count
                && way.tags.get(POWER) == Some(MINOR_LINE)
                && !is_crossing_water
                && !is_continues_as_minor))
            && in_downloaded_area();
        if wrong_type && !self.wrong_line_type.contains(&way_id) {
            self.wrong_line_type.push(way_id);
        }
    }

    fn segment_lengths(&self, way: &Way) -> Vec<f64> {
        way.nodes
            .windows(2)
            .filter_map(|pair| {
                let first = self.coords(pair[0])?;
                let second = self.coords(pair[1])?;
                Some(great_circle_distance(first.0, first.1, second.0, second.1))
            })
            .collect()
    }

    fn is_related_to_power(&self, way_id: i64) -> bool {
        let Some(way) = self.ds.way(way_id) else {
            return false;
        };
        if way.tags.contains_key(POWER) || way.tags.contains_key(BUILDING) {
            return true;
        }
        for relation in &self.ds.relations {
            if relation
                .members
                .iter()
                .any(|(kind, id, _)| kind == "way" && *id == way_id)
            {
                let multipolygon = matches!(
                    relation.tags.get("type"),
                    Some("multipolygon") | Some("boundary")
                );
                if multipolygon
                    && (relation.tags.contains_key(POWER) || relation.tags.contains_key(BUILDING))
                {
                    return true;
                }
            }
        }
        false
    }

    fn is_connected_to_station_line(&self, node: i64, way: i64) -> bool {
        self.referrer_ways(node).iter().any(|candidate| {
            candidate.id != way && is_power_line(candidate) && candidate.tags.contains_key("line")
        })
    }

    fn is_continues_as_minor_line(&self, way: &Way) -> bool {
        let ends = [way.nodes.first(), way.nodes.last()];
        ends.iter().flatten().any(|node| {
            self.referrer_ways(**node).iter().any(|candidate| {
                candidate.id != way.id && candidate.tags.get(POWER) == Some(MINOR_LINE)
            })
        })
    }

    fn find_crossings(&self, way: &Way) -> (HashSet<i64>, Vec<(f64, f64)>) {
        let mut crossing_ways = HashSet::new();
        let mut positions: Vec<(f64, f64)> = Vec::new();
        let projection = crate::validate::crossing_ways::projection();
        for pair in way.nodes.windows(2) {
            let (Some(first), Some(second)) = (self.coords(pair[0]), self.coords(pair[1])) else {
                continue;
            };
            let a1 = projection.latlon2east_north(first.0, first.1);
            let a2 = projection.latlon2east_north(second.0, second.1);
            for segment in &self.water_segments {
                let (Some(third), Some(fourth)) =
                    (self.coords(segment.first), self.coords(segment.second))
                else {
                    continue;
                };
                let b1 = projection.latlon2east_north(third.0, third.1);
                let b2 = projection.latlon2east_north(fourth.0, fourth.1);
                if let Some(point) = segment_intersection(a1, a2, b1, b2, &projection) {
                    crossing_ways.insert(way.id);
                    if !positions.contains(&point) {
                        positions.push(point);
                    }
                }
            }
        }
        (crossing_ways, positions)
    }

    fn is_in_power_station(&self, node: i64) -> bool {
        let Some(node) = self.ds.node(node) else {
            return false;
        };
        for station in &self.power_stations {
            match station {
                Prim::Way(id) => {
                    if let Some(way) = self.ds.way(*id)
                        && point_in_nodes(node.lat, node.lon, &way.nodes, self.ds)
                    {
                        return true;
                    }
                }
                Prim::Relation(id) => {
                    if let Some(relation) = self.ds.relation(*id) {
                        for (kind, member, _) in &relation.members {
                            if kind == "way"
                                && let Some(way) = self.ds.way(*member)
                                && point_in_nodes(node.lat, node.lon, &way.nodes, self.ds)
                            {
                                return true;
                            }
                        }
                    }
                }
                Prim::Node(_) => {}
            }
        }
        false
    }
}

fn in_downloaded_area() -> bool {
    // See the module comment: the CLI's file data set has no source bounds, which the
    // original treats as unrestricted for this check.
    true
}

fn simple_error(message: &str, primitive: Prim, code: i32) -> TestError {
    TestError {
        message: message.to_string(),
        description: None,
        code,
        fixable: false,
        fix: None,
        severity: Severity::Warning,
        test: TEST_NAME,
        primitives: vec![primitive],
        highlighted: Vec::new(),
        highlighted_segments: Vec::new(),
    }
}

fn has_tag(tags: Option<&Tags>, key: &str, values: &[&str]) -> bool {
    tags.and_then(|tags| tags.get(key))
        .is_some_and(|value| values.contains(&value))
}

fn is_power_line(way: &Way) -> bool {
    has_tag(Some(&way.tags), POWER, POWER_LINE_TAGS)
}

fn is_power_line_or_cable(way: &Way) -> bool {
    has_tag(Some(&way.tags), POWER, POWER_LINE_OR_CABLE_TAGS)
}

fn is_power_station_tags(tags: &Tags) -> bool {
    has_tag(Some(tags), POWER, POWER_STATION_TAGS)
        || has_tag(Some(tags), BUILDING, BUILDING_STATION_TAGS)
}

fn is_power_tower(tags: Option<&Tags>) -> bool {
    has_tag(tags, POWER, POWER_TOWER_TAGS)
}

fn is_power_infrastructure(tags: Option<&Tags>) -> bool {
    has_tag(tags, POWER, POWER_INFRASTRUCTURE_TAGS)
}

fn concerns_water_area(tags: &Tags) -> bool {
    matches!(tags.get("water"), Some("river") | Some("lake"))
        || tags.contains_key("waterway")
        || tags.get("natural") == Some("coastline")
}

fn standard_deviation(values: &[f64], mean: f64) -> f64 {
    if values.len() < 2 {
        return -1.0;
    }
    let sum: f64 = values.iter().map(|value| (value - mean).powi(2)).sum();
    (sum / values.len() as f64).sqrt()
}

fn calculate_intersecting_len(reference: Option<(f64, f64)>, positions: &[(f64, f64)]) -> f64 {
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    if let Some(reference) = reference {
        for position in positions {
            let distance = great_circle_distance(reference.0, reference.1, position.0, position.1);
            min = min.min(distance);
            max = max.max(distance);
        }
    }
    max - min
}

/// The intersection point of two segments in projected space, converted back to lat/lon.
fn segment_intersection(
    a1: (f64, f64),
    a2: (f64, f64),
    b1: (f64, f64),
    b2: (f64, f64),
    projection: &crate::proj::Projection,
) -> Option<(f64, f64)> {
    let d1 = (a2.0 - a1.0, a2.1 - a1.1);
    let d2 = (b2.0 - b1.0, b2.1 - b1.1);
    let denominator = d1.0 * d2.1 - d1.1 * d2.0;
    if denominator.abs() < 1e-12 {
        return None;
    }
    let diff = (b1.0 - a1.0, b1.1 - a1.1);
    let t = (diff.0 * d2.1 - diff.1 * d2.0) / denominator;
    let u = (diff.0 * d1.1 - diff.1 * d1.0) / denominator;
    if !(0.0..=1.0).contains(&t) || !(0.0..=1.0).contains(&u) {
        return None;
    }
    let east = a1.0 + t * d1.0;
    let north = a1.1 + t * d1.1;
    Some(projection.east_north2latlon(east, north))
}

/// `Geometry.nodeInsidePolygon`: even-odd point-in-polygon over a node ring.
fn point_in_nodes(lat: f64, lon: f64, nodes: &[i64], ds: &DataSet) -> bool {
    let mut inside = false;
    for pair in nodes.windows(2) {
        let (Some(a), Some(b)) = (ds.node(pair[0]), ds.node(pair[1])) else {
            continue;
        };
        if (a.lat > lat) != (b.lat > lat)
            && lon < (b.lon - a.lon) * (lat - a.lat) / (b.lat - a.lat) + a.lon
        {
            inside = !inside;
        }
    }
    inside
}

// ---------------------------------------------------------------------------------------
// Reference numbering
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum NumberingDirection {
    None,
    Same,
    Opposite,
}

#[derive(Clone, Debug)]
struct SegmentInfo {
    start_index: usize,
    start_ref: i64,
    length: i64,
    direction: NumberingDirection,
}

impl SegmentInfo {
    fn new(start_index: usize, length: i64, reference: i64, direction: NumberingDirection) -> Self {
        let start_ref = if direction == NumberingDirection::Same {
            reference - length
        } else {
            reference + length
        };
        SegmentInfo {
            start_index,
            start_ref,
            length,
            direction,
        }
    }
}

/// `PowerLines.detectDiscontinuity`.
fn detect_discontinuity(
    ds: &DataSet,
    way: &Way,
    node_discontinuities: &mut Vec<Prim>,
    segment_discontinuities: &mut Vec<Vec<i64>>,
) -> bool {
    let segments = ref_segments(ds, way);
    let reference = longest_segment(&segments);
    let Some(reference) = reference else {
        return !segments.is_empty();
    };
    for segment in &segments {
        if !is_segment_align(&reference, segment) {
            if reference.length == 0 {
                return true;
            }
            if segment.length == 0 {
                if let Some(node) = way.nodes.get(segment.start_index) {
                    node_discontinuities.push(Prim::Node(*node));
                }
            } else {
                let nodes: Vec<i64> = way.nodes
                    [segment.start_index..=(segment.start_index + segment.length as usize)]
                    .to_vec();
                segment_discontinuities.push(nodes);
            }
        }
    }
    false
}

fn is_segment_align(reference: &SegmentInfo, candidate: &SegmentInfo) -> bool {
    if reference.direction == NumberingDirection::None
        || reference.direction == candidate.direction
        || candidate.direction == NumberingDirection::None
    {
        (candidate.start_index as i64 - reference.start_index as i64).abs()
            == (candidate.start_ref - reference.start_ref).abs()
    } else {
        false
    }
}

/// `PowerLines.RefChecker`: continuous ref=* segments of a way, ignoring the first and
/// last node (they can be connection nodes with a different numbering).
fn ref_segments(ds: &DataSet, way: &Way) -> Vec<SegmentInfo> {
    struct State {
        segments: Vec<SegmentInfo>,
        direction: NumberingDirection,
        start_index: Option<usize>,
        previous_ref: Option<i64>,
    }
    impl State {
        fn maintain(&mut self, reference: Option<i64>, index: usize) {
            match (self.previous_ref, reference) {
                (None, Some(_)) => self.start_index = Some(index),
                (Some(previous), None) => {
                    let start = self.start_index.unwrap_or(0);
                    self.segments.push(SegmentInfo::new(
                        start,
                        index as i64 - 1 - start as i64,
                        previous,
                        self.direction,
                    ));
                    self.direction = NumberingDirection::None;
                }
                (Some(previous), Some(reference)) => {
                    if (reference - previous).abs() != 1 {
                        let start = self.start_index.unwrap_or(0);
                        self.segments.push(SegmentInfo::new(
                            start,
                            index as i64 - 1 - start as i64,
                            previous,
                            self.direction,
                        ));
                        self.start_index = Some(index);
                        self.previous_ref = Some(reference);
                    }
                    self.direction =
                        detect_direction(reference, self.previous_ref.unwrap_or(reference));
                }
                (None, None) => {}
            }
            self.previous_ref = reference;
        }
    }

    let mut state = State {
        segments: Vec::new(),
        direction: NumberingDirection::None,
        start_index: None,
        previous_ref: None,
    };
    for (index, &node_id) in way
        .nodes
        .iter()
        .enumerate()
        .take(way.nodes.len().saturating_sub(1))
        .skip(1)
    {
        let Some(node) = ds.node(node_id) else {
            continue;
        };
        if !is_power_tower(Some(&node.tags)) {
            continue;
        }
        state.maintain(parse_ref(node.tags.get("ref")), index);
    }
    state.maintain(None, way.nodes.len().saturating_sub(1));
    state.segments
}

/// `Integer.parseInt`, null for anything that is not an integer.
fn parse_ref(value: Option<&str>) -> Option<i64> {
    value?.parse::<i32>().ok().map(i64::from)
}

/// `PowerLines.RefChecker.detectDirection`.
fn detect_direction(reference: i64, previous: i64) -> NumberingDirection {
    if reference > previous {
        NumberingDirection::Same
    } else if reference < previous {
        NumberingDirection::Opposite
    } else {
        NumberingDirection::None
    }
}

/// `PowerLines.RefChecker.getLongestSegment`.
fn longest_segment(segments: &[SegmentInfo]) -> Option<SegmentInfo> {
    let mut directions = HashSet::new();
    let mut longest_length = -1;
    let mut counter = 0;
    let mut longest: Option<SegmentInfo> = None;
    for segment in segments {
        if segment.length > longest_length {
            longest_length = segment.length;
            longest = Some(segment.clone());
            counter = 0;
            directions.clear();
            directions.insert(segment.direction as u8);
        } else if segment.length == longest_length {
            counter += 1;
            directions.insert(segment.direction as u8);
        }
    }
    if counter > 0 && directions.len() > 1 {
        return None;
    }
    longest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::{Node, Relation, Tags, Way};

    fn tag(key: &str, value: &str) -> Tags {
        let mut tags = Tags::new();
        tags.put(key, value);
        tags
    }

    fn add_node(ds: &mut DataSet, id: i64, lat: f64, lon: f64, tags: Tags) {
        ds.nodes.push(Node { id, lat, lon, tags });
    }

    fn add_way(ds: &mut DataSet, id: i64, nodes: Vec<i64>, tags: Tags) {
        ds.ways.push(Way { id, nodes, tags });
    }

    fn messages(errors: &[TestError]) -> Vec<&str> {
        errors.iter().map(|error| error.message.as_str()).collect()
    }

    #[test]
    fn no_break_in_line() {
        let mut ds = DataSet::default();
        let mut nodes = Vec::new();
        for i in 0..10 {
            let id = i + 1;
            add_node(&mut ds, id, 0.0, 0.001 * i as f64, tag("power", "tower"));
            nodes.push(id);
        }
        add_way(&mut ds, 100, nodes, tag("power", "line"));
        let errors = run(&ds);
        assert!(errors.is_empty(), "{:?}", messages(&errors));
    }

    #[test]
    fn break_in_line() {
        let mut ds = DataSet::default();
        let mut nodes = Vec::new();
        for i in 0..10 {
            if i == 4 || i == 5 {
                continue;
            }
            let id = i + 1;
            add_node(&mut ds, id, 0.0, 0.001 * i as f64, tag("power", "tower"));
            nodes.push(id);
        }
        add_way(&mut ds, 100, nodes, tag("power", "line"));
        let errors = run(&ds);
        assert!(
            errors.iter().any(
                |error| error.message == "Possibly missing line support node within power line"
            ),
            "{:?}",
            messages(&errors)
        );
    }

    #[test]
    fn connection_and_ref_in_line() {
        let mut ds = DataSet::default();
        let mut nodes = Vec::new();
        let mut connection_count = 0;
        for i in 0..10 {
            let id = i + 1;
            let mut tags = tag("power", "tower");
            tags.put("ref", i.to_string());
            if i == 4 || i == 5 {
                tags.put("power", "connection");
                connection_count += 1;
            }
            if i > 5 {
                tags.put("ref", (i - connection_count).to_string());
            }
            add_node(&mut ds, id, 0.0, 0.001 * i as f64, tags);
            nodes.push(id);
        }
        add_way(&mut ds, 100, nodes, tag("power", "line"));
        let errors = run(&ds);
        assert!(errors.is_empty(), "{:?}", messages(&errors));
    }

    #[test]
    fn ref_discontinuity_in_line() {
        let mut ds = DataSet::default();
        let mut nodes = Vec::new();
        for i in 0..10 {
            let id = i + 1;
            let mut tags = tag("power", "tower");
            tags.put(
                "ref",
                if i < 4 {
                    (i + 1).to_string()
                } else {
                    i.to_string()
                },
            );
            add_node(&mut ds, id, 0.0, 0.001 * i as f64, tags);
            nodes.push(id);
        }
        add_way(&mut ds, 100, nodes, tag("power", "minor_line"));
        let errors = run(&ds);
        assert!(!errors.is_empty());
    }

    #[test]
    fn powerline_crossing_ocean_is_not_reported() {
        let mut ds = DataSet::default();
        let power_nodes = [
            (52.6759313, 8.3845078),
            (52.6759857, 8.3898977),
            (52.6759857, 8.3949282),
            (52.6758768, 8.3978927),
            (52.6759313, 8.4322981),
            (52.6759857, 8.4419999),
            (52.6758768, 8.4488271),
        ];
        let mut nodes = Vec::new();
        for (index, (lat, lon)) in power_nodes.iter().enumerate() {
            let id = index as i64 + 1;
            add_node(&mut ds, id, *lat, *lon, tag("power", "tower"));
            nodes.push(id);
        }
        add_way(&mut ds, 100, nodes, tag("power", "line"));
        let coast_nodes = [
            (52.6813231, 8.4253811),
            (52.6684687, 8.4254709),
            (52.6680328, 8.4033724),
            (52.6838282, 8.4070555),
        ];
        let mut coast = Vec::new();
        for (index, (lat, lon)) in coast_nodes.iter().enumerate() {
            let id = index as i64 + 100;
            add_node(&mut ds, id, *lat, *lon, Tags::new());
            coast.push(id);
        }
        add_way(&mut ds, 101, coast, tag("natural", "coastline"));
        let errors = run(&ds);
        assert!(errors.is_empty(), "{:?}", messages(&errors));
    }

    #[test]
    fn incomplete_water_relation_does_not_panic() {
        let mut ds = DataSet::default();
        add_node(&mut ds, 1, 0.0, 0.0, Tags::new());
        add_node(&mut ds, 2, 0.0, 0.001, Tags::new());
        add_way(&mut ds, 10, vec![1, 2], Tags::new());
        let mut tags = Tags::new();
        tags.put("natural", "water");
        tags.put("water", "river");
        ds.relations.push(Relation {
            id: 20,
            members: vec![("way".to_string(), 10, String::new())],
            tags,
        });
        let _ = run(&ds);
    }

    #[test]
    fn shared_node_reports_support_and_connection_with_parent_ways() {
        let mut ds = DataSet::default();
        add_node(&mut ds, 1, 0.0, 0.0, Tags::new());
        add_node(&mut ds, 2, 0.1, 0.0, Tags::new());
        add_node(&mut ds, 3, 0.0, 0.1, tag("power", "tower"));
        add_way(&mut ds, 10, vec![1, 2], tag("highway", "unclassified"));
        add_way(&mut ds, 11, vec![1, 3], tag("power", "line"));
        let errors = run(&ds);
        let support = errors
            .iter()
            .find(|error| error.message == "missing tag")
            .expect("support error");
        assert!(support.primitives.contains(&Prim::Node(1)));
        assert!(support.primitives.contains(&Prim::Way(11)));
        let connection = errors
            .iter()
            .find(|error| error.message.starts_with("Node connects a power line"))
            .expect("connection error");
        assert!(connection.primitives.contains(&Prim::Node(1)));
        assert!(connection.primitives.contains(&Prim::Way(10)));
    }
}
