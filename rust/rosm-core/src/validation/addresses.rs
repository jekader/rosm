//! Port of `org.openstreetmap.josm.data.validation.tests.Addresses`.
//!
//! Checks house numbers against their street, duplicate addresses and
//! `associatedStreet` relations. The obsolete-relation check needs JOSM's
//! country-boundary database and is not ported; the POI option is off, like
//! JOSM's default.

use std::collections::{BTreeMap, BTreeSet};

use crate::model::{DataSet, Relation, Tags};

use super::{Primitive, Severity, ValidationError, great_circle_distance};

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

/// JOSM's `validator.addresses.max_duplicate_distance`.
const MAX_DUPLICATE_DISTANCE: f64 = 200.0;
/// JOSM's `validator.addresses.max_street_distance`.
const MAX_STREET_DISTANCE: f64 = 200.0;

pub(super) fn run(data: &DataSet) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let addresses = address_map(data);
    let mut known = addresses.clone();
    for primitive in live_primitives(data) {
        check_house_number_without_street(data, primitive, &mut errors);
        check_for_duplicate(data, primitive, &mut known, &mut errors);
        if let Primitive::Relation(id) = primitive
            && let Some(relation) = data.relation(id)
            && relation.tags.get("type") == Some(ASSOCIATED_STREET)
        {
            check_associated_street(data, relation, &mut errors);
        }
    }
    errors
}

fn live_primitives(data: &DataSet) -> Vec<Primitive> {
    let mut out = Vec::new();
    for node in data.nodes.values().filter(|node| !node.deleted) {
        out.push(Primitive::Node(node.id));
    }
    for way in data.ways.values().filter(|way| !way.deleted) {
        out.push(Primitive::Way(way.id));
    }
    for relation in data.relations.values().filter(|relation| !relation.deleted) {
        out.push(Primitive::Relation(relation.id));
    }
    out
}

fn tags_of(data: &DataSet, primitive: Primitive) -> Option<&Tags> {
    match primitive {
        Primitive::Node(id) => data.node(id).map(|node| &node.tags),
        Primitive::Way(id) => data.way(id).map(|way| &way.tags),
        Primitive::Relation(id) => data.relation(id).map(|relation| &relation.tags),
    }
}

fn has_key(tags: &Tags, keys: &[&str]) -> bool {
    keys.iter().any(|key| tags.get(key).is_some())
}

fn is_poi(tags: &Tags) -> bool {
    has_key(
        tags,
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
    ) || tags
        .get("barrier")
        .is_some_and(|value| value == "entrance" || value == "gate")
}

fn has_address(tags: &Tags) -> bool {
    tags.get(ADDR_HOUSE_NUMBER).is_some() && has_key(tags, &[ADDR_STREET, ADDR_PLACE])
}

/// The primitives that reference `primitive`.
fn referrers(data: &DataSet, primitive: Primitive) -> Vec<Primitive> {
    let (kind, id) = match primitive {
        Primitive::Node(id) => ("node", id),
        Primitive::Way(id) => ("way", id),
        Primitive::Relation(id) => ("relation", id),
    };
    let mut out = Vec::new();
    for way in data.ways.values() {
        if kind == "node" && way.nodes.contains(&id) {
            out.push(Primitive::Way(way.id));
        }
    }
    for relation in data.relations.values() {
        if relation
            .members
            .iter()
            .any(|member| member.kind == kind && member.id == id)
        {
            out.push(Primitive::Relation(relation.id));
        }
    }
    out
}

fn associated_streets(data: &DataSet, primitive: Primitive) -> Vec<i64> {
    referrers(data, primitive)
        .into_iter()
        .filter_map(|referrer| match referrer {
            Primitive::Relation(id)
                if data.relation(id).is_some_and(|relation| {
                    relation.tags.get("type") == Some(ASSOCIATED_STREET)
                }) =>
            {
                Some(id)
            }
            _ => None,
        })
        .collect()
}

