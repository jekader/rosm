//! Port of `org.openstreetmap.josm.data.validation.tests.Addresses`.
//!
//! Checks house numbers without a street, duplicate addresses, associatedStreet
//! relation problems (duplicate numbers, street-name mismatches, houses too far from
//! the street) and obsolete associatedStreet relations. The obsolete check needs
//! `Territories` (country boundaries), which is not ported: it only reports when the
//! members lie in Germany, and the fixture stays outside it.

use std::collections::{HashMap, HashSet};

use crate::osm::{DataSet, Tags};
use crate::validate::{
    Prim, Severity, TestError, great_circle_distance, java_hash_order, java_long_hash,
    java_string_hash,
};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.Addresses";
const TEST_NAME: &str = "Addresses";

const ADDR_HOUSE_NUMBER: &str = "addr:housenumber";
const ADDR_INTERPOLATION: &str = "addr:interpolation";
const ADDR_NEIGHBOURHOOD: &str = "addr:neighbourhood";
const ADDR_PLACE: &str = "addr:place";
const ADDR_STREET: &str = "addr:street";
const ADDR_SUBURB: &str = "addr:suburb";
const ADDR_CITY: &str = "addr:city";
const ADDR_UNIT: &str = "addr:unit";
const ADDR_FLATS: &str = "addr:flats";
const ADDR_HOUSE_NAME: &str = "addr:housename";
const ADDR_POSTCODE: &str = "addr:postcode";
const ASSOCIATED_STREET: &str = "associatedStreet";
const NAME_TAG: &str = "name";
const HOUSE: &str = "house";
const STREET: &str = "street";

/// `validator.addresses.max_duplicate_distance` default, in metres.
const MAX_DUPLICATE_DISTANCE: f64 = 200.0;
/// `validator.addresses.max_street_distance` default, in metres.
const MAX_STREET_DISTANCE: f64 = 200.0;

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut state = State::new(ds);
    let mut errors = Vec::new();
    // `DataSet.allPrimitives()`: nodes, then ways, then relations.
    let primitives: Vec<Prim> = ds
        .nodes
        .iter()
        .map(|node| Prim::Node(node.id))
        .chain(ds.ways.iter().map(|way| Prim::Way(way.id)))
        .chain(
            ds.relations
                .iter()
                .map(|relation| Prim::Relation(relation.id)),
        )
        .collect();
    for primitive in primitives {
        state.visit(primitive, &mut errors);
    }
    errors
}

struct State<'a> {
    ds: &'a DataSet,
    /// `knownAddresses`: simplified address -> primitives carrying it, in visit order.
    known_addresses: HashMap<String, Vec<Prim>>,
    ignored_addresses: HashSet<String>,
    /// `PREF_INCLUDE_BLDG_POI` default (false in the CLI).
    include_bldg_and_poi: bool,
}

impl<'a> State<'a> {
    fn new(ds: &'a DataSet) -> Self {
        let mut state = Self {
            ds,
            known_addresses: HashMap::new(),
            ignored_addresses: HashSet::new(),
            include_bldg_and_poi: false,
        };
        state.init_address_map();
        state
    }

    /// `initAddressMap`, run eagerly over every primitive (the original runs it on the
    /// first visited primitive, which sees the same data set).
    fn init_address_map(&mut self) {
        for p in all_primitives(self.ds) {
            if matches!(p, Prim::Node(_)) && has_key(self.ds, p, &[ADDR_UNIT, ADDR_FLATS]) {
                for r in referrers(self.ds, p) {
                    if has_address(self.ds, r) {
                        // ignore addresses of buildings connected to addr:unit nodes
                        for simplified in simplified_addresses(self.ds, r) {
                            if self.ignored_addresses.insert(simplified.clone()) {
                                // first time seen: ignore it
                            } else {
                                self.known_addresses.remove(&simplified);
                            }
                        }
                    }
                }
            }
            if has_address(self.ds, p) {
                self.collect_address(p);
            }
        }
    }

    fn collect_address(&mut self, p: Prim) {
        if self.include_bldg_and_poi || !is_poi(self.ds, p) {
            for simplified in simplified_addresses(self.ds, p) {
                if !self.ignored_addresses.contains(&simplified) {
                    self.known_addresses.entry(simplified).or_default().push(p);
                }
            }
        }
    }

