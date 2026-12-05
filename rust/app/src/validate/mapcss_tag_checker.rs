//! The subset of `MapCSSTagChecker`'s `combinations.mapcss` rules the headless validator
//! needs: the "incomplete object: only …" checks (single tags and the two-tag pairs) and the
//! "{tag} without {key}" checks.
//!
//! The full MapCSS engine (`gui/mappaint/mapcss`) is a later wave. These rules use the same
//! tag names and the same `number_of_tags()` / key-presence conditions, so the errors they
//! produce have the original's message, description, severity, tester name and unique code.

use crate::osm::{DataSet, Tags};
use crate::validate::{java_string_hash, Prim, Severity, TestError};

const TEST_CLASS: &str =
    "org.openstreetmap.josm.data.validation.tests.MapCSSTagChecker$MapCSSTagCheckerAndRule";
const TEST_NAME: &str = "Tag checker (MapCSS based)";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Node,
    Way,
    Relation { multipolygon: bool },
}

enum Base {
    Any,
    Node,
    Way,
    Relation,
    Area,
}

struct WithoutRule {
    base: Base,
    key: &'static str,
    value: Option<&'static str>,
    missing: &'static str,
    also_missing: &'static [&'static str],
    /// A key namespace that must be absent entirely (`[!/^ns:?/]`).
    absent_namespace: Option<&'static str>,
    /// Extra text appended after the missing key in the description.
    extra: Option<&'static str>,
}

/// The `{tag} without {key}` rules of `combinations.mapcss`, in source order.
const WITHOUT_RULES: &[WithoutRule] = &[
    WithoutRule { base: Base::Way, key: "railway", value: Some("construction"), missing: "construction", also_missing: &["construction:railway"], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Way, key: "highway", value: Some("construction"), missing: "construction", also_missing: &["construction:highway"], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Area, key: "building", value: Some("construction"), missing: "construction", also_missing: &["construction:building"], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Area, key: "landuse", value: Some("construction"), missing: "construction", also_missing: &["construction:landuse"], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Node, key: "traffic_sign", value: Some("maxspeed"), missing: "maxspeed", also_missing: &[], absent_namespace: Some("maxspeed"), extra: None },
    WithoutRule { base: Base::Any, key: "actuator", value: Some("manual"), missing: "handle", also_missing: &[], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Any, key: "mechanical_driver", value: Some("manual"), missing: "handle", also_missing: &[], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Node, key: "emergency", value: Some("fire_hydrant"), missing: "fire_hydrant:type", also_missing: &[], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Way, key: "boundary", value: Some("administrative"), missing: "admin_level", also_missing: &[], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Relation, key: "boundary", value: Some("administrative"), missing: "admin_level", also_missing: &[], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Relation, key: "route", value: Some("bicycle"), missing: "network", also_missing: &["type"], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Relation, key: "route", value: Some("hiking"), missing: "network", also_missing: &["type"], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Relation, key: "route", value: Some("foot"), missing: "network", also_missing: &["type"], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Relation, key: "route", value: Some("horse"), missing: "network", also_missing: &["type"], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Relation, key: "route", value: Some("piste"), missing: "piste:type", also_missing: &["type"], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Relation, key: "route", value: Some("ski"), missing: "piste:type", also_missing: &["type"], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Any, key: "tourism", value: Some("information"), missing: "information", also_missing: &[], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Any, key: "leisure", value: Some("pitch"), missing: "sport", also_missing: &[], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Any, key: "aeroway", value: Some("terminal"), missing: "building", also_missing: &[], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Any, key: "office", value: Some("government"), missing: "government", also_missing: &[], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Any, key: "power", value: Some("generator"), missing: "generator:source", also_missing: &[], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Any, key: "amenity", value: Some("social_facility"), missing: "social_facility", also_missing: &[], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Any, key: "amenity", value: Some("place_of_worship"), missing: "religion", also_missing: &[], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Any, key: "man_made", value: Some("tower"), missing: "tower:type", also_missing: &[], absent_namespace: None, extra: None },
    WithoutRule { base: Base::Any, key: "source:maxspeed", value: None, missing: "maxspeed", also_missing: &[], absent_namespace: Some("maxspeed"), extra: Some(" or maxspeed:*") },
];