fn error(
    message: &str,
    description: Option<String>,
    severity: Severity,
    primitives: Vec<Primitive>,
) -> ValidationError {
    ValidationError::new(TEST_NAME, message, description, severity, primitives)
}

fn check_house_number_without_street(
    data: &DataSet,
    primitive: Primitive,
    errors: &mut Vec<ValidationError>,
) {
    let Some(tags) = tags_of(data, primitive) else {
        return;
    };
    if tags.get(ADDR_HOUSE_NUMBER).is_none()
        || has_key(tags, &[ADDR_STREET, ADDR_PLACE, ADDR_NEIGHBOURHOOD])
    {
        return;
    }
    if !associated_streets(data, primitive).is_empty() {
        return;
    }
    let in_interpolation = referrers(data, primitive)
        .into_iter()
        .any(|referrer| match referrer {
            Primitive::Way(id) => data.way(id).is_some_and(|way| {
                way.tags.get(ADDR_INTERPOLATION).is_some() && way.tags.get(ADDR_STREET).is_some()
            }),
            _ => false,
        });
    if in_interpolation {
        return;
    }
    errors.push(error(
        "House number without street",
        None,
        Severity::Warning,
        vec![primitive],
    ));
}

/// JOSM's `getSimplifiedAddresses`: street without spaces/dashes, house
/// number (expanded on `,` and `;`), house name, unit and flats, uppercased.
fn simplified_addresses(tags: &Tags) -> Vec<String> {
    let Some(street) = tags.get(ADDR_STREET).or_else(|| tags.get(ADDR_PLACE)) else {
        return Vec::new();
    };
    let street: String = street.chars().filter(|c| *c != ' ' && *c != '-').collect();
    let Some(number) = tags.get(ADDR_HOUSE_NUMBER) else {
        return Vec::new();
    };
    number
        .split([',', ';'])
        .map(|part| {
            let mut pieces = vec![street.clone(), part.to_owned()];
            for key in [ADDR_HOUSE_NAME, ADDR_UNIT, ADDR_FLATS] {
                if let Some(value) = tags.get(key) {
                    pieces.push(value.to_owned());
                }
            }
            pieces.join(" ").to_uppercase()
        })
        .collect()
}

/// Every addressed primitive keyed by its simplified address.
fn address_map(data: &DataSet) -> BTreeMap<String, Vec<Primitive>> {
    let mut map: BTreeMap<String, Vec<Primitive>> = BTreeMap::new();
    for primitive in live_primitives(data) {
        let Some(tags) = tags_of(data, primitive) else {
            continue;
        };
        if !has_address(tags) || is_poi(tags) {
            continue;
        }
        for address in simplified_addresses(tags) {
            map.entry(address).or_default().push(primitive);
        }
    }
    map
}

/// The centre of a primitive's bounding box, in lat/lon.
fn center(data: &DataSet, primitive: Primitive) -> Option<(f64, f64)> {
    if let Primitive::Node(id) = primitive {
        let node = data.node(id)?;
        return Some((node.lat, node.lon));
    }
    let mut coords = Vec::new();
    collect_coords(data, primitive, &mut coords, &mut BTreeSet::new());
    if coords.is_empty() {
        return None;
    }
    let (mut min_lat, mut min_lon) = coords[0];
    let (mut max_lat, mut max_lon) = coords[0];
    for (lat, lon) in coords {
        min_lat = min_lat.min(lat);
        min_lon = min_lon.min(lon);
        max_lat = max_lat.max(lat);
        max_lon = max_lon.max(lon);
    }
    Some(((min_lat + max_lat) / 2.0, (min_lon + max_lon) / 2.0))
}

