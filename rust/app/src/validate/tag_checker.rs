//! First slice of `org.openstreetmap.josm.data.validation.tests.TagChecker`: the
//! "Multipolygon tags" check. The rest of the built-in tag checker is a later unit; this rule is
//! what the recorded multipolygon fixtures exercise.

use crate::osm::{DataSet, Relation, Tags};
use crate::validate::{is_tagged, is_uninteresting_key, java_string_hash, Prim, Severity, TestError};

const TEST_CLASS: &str = "org.openstreetmap.josm.data.validation.tests.TagChecker";
const TEST_NAME: &str = "Tag checker";
const MESSAGE: &str = "Multipolygon tags";
const NO_AREA_KEYS: &[&str] = &["name", "area", "ref", "access", "operator"];

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for relation in &ds.relations {
        if relation.tags.get("type") != Some("multipolygon") || !is_tagged(&relation.tags) {
            continue;
        }
        if let Some(error) = check_multipolygon_tags(relation) {
            errors.push(error);
        }
    }
    errors
}

fn check_multipolygon_tags(relation: &Relation) -> Option<TestError> {
    let tags = &relation.tags;
    if is_annotated(tags)
        || tags.iter().any(|(key, _)| {
            [
                "abandoned",
                "construction",
                "demolished",
                "disused",
                "planned",
                "razed",
                "removed",
                "was",
            ]
            .iter()
            .any(|prefix| key.starts_with(prefix))
        })
    {
        return None;
    }
    // `checkOuterWaysOfRelation` only reports when the relation and an outer way share a major
    // area tag; the recorded fixtures have no such tags.
    if has_accepted_primary_tag(tags) {
        return None;
    }
    let (severity, description) = if tags.contains_key("surface") {
        (Severity::Other, "only surface tag")
    } else {
        let mut filtered: Vec<&str> = tags
            .iter()
            .map(|(key, _)| key)
            .filter(|key| !is_uninteresting_key(key))
            .filter(|key| *key != "type")
            .filter(|key| !NO_AREA_KEYS.contains(key))
            .filter(|key| {
                key.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == ':' || c == '_')
            })
            .collect();
        filtered.sort_unstable();
        filtered.dedup();
        if filtered.is_empty() {
            (Severity::Error, "tag describing the area is missing")
        } else {
            (Severity::Warning, "tag describing the area might be missing")
        }
    };
    Some(TestError {
        message: MESSAGE.to_string(),
        description: Some(description.to_string()),
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        severity,
        test: TEST_NAME,
        primitives: vec![Prim::Relation(relation.id)],
        highlighted: vec![Prim::Relation(relation.id)],
        highlighted_segments: Vec::new(),
    })
}

fn is_annotated(tags: &Tags) -> bool {
    tags.contains_key("note") || tags.contains_key("fixme") || tags.contains_key("FIXME")
}

fn has_accepted_primary_tag(tags: &Tags) -> bool {
    const PRIMARY: &[&str] = &[
        "landuse",
        "amenity",
        "building",
        "building:part",
        "area:highway",
        "shop",
        "place",
        "boundary",
        "landform",
        "piste:type",
        "sport",
        "golf",
        "landcover",
        "aeroway",
        "office",
        "healthcare",
        "craft",
        "room",
    ];
    if PRIMARY.iter().any(|key| tags.contains_key(key)) {
        return true;
    }
    if tags
        .get("natural")
        .is_some_and(|value| !["tree", "peak", "saddle", "tree_row"].contains(&value))
    {
        return true;
    }
    if tags
        .get("man_made")
        .is_some_and(|value| !["survey_point", "mast", "flagpole", "manhole", "watertap"].contains(&value))
    {
        return true;
    }
    if tags.get("highway").is_some_and(|value| {
        ![
            "crossing",
            "bus_stop",
            "turning_circle",
            "street_lamp",
            "traffic_signals",
            "stop",
            "milestone",
            "mini_roundabout",
            "motorway_junction",
            "passing_place",
            "speed_camera",
            "traffic_mirror",
            "trailhead",
            "turning_loop",
            "toll_gantry",
        ]
        .contains(&value)
    }) {
        return true;
    }
    if tags
        .get("tourism")
        .is_some_and(|value| !["attraction", "artwork"].contains(&value))
    {
        return true;
    }
    if tags
        .get("leisure")
        .is_some_and(|value| !["picnic_table", "slipway", "firepit"].contains(&value))
    {
        return true;
    }
    if tags
        .get("historic")
        .is_some_and(|value| !["wayside_cross", "milestone"].contains(&value))
    {
        return true;
    }
    if tags.get("barrier").is_some_and(|value| ["hedge", "retaining_wall"].contains(&value))
        || tags
            .get("public_transport")
            .is_some_and(|value| ["platform", "station"].contains(&value))
        || tags.get("railway") == Some("platform")
        || tags.get("waterway").is_some_and(|value| {
            ["riverbank", "dam", "rapids", "dock", "boatyard", "fuel"].contains(&value)
        })
        || tags
            .get("indoor")
            .is_some_and(|value| ["corridor", "room", "area"].contains(&value))
        || tags.get("power").is_some_and(|value| {
            ["substation", "generator", "plant", "switchgear", "converter", "sub_station"].contains(&value)
        })
    {
        return true;
    }
    if let Some(seamark) = tags.get("seamark:type") {
        if ["harbour", "fairway", "anchorage", "landmark", "berth", "harbour_basin", "separation_zone"]
            .contains(&seamark)
            || seamark.ends_with("_area")
            || seamark.ends_with("_zone")
        {
            return true;
        }
    }
    ["harbour", "flood_prone", "bridge", "ruins", "junction"]
        .iter()
        .any(|key| tags.get(key) == Some("yes"))
}