    fn visit(&mut self, p: Prim, errors: &mut Vec<TestError>) {
        self.check_house_numbers_without_street(p, errors);
        self.check_for_duplicate(p, errors);
        if let Prim::Relation(id) = p {
            let is_street_relation = self
                .ds
                .relation(id)
                .is_some_and(|relation| relation.tags.get("type") == Some(ASSOCIATED_STREET));
            if is_street_relation {
                self.check_if_obsolete(p, errors);
                self.check_associated_street(p, errors);
            }
        }
    }

    /// `checkHouseNumbersWithoutStreet`.
    fn check_house_numbers_without_street(&mut self, p: Prim, errors: &mut Vec<TestError>) {
        if has_key(self.ds, p, &[ADDR_HOUSE_NUMBER])
            && !has_key(self.ds, p, &[ADDR_STREET, ADDR_PLACE, ADDR_NEIGHBOURHOOD])
            && self.get_and_check_associated_streets(p, errors).is_empty()
            && !way_referrers(self.ds, p).into_iter().any(|w| {
                has_key(self.ds, w, &[ADDR_INTERPOLATION]) && has_key(self.ds, w, &[ADDR_STREET])
            })
        {
            errors.push(self.error(
                Severity::Warning,
                "House number without street",
                None,
                vec![p],
            ));
        }
    }

    /// `getAndCheckAssociatedStreets`.
    fn get_and_check_associated_streets(&self, p: Prim, errors: &mut Vec<TestError>) -> Vec<Prim> {
        let list: Vec<Prim> = relation_referrers(self.ds, p)
            .into_iter()
            .filter(|relation| tags(self.ds, *relation).get("type") == Some(ASSOCIATED_STREET))
            .collect();
        if list.len() > 1 {
            let name = tags(self.ds, list[0]).get(NAME_TAG);
            let level = match name {
                None => Severity::Warning,
                Some(name) => {
                    let same = list
                        .iter()
                        .filter(|relation| tags(self.ds, **relation).get(NAME_TAG) == Some(name))
                        .count();
                    if same < list.len() {
                        Severity::Warning
                    } else {
                        Severity::Other
                    }
                }
            };
            let mut primitives = vec![p];
            primitives.extend(list.iter().copied());
            errors.push(self.error(
                level,
                "Multiple associatedStreet relations",
                None,
                primitives,
            ));
        }
        list
    }

    /// `checkForDuplicate`: reports duplicates of `p` already in the address map.
    fn check_for_duplicate(&mut self, p: Prim, errors: &mut Vec<TestError>) {
        if (self.include_bldg_and_poi || !is_poi(self.ds, p)) && has_address(self.ds, p) {
            let mut result = Vec::new();
            for simplified in simplified_addresses(self.ds, p) {
                if self.ignored_addresses.contains(&simplified)
                    || !self.known_addresses.contains_key(&simplified)
                {
                    continue;
                }
                let candidates = self.known_addresses[&simplified].clone();
                for p2 in candidates {
                    if p == p2 {
                        continue;
                    }
                    let city1 = get(self.ds, p, ADDR_CITY);
                    let city2 = get(self.ds, p2, ADDR_CITY);
                    let name1 = get(self.ds, p, NAME_TAG);
                    let name2 = get(self.ds, p2, NAME_TAG);
                    let distance = get_distance(self.ds, p, p2);
                    let mut severity;
                    if city1.is_some() && city2.is_some() {
                        if city1 == city2 {
                            let postcode_ok = !has_key(self.ds, p, &[ADDR_POSTCODE])
                                || !has_key(self.ds, p2, &[ADDR_POSTCODE])
                                || get(self.ds, p, ADDR_POSTCODE)
                                    == get(self.ds, p2, ADDR_POSTCODE);
                            let suburb_ok = !has_key(self.ds, p, &[ADDR_SUBURB])
                                || !has_key(self.ds, p2, &[ADDR_SUBURB])
                                || get(self.ds, p, ADDR_SUBURB) == get(self.ds, p2, ADDR_SUBURB);
                            severity = if postcode_ok && suburb_ok {
                                Severity::Warning
                            } else {
                                Severity::Other
                            };
                        } else if distance < MAX_DUPLICATE_DISTANCE {
                            severity = Severity::Other;
                        } else {
                            continue;
                        }
                    } else if (has_key(self.ds, p, &[ADDR_POSTCODE])
                        && has_key(self.ds, p2, &[ADDR_POSTCODE])
                        && get(self.ds, p, ADDR_POSTCODE) == get(self.ds, p2, ADDR_POSTCODE))
                        || distance < MAX_DUPLICATE_DISTANCE
                    {
                        severity = Severity::Warning;
                    } else {
                        severity = Severity::Other;
                    }
                    if severity == Severity::Warning && name1 != name2 {
                        severity = Severity::Other;
                    }
                    let description =
                        format!("'{simplified}' ({}m)", format_java_int(distance as i64));
                    result.push(self.error(
                        severity,
                        "Duplicate house numbers",
                        Some(&description),
                        vec![p, p2],
                    ));
                }
                // otherwise every warning would be reported twice
                if let Some(list) = self.known_addresses.get_mut(&simplified) {
                    list.retain(|primitive| *primitive != p);
                }
            }
            errors.extend(result);
        }
    }