fn collect_coords(
    data: &DataSet,
    primitive: Primitive,
    coords: &mut Vec<(f64, f64)>,
    visited: &mut BTreeSet<(u8, i64)>,
) {
    let key = match primitive {
        Primitive::Node(id) => (0, id),
        Primitive::Way(id) => (1, id),
        Primitive::Relation(id) => (2, id),
    };
    if !visited.insert(key) {
        return;
    }
    match primitive {
        Primitive::Node(id) => {
            if let Some(node) = data.node(id) {
                coords.push((node.lat, node.lon));
            }
        }
        Primitive::Way(id) => {
            if let Some(way) = data.way(id) {
                for node in &way.nodes {
                    collect_coords(data, Primitive::Node(*node), coords, visited);
                }
            }
        }
        Primitive::Relation(id) => {
            if let Some(relation) = data.relation(id) {
                for member in &relation.members {
                    let member = match member.kind.as_str() {
                        "way" => Primitive::Way(member.id),
                        "relation" => Primitive::Relation(member.id),
                        _ => Primitive::Node(member.id),
                    };
                    collect_coords(data, member, coords, visited);
                }
            }
        }
    }
}

fn distance(data: &DataSet, a: Primitive, b: Primitive) -> f64 {
    match (center(data, a), center(data, b)) {
        (Some((lat1, lon1)), Some((lat2, lon2))) => great_circle_distance(lat1, lon1, lat2, lon2),
        _ => 0.0,
    }
}

fn check_for_duplicate(
    data: &DataSet,
    primitive: Primitive,
    known: &mut BTreeMap<String, Vec<Primitive>>,
    errors: &mut Vec<ValidationError>,
) {
    let Some(tags) = tags_of(data, primitive) else {
        return;
    };
    if is_poi(tags) || !has_address(tags) {
        return;
    }
    for address in simplified_addresses(tags) {
        let Some(candidates) = known.get(&address) else {
            continue;
        };
        let mut found = Vec::new();
        for other in candidates.clone() {
            if other == primitive {
                continue;
            }
            let Some(other_tags) = tags_of(data, other) else {
                continue;
            };
            let city1 = tags.get(ADDR_CITY);
            let city2 = other_tags.get(ADDR_CITY);
            let name1 = tags.get(NAME_TAG);
            let name2 = other_tags.get(NAME_TAG);
            let distance = distance(data, primitive, other);
            let mut severity = match (city1, city2) {
                (Some(city1), Some(city2)) if city1 == city2 => {
                    let postcodes = match (tags.get(ADDR_POSTCODE), other_tags.get(ADDR_POSTCODE)) {
                        (Some(a), Some(b)) => a == b,
                        _ => true,
                    };
                    let suburbs = match (tags.get(ADDR_SUBURB), other_tags.get(ADDR_SUBURB)) {
                        (Some(a), Some(b)) => a == b,
                        _ => true,
                    };
                    if postcodes && suburbs {
                        Severity::Warning
                    } else {
                        Severity::Other
                    }
                }
                (Some(_), Some(_)) => {
                    if distance < MAX_DUPLICATE_DISTANCE {
                        Severity::Other
                    } else {
                        continue;
                    }
                }
                _ => {
                    let same_postcode = matches!(
                        (tags.get(ADDR_POSTCODE), other_tags.get(ADDR_POSTCODE)),
                        (Some(a), Some(b)) if a == b
                    );
                    if same_postcode || distance < MAX_DUPLICATE_DISTANCE {
                        Severity::Warning
                    } else {
                        Severity::Other
                    }
                }
            };
            if severity == Severity::Warning && name1 != name2 {
                severity = Severity::Other;
            }
            found.push(error(
                "Duplicate house numbers",
                Some(format!("''{address}'' ({}m)", distance as i64)),
                severity,
                vec![primitive, other],
            ));
        }
        errors.extend(found);
        if let Some(list) = known.get_mut(&address) {
            list.retain(|candidate| *candidate != primitive);
        }
    }
}

