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

use crate::mapcss::data::{DataSet, Tags};
use crate::mapcss::{
    Base, Cond, KeyPattern, LinkKind, Match, Op, ResolvedFix, Rule, Selector, TagCond,
};

const TEST_NAME: &str = "Tag checker (MapCSS based)";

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
#[cfg(test)]
pub fn run(data: &rosm_core::model::DataSet) -> Vec<ValidationError> {
    run_with(data, &BTreeSet::new())
}

/// The first tag key a selector's conditions require, in the form the rule
/// index understands.
#[derive(Clone, Copy, Debug)]
enum RequiredKey {
    Literal(&'static str),
    Regex(&'static str),
}

/// Rules that can be skipped when a primitive lacks a key: the first tag key
/// the selector's conditions require. `None` means the rule must be tried for
/// every primitive.
fn selector_required_key(selector: &'static Selector) -> Option<RequiredKey> {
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

fn condition_required_key(condition: &'static Cond) -> Option<RequiredKey> {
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
        KeyPattern::Literal(key) => Some(RequiredKey::Literal(key.as_str())),
        KeyPattern::Regex(pattern) => Some(RequiredKey::Regex(pattern.as_str())),
    }
}

/// A cheap necessary condition for a regex tag-key pattern: every key the
/// pattern matches must contain the literal prefix, suffix and/or substring
/// extracted here. `None` when the pattern yields nothing useful (for example
/// `^..$`, which matches almost any two-character key).
///
/// This is deliberately conservative: anything after a top-level `|`, inside a
/// group or a character class, or followed by an optional quantifier is not
/// treated as required.
#[derive(Clone, Debug)]
struct KeyFilter {
    prefix: Option<String>,
    suffix: Option<String>,
    contains: Option<String>,
}

impl KeyFilter {
    fn from_regex(pattern: &str) -> Option<Self> {
        // Case folding and Unicode classes make literal checks unsound.
        if pattern.contains("(?i)") || pattern.contains("(?-i)") {
            return None;
        }
        let bytes = pattern.as_bytes();
        let mut start = 0;
        let anchored_start = bytes.first() == Some(&b'^');
        if anchored_start {
            start = 1;
        }
        let mut end = bytes.len();
        let anchored_end = end > start && bytes[end - 1] == b'$' && !is_escaped(bytes, end - 1);
        if anchored_end {
            end -= 1;
        }

        // (run text, original start, original end, optional)
        let mut runs: Vec<(String, usize, usize, bool)> = Vec::new();
        let mut literal = String::new();
        let mut literal_start = 0;
        let mut in_class = false;
        let mut depth = 0usize;
        let mut index = start;
        let mut alternation = false;

        let flush = |literal: &mut String,
                     literal_start: usize,
                     literal_end: usize,
                     runs: &mut Vec<(String, usize, usize, bool)>,
                     optional: bool| {
            if !literal.is_empty() {
                runs.push((std::mem::take(literal), literal_start, literal_end, optional));
            }
        };

        while index < end {
            let byte = bytes[index];
            if in_class {
                if byte == b'\\' {
                    index += 2;
                    continue;
                }
                index += 1;
                if byte == b']' {
                    in_class = false;
                }
                continue;
            }
            match byte {
                b'\\' => {
                    if index + 1 < end && !bytes[index + 1].is_ascii_alphanumeric() {
                        if literal.is_empty() {
                            literal_start = index;
                        }
                        literal.push(bytes[index + 1] as char);
                        index += 2;
                    } else {
                        flush(&mut literal, literal_start, index, &mut runs, false);
                        index += 2;
                    }
                }
                b'[' => {
                    flush(&mut literal, literal_start, index, &mut runs, false);
                    in_class = true;
                    index += 1;
                }
                b'(' => {
                    flush(&mut literal, literal_start, index, &mut runs, false);
                    depth += 1;
                    index += 1;
                }
                b')' => {
                    flush(&mut literal, literal_start, index, &mut runs, false);
                    depth = depth.saturating_sub(1);
                    index += 1;
                }
                b'|' if depth == 0 => {
                    flush(&mut literal, literal_start, index, &mut runs, false);
                    alternation = true;
                    index += 1;
                }
                b'.' | b'^' | b'$' | b'*' | b'+' | b'?' | b'{' | b'}' => {
                    flush(&mut literal, literal_start, index, &mut runs, false);
                    index += 1;
                }
                _ => {
                    if depth == 0 {
                        if literal.is_empty() {
                            literal_start = index;
                        }
                        literal.push(byte as char);
                    }
                    index += 1;
                }
            }
        }
        flush(&mut literal, literal_start, end, &mut runs, false);

        if alternation {
            return None;
        }

        // A run directly before an optional quantifier is not required.
        let mut optional_flags = vec![false; runs.len()];
        for (position, run) in runs.iter().enumerate() {
            if run.2 < end && matches!(bytes[run.2], b'?' | b'*' | b'{') {
                optional_flags[position] = true;
            }
        }

        let prefix = if anchored_start {
            runs.iter()
                .enumerate()
                .find(|(position, run)| !optional_flags[*position] && run.1 == start)
                .map(|(_, run)| run.0.clone())
        } else {
            None
        };
        let suffix = if anchored_end {
            runs.iter()
                .enumerate()
                .rev()
                .find(|(position, run)| !optional_flags[*position] && run.2 == end)
                .map(|(_, run)| run.0.clone())
        } else {
            None
        };
        let contains = runs
            .iter()
            .enumerate()
            .filter(|(position, run)| {
                !optional_flags[*position]
                    && run.0 != prefix.as_deref().unwrap_or("")
                    && run.0 != suffix.as_deref().unwrap_or("")
            })
            .max_by_key(|(_, run)| run.0.len())
            .map(|(_, run)| run.0.clone());

        if prefix.is_none() && suffix.is_none() && contains.is_none() {
            return None;
        }
        Some(Self {
            prefix,
            suffix,
            contains,
        })
    }

    fn allows(&self, key: &str) -> bool {
        self.prefix.as_deref().is_none_or(|prefix| key.starts_with(prefix))
            && self.suffix.as_deref().is_none_or(|suffix| key.ends_with(suffix))
            && self.contains.as_deref().is_none_or(|part| key.contains(part))
    }
}

fn is_escaped(bytes: &[u8], position: usize) -> bool {
    let mut backslashes = 0;
    let mut index = position;
    while index > 0 && bytes[index - 1] == b'\\' {
        backslashes += 1;
        index -= 1;
    }
    backslashes % 2 == 1
}

/// The primitive kinds a selector's right-hand side can match, as bit flags.
const KIND_NODE: u8 = 1;
const KIND_WAY: u8 = 2;
const KIND_RELATION: u8 = 4;

fn prim_kind_index(prim: Prim) -> usize {
    match prim {
        Prim::Node(_) => 0,
        Prim::Way(_) => 1,
        Prim::Relation(_) => 2,
    }
}

fn base_kind_mask(base: Base) -> u8 {
    match base {
        Base::Any => KIND_NODE | KIND_WAY | KIND_RELATION,
        Base::Node => KIND_NODE,
        // `area` selectors match closed ways and multipolygon relations.
        Base::Way => KIND_WAY,
        Base::Area => KIND_WAY | KIND_RELATION,
        Base::Relation => KIND_RELATION,
    }
}

fn selector_kind_mask(selector: &Selector) -> u8 {
    match selector {
        Selector::General(general) => base_kind_mask(general.base),
        // The right-hand selector is matched against the primitive under test.
        Selector::Link(link) => selector_kind_mask(&link.right),
    }
}

/// For a child link selector whose right-hand side requires no key, the literal
/// key the left-hand (parent) selector requires. A primitive can only match the
/// selector when one of its parents has that key, so the checker can index the
/// rule by parent key instead of trying it for every primitive.
fn selector_parent_key(selector: &'static Selector) -> Option<&'static str> {
    let Selector::Link(link) = selector else {
        return None;
    };
    if link.kind != LinkKind::Child {
        return None;
    }
    let Selector::General(_) = link.left.as_ref() else {
        return None;
    };
    match selector_required_key(&link.left)? {
        RequiredKey::Literal(key) => Some(key),
        RequiredKey::Regex(_) => None,
    }
}

/// Rule lookup by tag key, JOSM's `MapCSSTagChecker.tagChecks`.
struct RuleIndex {
    /// Rules with no indexable guard, per primitive kind (node, way, relation).
    generic: [Vec<usize>; 3],
    /// Rules without a required key on the primitive itself, indexed by a key
    /// one of their parents must carry. Split by the child primitive kind.
    link_by_parent_key: std::collections::HashMap<&'static str, [Vec<usize>; 3]>,
    /// Which child kinds have parent-keyed rules, so the checker only walks
    /// parents when it can help.
    link_parent_kinds: [bool; 3],
    by_key: std::collections::HashMap<&'static str, Vec<usize>>,
    /// Rules whose required key is a regex, with a cheap necessary filter on
    /// the primitive's tag keys.
    by_key_regex: Vec<(KeyFilter, Vec<usize>)>,
    /// Selector kinds a rule can match, so a key hit on the wrong kind is skipped.
    masks: Vec<u8>,
}

fn index_rules(rules: &'static [Rule]) -> RuleIndex {
    let mut index = RuleIndex {
        generic: std::array::from_fn(|_| Vec::new()),
        link_by_parent_key: std::collections::HashMap::new(),
        link_parent_kinds: [false; 3],
        by_key: std::collections::HashMap::new(),
        by_key_regex: Vec::new(),
        masks: Vec::with_capacity(rules.len()),
    };
    for (rule_index, rule) in rules.iter().enumerate() {
        // `MapCSSTagChecker.createMapCSSTagCheckerIndex`: with
        // `validator.other=false`, Other rules without a `set` are not even
        // indexed (this also skips the expensive spatial Other rules).
        if matches!(rule.declaration.error, Some((Severity::Other, _)))
            && rule.declaration.sets.is_empty()
        {
            index.masks.push(0);
            continue;
        }
        let mut mask = 0;
        for selector in &rule.selectors {
            mask |= selector_kind_mask(selector);
        }
        index.masks.push(mask);
        for selector in &rule.selectors {
            let kinds = selector_kind_mask(selector);
            match selector_required_key(selector) {
                Some(RequiredKey::Literal(key)) => {
                    // The primitive under test must carry this key.
                    index.by_key.entry(key).or_default().push(rule_index);
                }
                Some(RequiredKey::Regex(pattern)) => {
                    // The primitive must carry a key the pattern can match.
                    if let Some(filter) = KeyFilter::from_regex(pattern) {
                        index
                            .by_key_regex
                            .push((filter, vec![rule_index]));
                    } else {
                        for (kind, list) in index.generic.iter_mut().enumerate() {
                            if kinds & (1 << kind) != 0 {
                                list.push(rule_index);
                            }
                        }
                    }
                }
                None => {
                    if let Some(parent_key) = selector_parent_key(selector) {
                        // The primitive need not carry a key, but a parent must.
                        let lists = index.link_by_parent_key.entry(parent_key).or_default();
                        for (kind, list) in lists.iter_mut().enumerate() {
                            if kinds & (1 << kind) != 0 {
                                list.push(rule_index);
                                index.link_parent_kinds[kind] = true;
                            }
                        }
                    } else {
                        // No key on either side: the rule has to see every
                        // primitive of the kinds its selectors accept.
                        for (kind, list) in index.generic.iter_mut().enumerate() {
                            if kinds & (1 << kind) != 0 {
                                list.push(rule_index);
                            }
                        }
                    }
                }
            }
        }
    }
    index
}

/// Calls `visit` with each primitive that references `prim` (a node's ways
/// and relations, a way's or relation's parent relations) and its tags.
fn for_each_parent_tags(ds: &DataSet, prim: Prim, mut visit: impl FnMut(Prim, &Tags)) {
    let (kind, id) = match prim {
        Prim::Node(id) => (0u8, id),
        Prim::Way(id) => (1, id),
        Prim::Relation(id) => (2, id),
    };
    if kind == 0
        && let Some(ways) = ds.node_ways().get(&id)
    {
        for way in ways {
            if let Some(way) = ds.way(*way) {
                visit(Prim::Way(way.id), &way.tags);
            }
        }
    }
    if let Some(relations) = ds.member_relations().get(&(kind, id)) {
        for relation in relations {
            if let Some(relation) = ds.relation(*relation) {
                visit(Prim::Relation(relation.id), &relation.tags);
            }
        }
    }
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
    // `ROSM_MAPCSS_TIMING` prints per-stylesheet wall times (and, with
    // `ROSM_MAPCSS_RULES`, the slowest rules), like the paint timing switch.
    let timing = std::env::var_os("ROSM_MAPCSS_TIMING").is_some();
    let rule_timing = timing && std::env::var_os("ROSM_MAPCSS_RULES").is_some();
    // JOSM visits one stylesheet at a time (`MapCSSTagChecker.visit` loops the sources
    // outside the primitives), so classes set by one stylesheet never leak into another.
    for (id, rules) in all_rules() {
        if disabled.contains(id) {
            continue;
        }
        let sheet_start = std::time::Instant::now();
        let mut rule_nanos = vec![0u128; rules.len()];
        let mut rule_calls = vec![0u64; rules.len()];
        let errors_before = errors.len();
        let index = index_rules(rules);
        // Parent-keyed rules: each parent's matching keys are turned into a bit
        // mask once, not once per child. A way with eight nodes would
        // otherwise scan and hash its tags eight times.
        let parent_keys: Vec<&'static str> = index.link_by_parent_key.keys().copied().collect();
        let parent_key_bits: std::collections::HashMap<&'static str, usize> = parent_keys
            .iter()
            .enumerate()
            .map(|(bit, key)| (*key, bit))
            .collect();
        let mut parent_masks: rosm_core::hash::IdMap<(u8, i64), u64> =
            rosm_core::hash::IdMap::default();
        let mut chosen = Vec::new();
        let mut link_cache = crate::mapcss::LinkMatchCache::new();
        for prim in &primitives {
            let mut classes = HashSet::new();
            let kind = prim_kind_index(*prim);
            chosen.clear();
            chosen.extend_from_slice(&index.generic[kind]);
            if let Some(tags) = crate::mapcss::expr::tags_of(&ds, *prim) {
                let bit = 1 << kind;
                for (key, _) in tags.iter() {
                    if let Some(list) = index.by_key.get(key) {
                        chosen.extend(list.iter().copied().filter(|&rule| {
                            index.masks[rule] & bit != 0
                        }));
                    }
                }
                if !index.by_key_regex.is_empty() {
                    for (key, _) in tags.iter() {
                        for (filter, list) in &index.by_key_regex {
                            if filter.allows(key) {
                                chosen.extend(list.iter().copied().filter(|&rule| {
                                    index.masks[rule] & bit != 0
                                }));
                            }
                        }
                    }
                }
            }
            if index.link_parent_kinds[kind] {
                for_each_parent_tags(&ds, *prim, |parent, tags| {
                    let (parent_kind, parent_id) = match parent {
                        Prim::Node(id) => (0u8, id),
                        Prim::Way(id) => (1, id),
                        Prim::Relation(id) => (2, id),
                    };
                    let key = (parent_kind, parent_id);
                    let mask = match parent_masks.get(&key) {
                        Some(&mask) => mask,
                        None => {
                            let mut mask = 0u64;
                            for (key, _) in tags.iter() {
                                if let Some(bit) = parent_key_bits.get(key) {
                                    mask |= 1 << bit;
                                }
                            }
                            parent_masks.insert(key, mask);
                            mask
                        }
                    };
                    for (bit, key) in parent_keys.iter().enumerate() {
                        if mask & (1 << bit) != 0 {
                            chosen.extend_from_slice(&index.link_by_parent_key[key][kind]);
                        }
                    }
                });
            }
            // Evaluate in stylesheet order so `set` classes reach later rules.
            chosen.sort_unstable();
            chosen.dedup();
            for &rule_index in &chosen {
                let rule_start = rule_timing.then(std::time::Instant::now);
                let matches =
                    rules[rule_index].evaluate_all_cached(&ds, *prim, &mut classes, &mut link_cache);
                if let Some(rule_start) = rule_start {
                    rule_nanos[rule_index] += rule_start.elapsed().as_nanos();
                    rule_calls[rule_index] += 1;
                }
                for found in matches {
                    if found.severity == Severity::Other
                        && rules[rule_index].declaration.sets.is_empty()
                    {
                        // `validator.other` is off by default. JOSM still runs
                        // Other rules that set a MapCSS class, because later
                        // rules depend on them, and reports their errors.
                        continue;
                    }
                    add_if_not_similar(to_error(&found, &ds), &mut errors);
                }
            }
        }
        if timing {
            eprintln!(
                "mapcss {id:<12} {:9.1} ms  {} rules, {} errors",
                sheet_start.elapsed().as_secs_f64() * 1000.0,
                rules.len(),
                errors.len() - errors_before,
            );
            if rule_timing {
                let mut slow: Vec<(u128, u64, usize)> = rule_nanos
                    .iter()
                    .zip(&rule_calls)
                    .enumerate()
                    .map(|(rule, (&nanos, &calls))| (nanos, calls, rule))
                    .filter(|(nanos, _, _)| *nanos > 0)
                    .collect();
                slow.sort_unstable_by(|a, b| b.0.cmp(&a.0));
                for (nanos, calls, rule) in slow.into_iter().take(8) {
                    let selectors: Vec<String> = rules[rule]
                        .selectors
                        .iter()
                        .map(|selector| format!("{selector:?}"))
                        .collect();
                    let text = selectors.join(" | ");
                    let text: String = text.chars().take(160).collect();
                    eprintln!(
                        "  rule {rule:4} {:9.1} ms  {calls:8} calls  {}",
                        nanos as f64 / 1e6,
                        text,
                    );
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

fn to_error(found: &Match, ds: &DataSet) -> ValidationError {
    let mut fixes: Vec<Fix> = match found.primitives.first().copied() {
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
    if matches!(
        found.message.as_str(),
        "Building inside building" | "Overlapping buildings"
    ) && let Some(fix) = contained_building_fix(found, ds)
    {
        fixes.push(fix);
    }
    ValidationError {
        test: TEST_NAME,
        message: found.message.clone(),
        description: found.description.clone(),
        severity: found.severity,
        primitives: found.primitives.clone(),
        fixes,
    }
}

/// The safe repair for "Overlapping buildings": when one closed building
/// outline lies fully inside the other and the contained way carries no tag of
/// its own (every key/value is already on the outer way) and no relation uses
/// it, the contained outline is a duplicate and can be deleted. Anything else
/// (a `building:part` with its own height, an inner courtyard mapped as a
/// building, a member of a multipolygon) stays report-only.
fn contained_building_fix(found: &Match, ds: &DataSet) -> Option<Fix> {
    let [a, b] = found.primitives.as_slice() else {
        return None;
    };
    let (outer, inner) = match (
        crate::mapcss::spatial::area_contains(ds, *a, *b),
        crate::mapcss::spatial::area_contains(ds, *b, *a),
    ) {
        (true, false) => (*a, *b),
        (false, true) => (*b, *a),
        _ => return None,
    };
    let Prim::Way(inner_id) = inner else {
        return None;
    };
    let inner_tags = crate::mapcss::expr::tags_of(ds, inner)?;
    let outer_tags = crate::mapcss::expr::tags_of(ds, outer)?;
    if !inner_tags
        .iter()
        .all(|(key, value)| outer_tags.get(key) == Some(value))
    {
        return None;
    }
    // A way used by a relation may be a multipolygon ring; deleting it would
    // break the relation.
    if ds.member_relations()
        .get(&(1u8, inner_id))
        .is_some_and(|relations| !relations.is_empty())
    {
        return None;
    }
    Some(Fix::Delete(Prim::Way(inner_id)))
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
                    "../../../resources/data/validator/",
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
    fn mapcss_fix_instructions_become_validation_fixes() {        let data = rosm_core::xml::parse_str(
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

    fn nested_buildings(inner_tags: &str) -> rosm_core::model::DataSet {
        rosm_core::xml::parse_str(&format!(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"/><node id="2" lat="0" lon="0.002"/>
                 <node id="3" lat="0.002" lon="0.002"/><node id="4" lat="0.002" lon="0"/>
                 <way id="10"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="4"/><nd ref="1"/>
                   <tag k="building" v="yes"/></way>
                 <node id="5" lat="0.0005" lon="0.0005"/><node id="6" lat="0.0005" lon="0.0015"/>
                 <node id="7" lat="0.0015" lon="0.0015"/><node id="8" lat="0.0015" lon="0.0005"/>
                 <way id="11"><nd ref="5"/><nd ref="6"/><nd ref="7"/><nd ref="8"/><nd ref="5"/>
                   {inner_tags}</way>
               </osm>"#
        ))
    }

    fn contained_building_fixes(data: &rosm_core::model::DataSet) -> Vec<Fix> {
        run(data)
            .into_iter()
            .find(|error| error.message == "Building inside building")
            .map(|error| error.fixes)
            .unwrap_or_else(|| panic!("no building inside building finding: {:?}", run(data)))
    }

    #[test]
    fn a_building_fully_inside_another_offers_deleting_the_contained_outline() {
        let data = nested_buildings(r#"<tag k="building" v="yes"/>"#);
        assert_eq!(
            contained_building_fixes(&data),
            vec![Fix::Delete(Prim::Way(11))]
        );
    }

    #[test]
    fn a_contained_building_with_its_own_tags_stays_report_only() {
        let data = nested_buildings(r#"<tag k="building" v="garage"/><tag k="height" v="10"/>"#);
        assert!(contained_building_fixes(&data).is_empty());
    }

    #[test]
    fn a_contained_building_used_by_a_relation_stays_report_only() {
        let mut data = nested_buildings(r#"<tag k="building" v="yes"/>"#);
        let mut relation = rosm_core::model::Relation::new(20);
        relation.tags.put("type", "multipolygon");
        relation.members = vec![rosm_core::model::Member {
            kind: "way".to_owned(),
            id: 11,
            role: "outer".to_owned(),
        }];
        data.insert_relation(relation);
        assert!(contained_building_fixes(&data).is_empty());
    }

    fn leaked_rules(text: &str) -> &'static [Rule] {
        Box::leak(crate::mapcss::parse_stylesheet(text).into_boxed_slice())
    }

    #[test]
    fn child_link_rules_are_indexed_by_the_key_their_parent_needs() {
        let rules = leaked_rules(
            r#"way[highway] > node { throwWarning: "node on highway"; }
               way[!barrier] > node { throwWarning: "node on any non-barrier way"; }
               node[amenity] { throwWarning: "amenity node"; }"#,
        );
        let index = index_rules(rules);
        let keyed = index
            .link_by_parent_key
            .get("highway")
            .expect("highway link rule indexed by parent key");
        assert_eq!(keyed[0], vec![0]);
        assert!(index.link_parent_kinds[0]);
        // The negated-barrier rule has no required key and must stay generic.
        assert!(index.generic[0].contains(&1));
        // The plain node rule is indexed by its own key and only for nodes.
        assert_eq!(index.by_key.get("amenity"), Some(&vec![2]));
        assert_eq!(index.masks[2], KIND_NODE);
        assert!(!index.generic[1].contains(&2));
    }

    #[test]
    fn regex_key_patterns_get_a_cheap_literal_guard() {
        let prefix = KeyFilter::from_regex("^gpx:").expect("prefix");
        assert!(prefix.allows("gpx:name"));
        assert!(!prefix.allows("name"));

        let suffix = KeyFilter::from_regex("^.*:lanes$").expect("suffix");
        assert!(suffix.allows("cycleway:lanes"));
        assert!(!suffix.allows("lanes"));

        let contains = KeyFilter::from_regex("^[^t][^i][^g].+_[0-9]$").expect("substring");
        assert!(contains.allows("foo_bar_1"));
        assert!(!contains.allows("foobar"));

        // No literal run: nothing to prefilter with.
        assert!(KeyFilter::from_regex("^[0-9]+$").is_none());
        // A top-level alternation has no shared literal.
        assert!(KeyFilter::from_regex("^a|^b").is_none());
    }

    #[test]
    fn link_rules_share_a_parent_match_cache_across_members() {
        let rules = leaked_rules(r#"way[highway] > node { throwWarning: "node on highway"; }"#);
        let data = rosm_core::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"/>
                 <node id="2" lat="0" lon="1"/>
                 <node id="3" lat="0" lon="2"/>
                 <way id="10"><nd ref="1"/><nd ref="2"/><tag k="highway" v="residential"/></way>
                 <way id="11"><nd ref="3"/><tag k="building" v="yes"/></way>
               </osm>"#,
        );
        let ds = DataSet::from_core(&data);
        let mut cache = crate::mapcss::LinkMatchCache::new();
        let mut classes = HashSet::new();
        for node in [1, 2] {
            let matches =
                rules[0].evaluate_all_cached(&ds, Prim::Node(node), &mut classes, &mut cache);
            assert_eq!(matches.len(), 1, "node {node} should match via its highway way");
        }
        let matches = rules[0].evaluate_all_cached(&ds, Prim::Node(3), &mut classes, &mut cache);
        assert!(matches.is_empty(), "a building way is not a highway");
    }

    #[test]
    fn first_and_last_index_link_checks_only_look_at_the_ends() {
        let first = leaked_rules(r#"way >[index=1] node { throwWarning: "first node"; }"#);
        let last = leaked_rules(r#"way >[index=-1] node { throwWarning: "last node"; }"#);
        let data = rosm_core::xml::parse_str(
            r#"<osm version="0.6">
                 <node id="1" lat="0" lon="0"/>
                 <node id="2" lat="0" lon="1"/>
                 <node id="3" lat="0" lon="2"/>
                 <way id="10"><nd ref="1"/><nd ref="2"/><nd ref="3"/></way>
               </osm>"#,
        );
        let ds = DataSet::from_core(&data);
        let mut cache = crate::mapcss::LinkMatchCache::new();
        let mut classes = HashSet::new();
        for (node, first_match, last_match) in [(1, true, false), (2, false, false), (3, false, true)]
        {
            let first_matches =
                first[0].evaluate_all_cached(&ds, Prim::Node(node), &mut classes, &mut cache);
            assert_eq!(first_matches.len(), usize::from(first_match), "first node {node}");
            let last_matches =
                last[0].evaluate_all_cached(&ds, Prim::Node(node), &mut classes, &mut cache);
            assert_eq!(last_matches.len(), usize::from(last_match), "last node {node}");
        }
    }
}