    /// The associatedStreet part of `visit(Relation)`.
    fn check_associated_street(&mut self, p: Prim, errors: &mut Vec<TestError>) {
        let Prim::Relation(id) = p else { return };
        let Some(relation) = self.ds.relation(id) else {
            return;
        };
        let relation_name = relation.tags.get(NAME_TAG).map(str::to_string);
        // House number -> members, in insertion order (iterated in hash order below).
        let mut map: Vec<(String, Vec<Prim>)> = Vec::new();
        let mut wrong_street_names: Vec<Prim> = Vec::new();
        let mut houses: Vec<Prim> = Vec::new();
        let mut street: Vec<Prim> = Vec::new();
        for (kind, id, role) in &relation.members {
            let Some(member) = prim_from_member(self.ds, kind, *id) else {
                continue;
            };
            if role == HOUSE {
                houses.push(member);
                if let Some(number) = get(self.ds, member, ADDR_HOUSE_NUMBER) {
                    let number = number.trim().to_uppercase();
                    match map.iter_mut().find(|(key, _)| *key == number) {
                        Some((_, list)) => list.push(member),
                        None => map.push((number, vec![member])),
                    }
                }
                if relation_name.is_some()
                    && has_key(self.ds, member, &[ADDR_STREET])
                    && relation_name.as_deref() != get(self.ds, member, ADDR_STREET)
                {
                    if wrong_street_names.is_empty() {
                        wrong_street_names.push(p);
                    }
                    wrong_street_names.push(member);
                }
            } else if role == STREET {
                if kind == "way" {
                    street.push(member);
                }
                if relation_name.is_some()
                    && tags(self.ds, member).get(NAME_TAG).is_some()
                    && relation_name.as_deref() != tags(self.ds, member).get(NAME_TAG)
                {
                    if wrong_street_names.is_empty() {
                        wrong_street_names.push(p);
                    }
                    wrong_street_names.push(member);
                }
            }
        }
        // Report duplicate house numbers (HashMap entry order).
        let keyed: Vec<(String, i32)> = map
            .iter()
            .map(|(key, _)| (key.clone(), java_string_hash(key)))
            .collect();
        for key in java_hash_order(&keyed, 16) {
            let list = &map.iter().find(|(k, _)| *k == key).expect("key").1;
            if list.len() > 1 {
                let description = format!("House number '{key}' duplicated");
                errors.push(self.error(
                    Severity::Warning,
                    "Duplicate house numbers",
                    Some(&description),
                    list.clone(),
                ));
            }
        }
        // Report wrong street names (HashSet order).
        if !wrong_street_names.is_empty() {
            let ordered = hash_ordered_prims(&wrong_street_names);
            errors.push(self.error(
                Severity::Warning,
                "Multiple street names in relation",
                None,
                ordered,
            ));
        }
        // Report addresses too far away.
        if !street.is_empty() {
            for house in hash_ordered_prims(&houses) {
                self.check_distance(house, &street, errors);
            }
        }
    }