fn check_associated_street(data: &DataSet, relation: &Relation, errors: &mut Vec<ValidationError>) {
    let relation_name = relation.tags.get(NAME_TAG);
    let mut numbers: BTreeMap<String, Vec<Primitive>> = BTreeMap::new();
    let mut wrong_street_names: Vec<Primitive> = Vec::new();
    let mut houses: Vec<Primitive> = Vec::new();
    let mut streets: Vec<i64> = Vec::new();
    for member in &relation.members {
        let primitive = match member.kind.as_str() {
            "way" => Primitive::Way(member.id),
            "relation" => Primitive::Relation(member.id),
            _ => Primitive::Node(member.id),
        };
        let Some(member_tags) = tags_of(data, primitive) else {
            continue;
        };
        if member.role == HOUSE {
            houses.push(primitive);
            if let Some(number) = member_tags.get(ADDR_HOUSE_NUMBER) {
                numbers
                    .entry(number.trim().to_uppercase())
                    .or_default()
                    .push(primitive);
            }
            if let (Some(name), Some(street)) = (relation_name, member_tags.get(ADDR_STREET))
                && name != street
            {
                if wrong_street_names.is_empty() {
                    wrong_street_names.push(Primitive::Relation(relation.id));
                }
                wrong_street_names.push(primitive);
            }
        } else if member.role == STREET {
            if let Primitive::Way(id) = primitive {
                streets.push(id);
            }
            if let Some(name) = relation_name
                && member_tags.get(NAME_TAG).is_some_and(|value| value != name)
            {
                if wrong_street_names.is_empty() {
                    wrong_street_names.push(Primitive::Relation(relation.id));
                }
                wrong_street_names.push(primitive);
            }
        }
    }
    for (number, members) in &numbers {
        if members.len() > 1 {
            errors.push(error(
                "Duplicate house numbers",
                Some(format!("House number ''{number}'' duplicated")),
                Severity::Warning,
                members.clone(),
            ));
        }
    }
    if !wrong_street_names.is_empty() {
        errors.push(error(
            "Multiple street names in relation",
            None,
            Severity::Warning,
            wrong_street_names,
        ));
    }
    if !streets.is_empty() {
        for house in houses {
            check_distance(data, house, &streets, errors);
        }
    }
}

/// JOSM's `checkDistance`: the house centroid must be within 200 m of a street
/// segment.
fn check_distance(
    data: &DataSet,
    house: Primitive,
    streets: &[i64],
    errors: &mut Vec<ValidationError>,
) {
    let Some((lat, lon)) = center(data, house) else {
        return;
    };
    let Some(tags) = tags_of(data, house) else {
        return;
    };
    if let Primitive::Way(id) = house
        && tags.get(ADDR_INTERPOLATION).is_some()
    {
        let nodes = data
            .way(id)
            .map(|way| way.nodes.clone())
            .unwrap_or_default();
        for node in nodes {
            if data
                .node(node)
                .is_some_and(|node| node.tags.get(ADDR_HOUSE_NUMBER).is_some())
            {
                check_distance(data, Primitive::Node(node), streets, errors);
            }
        }
        return;
    }
    // Local equirectangular metres around the house.
    let (house_lat, house_lon) = (lat, lon);
    let to_xy = |lat: f64, lon: f64| {
        (
            (lon - house_lon) * 111_320.0 * house_lat.to_radians().cos(),
            (lat - house_lat) * 110_540.0,
        )
    };
    let house_xy = (0.0, 0.0);
    let mut incomplete = false;
    for street in streets {
        let Some(way) = data.way(*street) else {
            continue;
        };
        for pair in way.nodes.windows(2) {
            let (Some(a), Some(b)) = (data.node(pair[0]), data.node(pair[1])) else {
                incomplete = true;
                continue;
            };
            let a = to_xy(a.lat, a.lon);
            let b = to_xy(b.lat, b.lon);
            if point_segment_distance(house_xy, a, b) <= MAX_STREET_DISTANCE {
                return;
            }
        }
    }
    if incomplete {
        return;
    }
    let mut primitives = vec![house];
    primitives.extend(streets.iter().map(|id| Primitive::Way(*id)));
    errors.push(error(
        "House number too far from street",
        None,
        Severity::Warning,
        primitives,
    ));
}