fn base_matches(base: &Base, kind: Kind) -> bool {
    match base {
        Base::Any => true,
        Base::Node => kind == Kind::Node,
        Base::Way => kind == Kind::Way,
        Base::Relation => matches!(kind, Kind::Relation { .. }),
        Base::Area => kind == Kind::Way || matches!(kind, Kind::Relation { multipolygon: true }),
    }
}

/// `node[x][eval(number_of_tags()) = 1]` / `way[x][…]` as in `combinations.mapcss`.
fn single_tag_rule(kind: Kind, key: &str) -> bool {
    match key {
        "access" | "area" | "lanes" | "layer" | "lit" | "name" | "ref" | "surface" => true,
        "level" => kind == Kind::Way,
        _ => false,
    }
}

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for node in &ds.nodes {
        for description in descriptions(Kind::Node, &node.tags) {
            errors.push(error(Prim::Node(node.id), description));
        }
    }
    for way in &ds.ways {
        for description in descriptions(Kind::Way, &way.tags) {
            errors.push(error(Prim::Way(way.id), description));
        }
    }
    for relation in &ds.relations {
        let multipolygon = relation.tags.get("type") == Some("multipolygon");
        for description in descriptions(Kind::Relation { multipolygon }, &relation.tags) {
            errors.push(error(Prim::Relation(relation.id), description));
        }
    }
    errors
}

fn descriptions(kind: Kind, tags: &Tags) -> Vec<String> {
    let mut descriptions = Vec::new();
    for rule in WITHOUT_RULES {
        if !base_matches(&rule.base, kind) {
            continue;
        }
        if !tags.contains_key(rule.key) {
            continue;
        }
        if let Some(value) = rule.value {
            if tags.get(rule.key) != Some(value) {
                continue;
            }
        }
        if tags.contains_key(rule.missing) {
            continue;
        }
        if rule.also_missing.iter().any(|key| tags.contains_key(key)) {
            continue;
        }
        if let Some(namespace) = rule.absent_namespace {
            let prefix = format!("{namespace}:");
            if tags
                .iter()
                .any(|(key, _)| key == namespace || key.starts_with(&prefix))
            {
                continue;
            }
        }
        let tag = match rule.value {
            Some(value) => format!("{}={}", rule.key, value),
            None => rule.key.to_string(),
        };
        descriptions.push(format!(
            "{} without {}{}",
            tag,
            rule.missing,
            rule.extra.unwrap_or("")
        ));
    }
    if let Some(description) = incomplete(kind, tags) {
        descriptions.push(description);
    }
    descriptions
}

fn incomplete(kind: Kind, tags: &Tags) -> Option<String> {
    match tags.len() {
        1 => {
            let (key, value) = tags.iter().next().expect("one tag");
            if key == "tourism" && value == "attraction" {
                return Some("incomplete object: only tourism=attraction".to_string());
            }
            if single_tag_rule(kind, key) {
                return Some(format!("incomplete object: only {key}"));
            }
            None
        }
        2 => {
            let has = |key: &str| tags.get(key).is_some();
            if has("name") && has("area") {
                Some("incomplete object: only name and area".to_string())
            } else if has("name") && has("ref") {
                Some("incomplete object: only name and ref".to_string())
            } else if has("name") && tags.get("tourism") == Some("attraction") {
                Some("incomplete object: only name and tourism=attraction".to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn error(primitive: Prim, description: String) -> TestError {
    TestError {
        message: "missing tag".to_string(),
        description: Some(description),
        code: java_string_hash(TEST_CLASS),
        fixable: false,
        severity: Severity::Warning,
        test: TEST_NAME,
        primitives: vec![primitive],
        highlighted: vec![primitive],
        highlighted_segments: Vec::new(),
    }
}