    /// `checkDistance`.
    fn check_distance(&self, house: Prim, street: &[Prim], errors: &mut Vec<TestError>) {
        let centroid: Option<(f64, f64)> = match house {
            Prim::Node(id) => self.ds.node(id).map(|node| east_north(node.lat, node.lon)),
            Prim::Way(id) => {
                let Some(way) = self.ds.way(id) else { return };
                if way.tags.contains_key(ADDR_INTERPOLATION) {
                    for node_id in way.nodes.clone() {
                        if self
                            .ds
                            .node(node_id)
                            .is_some_and(|node| node.tags.contains_key(ADDR_HOUSE_NUMBER))
                        {
                            self.check_distance(Prim::Node(node_id), street, errors);
                        }
                    }
                    return;
                }
                let points: Vec<(f64, f64)> = way
                    .nodes
                    .iter()
                    .filter_map(|node_id| self.ds.node(*node_id))
                    .map(|node| east_north(node.lat, node.lon))
                    .collect();
                centroid_en(&points)
            }
            Prim::Relation(_) => return,
        };
        let Some(centroid) = centroid else { return };
        let mut has_incomplete_ways = false;
        for street_part in hash_ordered_prims(street) {
            let Prim::Way(id) = street_part else { continue };
            let Some(way) = self.ds.way(id) else { continue };
            for pair in way.nodes.windows(2) {
                let (Some(a), Some(b)) = (self.ds.node(pair[0]), self.ds.node(pair[1])) else {
                    continue;
                };
                let p1 = east_north(a.lat, a.lon);
                let p2 = east_north(b.lat, b.lon);
                let closest = closest_point_to_segment(p1, p2, centroid);
                if distance(closest, centroid) <= MAX_STREET_DISTANCE {
                    return;
                }
            }
            if !has_incomplete_ways
                && way
                    .nodes
                    .iter()
                    .any(|node_id| self.ds.node(*node_id).is_none())
            {
                has_incomplete_ways = true;
            }
        }
        if has_incomplete_ways {
            return;
        }
        let mut primitives = hash_ordered_prims(street);
        primitives.insert(0, house);
        errors.push(self.error(
            Severity::Warning,
            "House number too far from street",
            None,
            primitives,
        ));
    }

    /// `checkIfObsolete`. `isInWarnCountry` (only Germany) needs the unported
    /// `Territories` data; without it the relation is never reported.
    fn check_if_obsolete(&self, _p: Prim, _errors: &mut Vec<TestError>) {}

    fn error(
        &self,
        severity: Severity,
        message: &str,
        description: Option<&str>,
        primitives: Vec<Prim>,
    ) -> TestError {
        TestError {
            message: message.to_string(),
            description: description.map(str::to_string),
            code: java_string_hash(TEST_CLASS),
            fixable: false,
            fix: None,
            severity,
            test: TEST_NAME,
            primitives,
            highlighted: Vec::new(),
            highlighted_segments: Vec::new(),
        }
    }
}

/// A primitive reference, in the data set.
fn all_primitives(ds: &DataSet) -> Vec<Prim> {
    ds.nodes
        .iter()
        .map(|node| Prim::Node(node.id))
        .chain(ds.ways.iter().map(|way| Prim::Way(way.id)))
        .chain(
            ds.relations
                .iter()
                .map(|relation| Prim::Relation(relation.id)),
        )
        .collect()
}

fn prim_from_member(ds: &DataSet, kind: &str, id: i64) -> Option<Prim> {
    match kind {
        "node" => ds.node(id).map(|_| Prim::Node(id)),
        "way" => ds.way(id).map(|_| Prim::Way(id)),
        "relation" => ds.relation(id).map(|_| Prim::Relation(id)),
        _ => None,
    }
}

fn tags(ds: &DataSet, p: Prim) -> &Tags {
    match p {
        Prim::Node(id) => ds.node(id).map(|node| &node.tags),
        Prim::Way(id) => ds.way(id).map(|way| &way.tags),
        Prim::Relation(id) => ds.relation(id).map(|relation| &relation.tags),
    }
    .expect("primitive is in the data set")
}

fn get<'a>(ds: &'a DataSet, p: Prim, key: &str) -> Option<&'a str> {
    tags(ds, p).get(key)
}