/// Distance from `point` to the segment `a`-`b`, in the same units.
fn point_segment_distance(point: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (px, py) = point;
    let (ax, ay) = a;
    let (bx, by) = b;
    let dx = bx - ax;
    let dy = by - ay;
    let length2 = dx * dx + dy * dy;
    let t = if length2 == 0.0 {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / length2).clamp(0.0, 1.0)
    };
    let (cx, cy) = (ax + t * dx, ay + t * dy);
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_a_house_number_without_street() {
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"><tag k="addr:housenumber" v="5"/></node>
                 <node id="2" lat="0" lon="0"><tag k="addr:housenumber" v="6"/>
                   <tag k="addr:street" v="Main"/></node>
               </osm>"#,
        );
        let errors = run(&data);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].message, "House number without street");
        assert_eq!(errors[0].primitives, vec![Primitive::Node(1)]);
    }

    #[test]
    fn duplicate_house_numbers_close_together_are_warnings() {
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"><tag k="addr:housenumber" v="5"/>
                   <tag k="addr:street" v="Main Street"/></node>
                 <node id="2" lat="0.0001" lon="0.0001"><tag k="addr:housenumber" v="5"/>
                   <tag k="addr:street" v="Main-Street"/></node>
               </osm>"#,
        );
        let errors = run(&data);
        let duplicate = errors
            .iter()
            .find(|error| error.message == "Duplicate house numbers")
            .expect("a duplicate");
        assert_eq!(duplicate.severity, Severity::Warning);
        assert_eq!(
            duplicate.primitives,
            vec![Primitive::Node(1), Primitive::Node(2)]
        );
    }

    #[test]
    fn an_associated_street_relation_checks_numbers_names_and_distance() {
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"/>
                 <node id="2" lat="0" lon="0.01"/>
                 <node id="3" lat="0.1" lon="0.1"/>
                 <way id="10"><nd ref="1"/><nd ref="2"/><tag k="highway" v="residential"/>
                   <tag k="name" v="Main"/></way>
                 <node id="20" lat="0.0001" lon="0.0001"><tag k="addr:housenumber" v="5"/>
                   <tag k="addr:street" v="Main"/></node>
                 <node id="21" lat="0.0002" lon="0.0002"><tag k="addr:housenumber" v="5"/>
                   <tag k="addr:street" v="Other"/></node>
                 <node id="22" lat="0.1" lon="0.1"><tag k="addr:housenumber" v="9"/>
                   <tag k="addr:street" v="Main"/></node>
                 <relation id="30">
                   <tag k="type" v="associatedStreet"/><tag k="name" v="Main"/>
                   <member type="way" ref="10" role="street"/>
                   <member type="node" ref="20" role="house"/>
                   <member type="node" ref="21" role="house"/>
                   <member type="node" ref="22" role="house"/>
                 </relation>
               </osm>"#,
        );
        let errors = run(&data);
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Duplicate house numbers"
                    && error.description.as_deref() == Some("House number ''5'' duplicated")),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Multiple street names in relation"),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .any(|error| error.message == "House number too far from street"
                    && error.primitives[0] == Primitive::Node(22)),
            "{errors:?}"
        );
    }

    #[test]
    fn the_point_segment_distance_clamps_to_the_segment() {
        assert_eq!(
            point_segment_distance((0.0, 5.0), (0.0, 0.0), (10.0, 0.0)),
            5.0
        );
        assert_eq!(
            point_segment_distance((20.0, 0.0), (0.0, 0.0), (10.0, 0.0)),
            10.0
        );
    }
}
