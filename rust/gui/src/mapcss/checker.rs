//! `MapCSSTagChecker` backed by the MapCSS parser.
//!
//! The validator rules live in `resources/data/validator/*.mapcss`; each stylesheet is
//! parsed once at first use and evaluated per primitive. Rules may set MapCSS classes
//! (`set foo;`) that later rules of the same stylesheet test (`.foo` / `!.foo`), and child
//! selectors (`way[...] > node[...]`) attach the matched parent to the error, as JOSM's
//! `Environment` does.

use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;

use rosm_core::validation::{Fix, Primitive as Prim, Severity, ValidationError};

use crate::mapcss::data::DataSet;
use crate::mapcss::{Cond, KeyPattern, Match, Op, ResolvedFix, Rule, Selector, TagCond};

const TEST_NAME: &str = "Tag checker";

/// The tag-checker stylesheets, with the labels the Preferences list shows.
/// The keys are the stable ids persisted in the config file.
pub const STYLESHEETS: &[(&str, &str)] = &[
    ("combinations", "Combinations"),
    ("unnecessary", "Unnecessary tags"),
    ("numeric", "Numeric values"),
    ("deprecated", "Deprecated tags"),
    ("addresses", "Addresses"),
    ("geometry", "Geometry"),
    ("highway", "Highways"),
    ("multiple", "Multiple values"),
    ("relation", "Relations"),
    ("religion", "Religion"),
    ("territories", "Territories"),
    ("wikipedia", "Wikipedia"),
];

/// Runs every MapCSS tag-checker stylesheet over the data set.
pub fn run(data: &rosm_core::model::DataSet) -> Vec<ValidationError> {
    run_with(data, &BTreeSet::new())
}

