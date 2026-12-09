//! Port of `org.openstreetmap.josm.data.validation.tests.Highways`.

use std::collections::HashMap;

use crate::model::{DataSet, Node, Tags, Way};

use super::{Primitive, Severity, ValidationError, has_area_tags};

const TEST_NAME: &str = "Highways";
const SOURCE_MAXSPEED: &str = "source:maxspeed";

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

const KNOWN_SOURCE_MAXSPEED_CONTEXTS: &[&str] = &[
    "urban",
    "rural",
    "zone",
    "zone10",
    "zone:10",
    "zone20",
    "zone:20",
    "zone30",
    "zone:30",
    "zone40",
    "zone:40",
    "zone60",
    "zone:60",
    "nsl_single",
    "nsl_dual",
    "motorway",
    "trunk",
    "living_street",
    "bicycle_road",
    "expressway",
];

/// `Locale.getISOCountries()` (ISO 3166-1 alpha-2).
const ISO_COUNTRIES: &[&str] = &[
    "AD", "AE", "AF", "AG", "AI", "AL", "AM", "AO", "AQ", "AR", "AS", "AT", "AU", "AW", "AX", "AZ",
    "BA", "BB", "BD", "BE", "BF", "BG", "BH", "BI", "BJ", "BL", "BM", "BN", "BO", "BQ", "BR", "BS",
    "BT", "BV", "BW", "BY", "BZ", "CA", "CC", "CD", "CF", "CG", "CH", "CI", "CK", "CL", "CM", "CN",
    "CO", "CR", "CU", "CV", "CW", "CX", "CY", "CZ", "DE", "DJ", "DK", "DM", "DO", "DZ", "EC", "EE",
    "EG", "EH", "ER", "ES", "ET", "FI", "FJ", "FK", "FM", "FO", "FR", "GA", "GB", "GD", "GE", "GF",
    "GG", "GH", "GI", "GL", "GM", "GN", "GP", "GQ", "GR", "GS", "GT", "GU", "GW", "GY", "HK", "HM",
    "HN", "HR", "HT", "HU", "ID", "IE", "IL", "IM", "IN", "IO", "IQ", "IR", "IS", "IT", "JE", "JM",
    "JO", "JP", "KE", "KG", "KH", "KI", "KM", "KN", "KP", "KR", "KW", "KY", "KZ", "LA", "LB", "LC",
    "LI", "LK", "LR", "LS", "LT", "LU", "LV", "LY", "MA", "MC", "MD", "ME", "MF", "MG", "MH", "MK",
    "ML", "MM", "MN", "MO", "MP", "MQ", "MR", "MS", "MT", "MU", "MV", "MW", "MX", "MY", "MZ", "NA",
    "NC", "NE", "NF", "NG", "NI", "NL", "NO", "NP", "NR", "NU", "NZ", "OM", "PA", "PE", "PF", "PG",
    "PH", "PK", "PL", "PM", "PN", "PR", "PS", "PT", "PW", "PY", "QA", "RE", "RO", "RS", "RU", "RW",
    "SA", "SB", "SC", "SD", "SE", "SG", "SH", "SI", "SJ", "SK", "SL", "SM", "SN", "SO", "SR", "SS",
    "ST", "SV", "SX", "SY", "SZ", "TC", "TD", "TF", "TG", "TH", "TJ", "TK", "TL", "TM", "TN", "TO",
    "TR", "TT", "TV", "TW", "TZ", "UA", "UG", "UM", "US", "UY", "UZ", "VA", "VC", "VE", "VG", "VI",
    "VN", "VU", "WF", "WS", "YE", "YT", "ZA", "ZM", "ZW",
];

pub(super) fn run(data: &DataSet) -> Vec<ValidationError> {
    let by_node = super::ways_by_node(data);
    let mut errors = Vec::new();
    for node in data.nodes.values() {
        visit_node(node, &by_node, &mut errors);
    }
    for way in data.ways.values() {
        visit_way(data, way, &by_node, &mut errors);
    }
    errors
}

fn referrers<'a>(
    by_node: &'a HashMap<i64, Vec<&'a Way>>,
    node_id: i64,
) -> &'a [&'a Way] {
    by_node.get(&node_id).map_or(&[], Vec::as_slice)
}