fn has_key(ds: &DataSet, p: Prim, keys: &[&str]) -> bool {
    keys.iter().any(|key| tags(ds, p).contains_key(key))
}

fn has_address(ds: &DataSet, p: Prim) -> bool {
    has_key(ds, p, &[ADDR_HOUSE_NUMBER]) && has_key(ds, p, &[ADDR_STREET, ADDR_PLACE])
}

fn is_poi(ds: &DataSet, p: Prim) -> bool {
    has_key(
        ds,
        p,
        &[
            "shop",
            "amenity",
            "tourism",
            "leisure",
            "emergency",
            "craft",
            "office",
            "name",
        ],
    ) || matches!(tags(ds, p).get("barrier"), Some("entrance") | Some("gate"))
}

/// All primitives referring to `p` (ways containing a node, relations with a member).
fn referrers(ds: &DataSet, p: Prim) -> Vec<Prim> {
    let mut result = Vec::new();
    if let Prim::Node(id) = p {
        for way in &ds.ways {
            if way.nodes.contains(&id) {
                result.push(Prim::Way(way.id));
            }
        }
    }
    for relation in &ds.relations {
        if relation
            .members
            .iter()
            .any(|(kind, member_id, _)| member_kind(p) == kind.as_str() && *member_id == prim_id(p))
        {
            result.push(Prim::Relation(relation.id));
        }
    }
    result
}

fn way_referrers(ds: &DataSet, p: Prim) -> Vec<Prim> {
    referrers(ds, p)
        .into_iter()
        .filter(|r| matches!(r, Prim::Way(_)))
        .collect()
}

fn relation_referrers(ds: &DataSet, p: Prim) -> Vec<Prim> {
    referrers(ds, p)
        .into_iter()
        .filter(|r| matches!(r, Prim::Relation(_)))
        .collect()
}

fn member_kind(p: Prim) -> &'static str {
    match p {
        Prim::Node(_) => "node",
        Prim::Way(_) => "way",
        Prim::Relation(_) => "relation",
    }
}

fn prim_id(p: Prim) -> i64 {
    match p {
        Prim::Node(id) | Prim::Way(id) | Prim::Relation(id) => id,
    }
}

