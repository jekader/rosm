//! `MapCSSTagChecker` backed by the MapCSS parser.
//!
//! The validator rules live in `resources/data/validator/*.mapcss`; each stylesheet is
//! parsed once at first use and evaluated per primitive. Rules may set MapCSS classes
//! (`set foo;`) that later rules of the same stylesheet test (`.foo` / `!.foo`), and child
//! selectors (`way[...] > node[...]`) attach the matched parent to the error, as JOSM's
//! `Environment` does.

use std::collections::HashSet;
use std::sync::OnceLock;

use crate::osm::DataSet;
use crate::validate::mapcss::{self, Match, Rule};
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str =
    "org.openstreetmap.josm.data.validation.tests.MapCSSTagChecker$MapCSSTagCheckerAndRule";
const TEST_NAME: &str = "Tag checker (MapCSS based)";

pub fn run(ds: &DataSet) -> Vec<TestError> {
    let mut errors = Vec::new();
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
    let rings = mapcss::RingsCache::default();
    // JOSM visits one stylesheet at a time (`MapCSSTagChecker.visit` loops the sources
    // outside the primitives), so classes set by one stylesheet never leak into another.
    for rules in all_rules() {
        let started = std::time::Instant::now();
        let traced = std::env::var_os("ROSM_VALIDATE_TRACE").is_some();
        let mut rule_times = vec![std::time::Duration::ZERO; rules.len()];
        crate::validate::trace(&format!(
            "mapcss_tag_checker stylesheet start: {} rules, {} primitives",
            rules.len(),
            primitives.len()
        ));
        for prim in &primitives {
            let mut classes = HashSet::new();
            for (rule_index, rule) in rules.iter().enumerate() {
                let rule_started = std::time::Instant::now();
                let mut rule_found = rule.evaluate_all_with(ds, *prim, &mut classes, &rings);
                if traced {
                    rule_times[rule_index] += rule_started.elapsed();
                }
                for found in rule_found.drain(..) {
                    if found.severity == Severity::Other {
                        // `ValidationTask.finish` drops info-level errors when the
                        // `validator.other` preference is off (the CLI default).
                        continue;
                    }
                    add_if_not_similar(to_error(&found), &mut errors);
                }
            }
        }
        crate::validate::trace(&format!(
            "mapcss_tag_checker stylesheet done in {:?} ({} errors)",
            started.elapsed(),
            errors.len()
        ));
        if traced {
            let mut order: Vec<(usize, std::time::Duration)> =
                rule_times.iter().copied().enumerate().collect();
            order.sort_by_key(|(_, time)| std::cmp::Reverse(*time));
            for (index, time) in order.into_iter().take(5) {
                let selector = format!("{:?}", rules[index].selectors.first());
                let selector: String = selector.chars().take(160).collect();
                crate::validate::trace(&format!(
                    "mapcss_tag_checker slow rule {index}: {time:?} {selector}"
                ));
            }
        }
    }
    errors
}

/// `MapCSSTagChecker.addIfNotSimilar`: errors spanning several primitives are deduplicated
/// when code, description, primitives and highlighted objects all match.
fn add_if_not_similar(error: TestError, errors: &mut Vec<TestError>) {
    let duplicate =
        error.primitives.len() >= 2 && errors.iter().any(|existing| similar(existing, &error));
    if !duplicate {
        errors.push(error);
    }
}

fn similar(a: &TestError, b: &TestError) -> bool {
    a.code == b.code
        && a.message == b.message
        && a.description == b.description
        && same_set(&a.primitives, &b.primitives)
        && same_set(&a.highlighted, &b.highlighted)
}

fn same_set<T: PartialEq>(a: &[T], b: &[T]) -> bool {
    a.len() == b.len() && a.iter().all(|item| b.contains(item))
}

fn to_error(found: &Match) -> TestError {
    TestError {
        message: found.message.clone(),
        description: found.description.clone(),
        code: java_string_hash(TEST_CLASS),
        fixable: found.fixable,
        fix: None,
        severity: found.severity,
        test: TEST_NAME,
        primitives: found.primitives.clone(),
        highlighted: found.highlighted.clone(),
        highlighted_segments: Vec::new(),
    }
}

fn all_rules() -> Vec<&'static [Rule]> {
    vec![
        unnecessary_rules(),
        combinations_rules(),
        numeric_rules(),
        deprecated_rules(),
        addresses_rules(),
        geometry_rules(),
        highway_rules(),
        multiple_rules(),
        relation_rules(),
        religion_rules(),
        territories_rules(),
        wikipedia_rules(),
    ]
}

macro_rules! stylesheet_rules {
    ($name:ident, $file:literal) => {
        fn $name() -> &'static [Rule] {
            static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
            RULES.get_or_init(|| {
                mapcss::parse_stylesheet(include_str!(concat!(
                    "../../resources/data/validator/",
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