fn visit_node(
    node: &Node,
    by_node: &HashMap<i64, Vec<&Way>>,
    errors: &mut Vec<ValidationError>,
) {
    let referrer_count = referrers(by_node, node.id).len();
    if !node.tags.get("crossing").is_some_and(|value| value == "no")
        && !(node.tags.contains_key("crossing")
            && matches!(
                node.tags.get("highway"),
                Some("crossing") | Some("traffic_signals")
            ))
        && referrer_count >= 2
    {
        test_missing_pedestrian_crossing(node, referrers(by_node, node.id), errors);
    }
    if node.tags.contains_key(SOURCE_MAXSPEED) {
        test_source_maxspeed(Primitive::Node(node.id), &node.tags, errors);
    }
    if referrer_count >= 2 {
        test_different_layers(node, referrers(by_node, node.id), errors);
    }
}

fn visit_way(
    data: &DataSet,
    way: &Way,
    by_node: &HashMap<i64, Vec<&Way>>,
    errors: &mut Vec<ValidationError>,
) {
    // The roundabout check needs `IN_DOWNLOADED_AREA_STRICT`, which is false for local files
    // without a data-source area, so it cannot fire here.
    if way.tags.contains_key(SOURCE_MAXSPEED) {
        test_source_maxspeed(Primitive::Way(way.id), &way.tags, errors);
    }
    if !is_highway_link_okay(way, by_node) {
        errors.push(error(
            Primitive::Way(way.id),
            "Highway link is not linked to adequate highway/link",
            Severity::Warning,
        ));
    }
}

fn test_missing_pedestrian_crossing(
    node: &Node,
    referrers: &[&Way],
    errors: &mut Vec<ValidationError>,
) {
    if node.tags.get("highway") == Some("crossing") && !node.tags.contains_key("crossing") {
        return; // handled by the mapcss test
    }
    let mut left_by_pedestrians = false;
    let mut left_by_cyclists = false;
    let mut left_by_cars = false;
    let mut pedestrian_ways = 0;
    let mut cyclist_ways = 0;
    let mut cars_ways = 0;
    for way in referrers {
        let Some(highway) = way.tags.get("highway") else {
            continue;
        };
        let is_first_last = is_first_last_node(way, node.id);
        if highway == "footway" || highway == "path" {
            pedestrian_ways += 1;
            left_by_pedestrians |= !is_first_last || pedestrian_ways > 1;
            if matches!(way.tags.get("bicycle"), Some("yes") | Some("designated")) {
                cyclist_ways += 1;
                left_by_cyclists |= !is_first_last || cyclist_ways > 1;
            }
        } else if highway == "cycleway" {
            cyclist_ways += 1;
            left_by_cyclists |= !is_first_last || cyclist_ways > 1;
            if matches!(way.tags.get("foot"), Some("yes") | Some("designated")) {
                pedestrian_ways += 1;
                left_by_pedestrians |= !is_first_last || pedestrian_ways > 1;
            }
        } else if CLASSIFIED_HIGHWAYS.contains(&highway) {
            cars_ways += 1;
            left_by_cars |= !is_first_last || cars_ways > 1;
        }
        if (left_by_pedestrians || left_by_cyclists) && left_by_cars {
            errors.push(error(
                Primitive::Node(node.id),
                "Incomplete pedestrian crossing tagging. Required tags are highway=crossing|traffic_signals and crossing=*.",
                Severity::Other,
            ));
            return;
        }
    }
}

fn is_first_last_node(way: &Way, node_id: i64) -> bool {
    way.nodes.first() == Some(&node_id) || way.nodes.last() == Some(&node_id)
}

fn test_source_maxspeed(prim: Primitive, tags: &Tags, errors: &mut Vec<ValidationError>) {
    let Some(value) = tags.get(SOURCE_MAXSPEED) else {
        return;
    };
    let mut chars = value.chars();
    let country_ok = chars.next().is_some_and(|c| c.is_ascii_uppercase())
        && chars.next().is_some_and(|c| c.is_ascii_uppercase())
        && value.as_bytes().get(2) == Some(&b':')
        && value.len() > 3;
    if !country_ok {
        return;
    }
    let country = &value[..2];
    let context = &value[3..];
    if !ISO_COUNTRIES.contains(&country) {
        // `UK` is fixable by renaming it to `GB`; the error only records the message.
        errors.push(error(
            prim,
            &format!("Unknown country code: {country}"),
            Severity::Warning,
        ));
    }
    if !KNOWN_SOURCE_MAXSPEED_CONTEXTS.contains(&context) {
        errors.push(error(
            prim,
            &format!("Unknown source:maxspeed context: {context}"),
            Severity::Warning,
        ));
    }
}