/// Rules that can be skipped when a primitive lacks a key: the first literal
/// tag key the selector's conditions require. `None` means the rule must be
/// tried for every primitive.
fn selector_required_key(selector: &'static Selector) -> Option<&'static str> {
    match selector {
        Selector::General(general) => general
            .conditions
            .iter()
            .find_map(condition_required_key),
        // The right-hand selector is the one matched against the primitive
        // under test; the left side applies to its parent or child.
        Selector::Link(link) => selector_required_key(&link.right),
    }
}

fn condition_required_key(condition: &'static Cond) -> Option<&'static str> {
    let (key, required) = match condition {
        Cond::Tag(TagCond::Key { key, negated, .. }) => (key, !negated),
        Cond::Tag(TagCond::Compare { key, op, .. }) => {
            (key, !matches!(op, Op::Ne | Op::NRegex))
        }
        _ => return None,
    };
    if !required {
        return None;
    }
    match key {
        KeyPattern::Literal(key) => Some(key.as_str()),
        KeyPattern::Regex(_) => None,
    }
}

/// Rule lookup by tag key, JOSM's `MapCSSTagChecker.tagChecks`.
struct RuleIndex {
    /// Rules without a key that is always required.
    generic: Vec<usize>,
    by_key: std::collections::HashMap<&'static str, Vec<usize>>,
}

fn index_rules(rules: &'static [Rule]) -> RuleIndex {
    let mut index = RuleIndex {
        generic: Vec::new(),
        by_key: std::collections::HashMap::new(),
    };
    for (rule_index, rule) in rules.iter().enumerate() {
        let mut keys = Vec::new();
        let mut indexable = true;
        for selector in &rule.selectors {
            match selector_required_key(selector) {
                Some(key) => keys.push(key),
                None => {
                    indexable = false;
                    break;
                }
            }
        }
        if !indexable {
            index.generic.push(rule_index);
            continue;
        }
        keys.sort_unstable();
        keys.dedup();
        for key in keys {
            index.by_key.entry(key).or_default().push(rule_index);
        }
    }
    index
}

/// Runs the tag-checker stylesheets except the ids in `disabled`.
pub fn run_with(
    data: &rosm_core::model::DataSet,
    disabled: &BTreeSet<String>,
) -> Vec<ValidationError> {
    let ds = DataSet::from_core(data);
    let mut errors = Vec::new();
    let primitives: Vec<Prim> = ds
        .nodes
        .iter()
        .map(|node| Prim::Node(node.id))
        .chain(ds.ways.iter().map(|way| Prim::Way(way.id)))
        .chain(ds.relations.iter().map(|relation| Prim::Relation(relation.id)))
        .collect();
    // JOSM visits one stylesheet at a time (`MapCSSTagChecker.visit` loops the sources
    // outside the primitives), so classes set by one stylesheet never leak into another.
    for (id, rules) in all_rules() {
        if disabled.contains(id) {
            continue;
        }
        let index = index_rules(rules);
        let mut chosen = Vec::new();
        for prim in &primitives {
            let mut classes = HashSet::new();
            chosen.clear();
            chosen.extend_from_slice(&index.generic);
            if let Some(tags) = crate::mapcss::expr::tags_of(&ds, *prim) {
                for (key, _) in tags.iter() {
                    if let Some(list) = index.by_key.get(key) {
                        chosen.extend_from_slice(list);
                    }
                }
            }
            // Evaluate in stylesheet order so `set` classes reach later rules.
            chosen.sort_unstable();
            chosen.dedup();
            for &rule_index in &chosen {
                for found in rules[rule_index].evaluate_all(&ds, *prim, &mut classes) {
                    if found.severity == Severity::Other {
                        // `ValidationTask.finish` drops info-level errors when the
                        // `validator.other` preference is off (the GUI default).
                        continue;
                    }
                    add_if_not_similar(to_error(&found), &mut errors);
                }
            }
        }
    }
    errors
}

/// `MapCSSTagChecker.addIfNotSimilar`: errors spanning several primitives are deduplicated
/// when description, primitives and highlighted objects all match.
fn add_if_not_similar(error: ValidationError, errors: &mut Vec<ValidationError>) {
    let duplicate = error.primitives.len() >= 2
        && errors.iter().any(|existing| similar(existing, &error));
    if !duplicate {
        errors.push(error);
    }
}

fn similar(a: &ValidationError, b: &ValidationError) -> bool {
    a.message == b.message
        && a.description == b.description
        && same_set(&a.primitives, &b.primitives)
}

fn same_set<T: PartialEq>(a: &[T], b: &[T]) -> bool {
    a.len() == b.len() && a.iter().all(|item| b.contains(item))
}

fn to_error(found: &Match) -> ValidationError {
    let fixes = match found.primitives.first().copied() {
        Some(primitive) => found
            .fixes
            .iter()
            .filter_map(|fix| match fix {
                ResolvedFix::Add { key, value } => Some(Fix::AddTag {
                    primitive,
                    key: key.clone(),
                    value: value.clone(),
                }),
                ResolvedFix::Remove { key } => Some(Fix::RemoveTag {
                    primitive,
                    key: key.clone(),
                }),
                ResolvedFix::ChangeKey { old_key, new_key } => Some(Fix::ChangeKey {
                    primitive,
                    old_key: old_key.clone(),
                    new_key: new_key.clone(),
                }),
                ResolvedFix::DeleteObject => Some(Fix::Delete(primitive)),
            })
            .collect(),
        None => Vec::new(),
    };
    ValidationError {
        test: TEST_NAME,
        message: found.message.clone(),
        description: found.description.clone(),
        severity: found.severity,
        primitives: found.primitives.clone(),
        fixes,
    }
}

fn all_rules() -> Vec<(&'static str, &'static [Rule])> {
    vec![
        ("unnecessary", unnecessary_rules()),
        ("combinations", combinations_rules()),
        ("numeric", numeric_rules()),
        ("deprecated", deprecated_rules()),
        ("addresses", addresses_rules()),
        ("geometry", geometry_rules()),
        ("highway", highway_rules()),
        ("multiple", multiple_rules()),
        ("relation", relation_rules()),
        ("religion", religion_rules()),
        ("territories", territories_rules()),
        ("wikipedia", wikipedia_rules()),
    ]
}

macro_rules! stylesheet_rules {
    ($name:ident, $file:literal) => {
        fn $name() -> &'static [Rule] {
            static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
            RULES.get_or_init(|| {
                crate::mapcss::parse_stylesheet(include_str!(concat!(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_the_stylesheets_over_the_data() {
        let data = rosm_core::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"><tag k="highway" v="ford"/></node>
                 <node id="2" lat="0" lon="1"><tag k="amenity" v="bench"/></node>
               </osm>"#,
        );
        let errors = run(&data);
        assert!(
            errors
                .iter()
                .any(|error| error.test == TEST_NAME && error.primitives == [Prim::Node(1)]),
            "{errors:?}"
        );
        assert!(!errors.iter().any(|error| error.primitives == [Prim::Node(2)]));
    }

    #[test]
    fn disabling_a_stylesheet_skips_its_tag_checker_rules() {
        let data = rosm_core::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"><tag k="highway" v="ford"/></node>
               </osm>"#,
        );
        assert!(!run(&data).is_empty());
        let all: BTreeSet<String> = STYLESHEETS
            .iter()
            .map(|(id, _)| (*id).to_owned())
            .collect();
        assert!(run_with(&data, &all).is_empty());
    }

    #[test]
    fn mapcss_fix_instructions_become_validation_fixes() {
        let data = rosm_core::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"/>
                 <node id="2" lat="0" lon="1"/>
                 <way id="10"><nd ref="1"/><nd ref="2"/>
                   <tag k="waterway" v="stream"/><tag k="bridge" v="yes"/></way>
                 <way id="11"><nd ref="1"/><nd ref="2"/>
                   <tag k="highway" v="residential"/><tag k="addr:postcode" v="12345"/></way>
               </osm>"#,
        );
        let errors = run(&data);
        assert!(
            errors.iter().any(|error| {
                error.primitives == [Prim::Way(10)]
                    && error.fixes.iter().any(|fix| matches!(
                        fix,
                        Fix::AddTag { key, value, .. } if key == "bridge" && value == "aqueduct"
                    ))
            }),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|error| {
                error.primitives == [Prim::Way(11)]
                    && error.fixes.iter().any(|fix| matches!(
                        fix,
                        Fix::ChangeKey { old_key, new_key, .. }
                            if old_key == "addr:postcode" && new_key == "postal_code"
                    ))
            }),
            "{errors:?}"
        );
    }
}