/// `getSimplifiedAddresses`.
fn simplified_addresses(ds: &DataSet, p: Prim) -> Vec<String> {
    let simplified_street_name = if has_key(ds, p, &[ADDR_STREET]) {
        get(ds, p, ADDR_STREET)
    } else {
        get(ds, p, ADDR_PLACE)
    };
    let street = simplified_street_name.unwrap_or("").replace([' ', '-'], "");
    let house_number = get(ds, p, ADDR_HOUSE_NUMBER).unwrap_or("");
    expand_house_number(house_number)
        .into_iter()
        .map(|number| {
            let parts = [
                street.clone(),
                number,
                get(ds, p, ADDR_HOUSE_NAME).unwrap_or("").to_string(),
                get(ds, p, ADDR_UNIT).unwrap_or("").to_string(),
                get(ds, p, ADDR_FLATS).unwrap_or("").to_string(),
            ];
            let joined = parts
                .iter()
                .filter(|part| !part.is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            joined.trim().to_uppercase()
        })
        .collect()
}

/// `expandHouseNumber`: split on `,` and `;`.
fn expand_house_number(house_number: &str) -> Vec<String> {
    house_number.split([',', ';']).map(str::to_string).collect()
}

/// `getDistance`: great-circle distance for two points, bounding-box centres otherwise.
fn get_distance(ds: &DataSet, a: Prim, b: Prim) -> f64 {
    let point = |p: Prim| -> Option<(f64, f64)> {
        match p {
            Prim::Node(id) => ds.node(id).map(|node| (node.lat, node.lon)),
            _ => primitive_bbox(ds, p).map(|bbox| bbox.center()),
        }
    };
    match (point(a), point(b)) {
        (Some((lat1, lon1)), Some((lat2, lon2))) => great_circle_distance(lat1, lon1, lat2, lon2),
        _ => 0.0,
    }
}

#[derive(Clone, Copy)]
struct BBox {
    min_lat: f64,
    min_lon: f64,
    max_lat: f64,
    max_lon: f64,
}

impl BBox {
    fn center(self) -> (f64, f64) {
        (
            (self.min_lat + self.max_lat) / 2.0,
            (self.min_lon + self.max_lon) / 2.0,
        )
    }
}

fn primitive_bbox(ds: &DataSet, p: Prim) -> Option<BBox> {
    let mut bbox: Option<BBox> = None;
    let mut add = |lat: f64, lon: f64| {
        bbox = Some(match bbox {
            None => BBox {
                min_lat: lat,
                min_lon: lon,
                max_lat: lat,
                max_lon: lon,
            },
            Some(b) => BBox {
                min_lat: b.min_lat.min(lat),
                min_lon: b.min_lon.min(lon),
                max_lat: b.max_lat.max(lat),
                max_lon: b.max_lon.max(lon),
            },
        });
    };
    match p {
        Prim::Node(id) => {
            let node = ds.node(id)?;
            add(node.lat, node.lon);
        }
        Prim::Way(id) => {
            let way = ds.way(id)?;
            for node_id in &way.nodes {
                if let Some(node) = ds.node(*node_id) {
                    add(node.lat, node.lon);
                }
            }
        }
        Prim::Relation(id) => {
            let relation = ds.relation(id)?;
            for (kind, member_id, _) in &relation.members {
                if kind != "node" && kind != "way" {
                    continue;
                }
                if let Some(member) = prim_from_member(ds, kind, *member_id)
                    && let Some(member_bbox) = primitive_bbox(ds, member)
                {
                    add(member_bbox.min_lat, member_bbox.min_lon);
                    add(member_bbox.max_lat, member_bbox.max_lon);
                }
            }
        }
    }
    bbox
}

/// `HashSet` iteration order of primitives (`OsmPrimitive.hashCode` = `Long.hashCode(id)`).
fn hash_ordered_prims(primitives: &[Prim]) -> Vec<Prim> {
    let items: Vec<(Prim, i32)> = primitives
        .iter()
        .map(|p| (*p, java_long_hash(prim_id(*p))))
        .collect();
    java_hash_order(&items, 16)
}

fn east_north(lat: f64, lon: f64) -> (f64, f64) {
    let projection = crate::proj::build_projection("+init=epsg:3857").expect("EPSG:3857");
    projection.latlon2east_north(lat, lon)
}

/// `Geometry.getCentroidEN` with the polygon-centroid formula.
fn centroid_en(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    match points.len() {
        0 => None,
        1 => Some(points[0]),
        2 => Some((
            (points[0].0 + points[1].0) / 2.0,
            (points[0].1 + points[1].1) / 2.0,
        )),
        size => {
            let mut area = 0.0;
            let mut north = 0.0;
            let mut east = 0.0;
            for i in 0..size {
                let (x0, y0) = points[i];
                let (x1, y1) = points[(i + 1) % size];
                let k = x0 * y1 - y0 * x1;
                area += k;
                east += k * (x0 + x1);
                north += k * (y0 + y1);
            }
            area *= 3.0;
            if area != 0.0 {
                north /= area;
                east /= area;
            }
            Some((east, north))
        }
    }
}

fn closest_point_to_segment(p1: (f64, f64), p2: (f64, f64), point: (f64, f64)) -> (f64, f64) {
    let ldx = p2.0 - p1.0;
    let ldy = p2.1 - p1.1;
    if ldx == 0.0 && ldy == 0.0 {
        return p1;
    }
    let pdx = point.0 - p1.0;
    let pdy = point.1 - p1.1;
    let offset = (pdx * ldx + pdy * ldy) / (ldx * ldx + ldy * ldy);
    if offset <= 0.0 {
        p1
    } else if offset >= 1.0 {
        p2
    } else {
        (
            (1.0 - offset) * p1.0 + offset * p2.0,
            (1.0 - offset) * p1.1 + offset * p2.1,
        )
    }
}

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// A Java `Integer` formatted by `MessageFormat` with the app's en locale: groups of
/// three digits separated by U+202F NARROW NO-BREAK SPACE.
fn format_java_int(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::new();
    if value < 0 {
        out.push('-');
    }
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push('\u{202f}');
        }
        out.push(digit);
    }
    out
}
