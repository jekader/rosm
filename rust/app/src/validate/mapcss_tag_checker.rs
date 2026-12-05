//! `MapCSSTagChecker` backed by the MapCSS parser.
//!
//! The validator rules used by the recorded cases live in `combinations.mapcss`,
//! `unnecessary.mapcss`, `numeric.mapcss` and `deprecated.mapcss`. They are parsed once at
//! first use and evaluated per primitive. Rules using syntax the parser does not support
//! (child selectors, classes, unrestricted `eval` expressions, …) are skipped by the parser
//! rather than misinterpreted.

use std::sync::OnceLock;

use crate::osm::{DataSet, Tags};
use crate::validate::mapcss::{self, Rule};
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

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
    for node in &ds.nodes {
        for (message, description, severity, fixable) in descriptions(Kind::Node, &node.tags) {
            errors.push(error(Prim::Node(node.id), message, description, severity, fixable));
        }
    }
    for way in &ds.ways {
        for (message, description, severity, fixable) in descriptions(Kind::Way, &way.tags) {
            errors.push(error(Prim::Way(way.id), message, description, severity, fixable));
        }
    }
    for relation in &ds.relations {
        let multipolygon = relation.tags.get("type") == Some("multipolygon");
        for (message, description, severity, fixable) in
            descriptions(Kind::Relation { multipolygon }, &relation.tags)
        {
            errors.push(error(
                Prim::Relation(relation.id),
                message,
                description,
                severity,
                fixable,
            ));
        }
    }
    errors
}

fn descriptions(kind: Kind, tags: &Tags) -> Vec<(String, Option<String>, Severity, bool)> {
    let mut descriptions = Vec::new();
    // Order matters where the original produced several errors for one primitive:
    // `unnecessary.mapcss` before the `combinations` incomplete check, `combinations` before
    // `numeric`/`deprecated`.
    descriptions.extend(evaluate(unnecessary_rules(), kind, tags));
    descriptions.extend(evaluate(combinations_rules(), kind, tags));
    descriptions.extend(evaluate(numeric_rules(), kind, tags));
    descriptions.extend(evaluate(deprecated_rules(), kind, tags));
    descriptions.extend(evaluate(addresses_rules(), kind, tags));
    descriptions.extend(evaluate(geometry_rules(), kind, tags));
    descriptions.extend(evaluate(highway_rules(), kind, tags));
    descriptions.extend(evaluate(multiple_rules(), kind, tags));
    descriptions.extend(evaluate(relation_rules(), kind, tags));
    descriptions.extend(evaluate(religion_rules(), kind, tags));
    descriptions.extend(evaluate(territories_rules(), kind, tags));
    descriptions.extend(evaluate(wikipedia_rules(), kind, tags));
    descriptions
}

fn evaluate(
    rules: &'static [Rule],
    kind: Kind,
    tags: &Tags,
) -> Vec<(String, Option<String>, Severity, bool)> {
    let map_kind = map_kind(kind);
    rules
        .iter()
        .flat_map(|rule| rule.evaluate_all(map_kind, tags))
        .filter(|(_, _, severity, _)| *severity != Severity::Other)
        .collect()
}

fn map_kind(kind: Kind) -> mapcss::Kind {
    match kind {
        Kind::Node => mapcss::Kind::Node,
        Kind::Way => mapcss::Kind::Way,
        Kind::Relation { multipolygon } => mapcss::Kind::Relation { multipolygon },
    }
}

macro_rules! stylesheet_rules {
    ($name:ident, $file:literal) => {
        fn $name() -> &'static [Rule] {
            static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
            RULES.get_or_init(|| {
                mapcss::parse_stylesheet(include_str!(concat!(
                    "../../../../resources/data/validator/",
                    $file
                )))
            })
        }
    };
}

stylesheet_rules!(combinations_rules, "combinations.mapcss");
stylesheet_rules!(unnecessary_rules, "unnecessary.mapcss");
stylesheet_rules!(numeric_rules, "numeric.mapcss");
stylesheet_rules!(deprecated_rules, "deprecated.mapcss");
stylesheet_rules!(addresses_rules, "addresses.mapcss");
stylesheet_rules!(geometry_rules, "geometry.mapcss");
stylesheet_rules!(highway_rules, "highway.mapcss");
stylesheet_rules!(multiple_rules, "multiple.mapcss");
stylesheet_rules!(relation_rules, "relation.mapcss");
stylesheet_rules!(religion_rules, "religion.mapcss");
stylesheet_rules!(territories_rules, "territories.mapcss");
stylesheet_rules!(wikipedia_rules, "wikipedia.mapcss");

fn error(
    primitive: Prim,
    message: String,
    description: Option<String>,
    severity: Severity,
    fixable: bool,
) -> TestError {
    TestError {
        message,
        description,
        code: java_string_hash(TEST_CLASS),
        fixable,
        severity,
        test: TEST_NAME,
        primitives: vec![primitive],
        highlighted: vec![primitive],
        highlighted_segments: Vec::new(),
    }
}