fn test_different_layers(node: &Node, referrers: &[&Way], errors: &mut Vec<ValidationError>) {
    if node.tags.get("highway") == Some("elevator") {
        return;
    }
    let ways: Vec<&Way> = referrers
        .iter()
        .copied()
        .filter(|way| {
            way.tags
                .get("highway")
                .is_some_and(|value| !value.is_empty())
        })
        .filter(|way| way.tags.get("highway") != Some("steps"))
        .filter(|way| !is_special_area(way))
        .collect();
    if ways.len() < 2 || !ways.iter().any(|way| way.tags.contains_key("layer")) {
        return;
    }
    let mut layers: Vec<(&str, Vec<&Way>)> = Vec::new();
    for way in &ways {
        let layer = way.tags.get("layer").unwrap_or("0");
        if let Some((_, group)) = layers.iter_mut().find(|(value, _)| *value == layer) {
            group.push(way);
        } else {
            layers.push((layer, vec![way]));
        }
    }
    if layers.len() == 1 {
        return;
    }
    for (layer, group) in layers {
        if layer == "0" {
            continue;
        }
        if check_layer(node.id, &group) {
            errors.push(error(
                Primitive::Node(node.id),
                "Node connects highways on different layers",
                Severity::Warning,
            ));
            return;
        }
    }
}

fn is_special_area(way: &Way) -> bool {
    // `OsmUtils.getLayer` treats a missing layer and "0" alike.
    has_area_tags(&way.tags) && way.tags.get("layer").is_some_and(|value| value != "0")
}

fn check_layer(connection: i64, ways: &[&Way]) -> bool {
    let mut count = 0;
    for way in ways {
        if !is_first_last_node(way, connection) {
            return true;
        }
        count += 1;
    }
    count > 1
}

fn is_highway_link_okay(way: &Way, by_node: &HashMap<i64, Vec<&Way>>) -> bool {
    let Some(highway) = way.tags.get("highway") else {
        return true;
    };
    if !highway.ends_with("_link") {
        return true;
    }
    let (Some(first), Some(last)) = (way.nodes.first(), way.nodes.last()) else {
        return true;
    };
    let endpoints: Vec<i64> = if way.is_closed() {
        way.nodes.clone()
    } else {
        vec![*first, *last]
    };
    let mut referring_ways: Vec<&Way> = Vec::new();
    for id in endpoints {
        for other in referrers(by_node, id) {
            if !referring_ways.iter().any(|w| std::ptr::eq(*w, *other)) {
                referring_ways.push(other);
            }
        }
    }
    let same_class: Vec<&Way> = referring_ways
        .into_iter()
        .filter(|other| other.id != way.id)
        .filter(|other| {
            other
                .tags
                .get("highway")
                .is_some_and(|value| value == highway || value == highway.trim_end_matches("_link"))
        })
        .collect();
    if same_class.len() > 1
        && same_class.iter().any(|other| {
            matches!(
                other.tags.get("junction"),
                Some("circular") | Some("roundabout")
            )
        })
    {
        return false;
    }
    !same_class.is_empty()
}

fn error(primitive: Primitive, message: &str, severity: Severity) -> ValidationError {
    ValidationError::new(TEST_NAME, message, None, severity, vec![primitive])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_unknown_source_maxspeed() {
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"><tag k="source:maxspeed" v="XX:urban"/></node>
               </osm>"#,
        );
        let errors = run(&data);
        assert!(
            errors
                .iter()
                .any(|error| error.message == "Unknown country code: XX"),
            "{errors:?}"
        );
    }

    #[test]
    fn flags_unconnected_highway_link() {
        let data = crate::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"/>
                 <node id="2" lat="0" lon="1"/>
                 <way id="10"><nd ref="1"/><nd ref="2"/><tag k="highway" v="primary_link"/></way>
               </osm>"#,
        );
        let errors = run(&data);
        assert!(
            errors.iter().any(|error| error.message
                == "Highway link is not linked to adequate highway/link"),
            "{errors:?}"
        );
    }
}
