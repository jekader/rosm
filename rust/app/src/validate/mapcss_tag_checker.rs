//! `MapCSSTagChecker` backed by the MapCSS parser.
//!
//! The validator rules live in `resources/data/validator/*.mapcss`; each stylesheet is
//! parsed once at first use and evaluated per primitive. Rules may set MapCSS classes
//! (`set foo;`) that later rules of the same stylesheet test (`.foo` / `!.foo`), and child
//! selectors (`way[...] > node[...]`) attach the matched parent to the error, as JOSM's
//! `Environment` does.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use crate::osm::{DataSet, Tags};
use crate::validate::mapcss::{
    self, Base, Cond, KeyPattern, LinkKind, Match, Op, Rule, Selector, TagCond,
};
use crate::validate::{Prim, Severity, TestError, java_string_hash};

const TEST_CLASS: &str =
    "org.openstreetmap.josm.data.validation.tests.MapCSSTagChecker$MapCSSTagCheckerAndRule";
const TEST_NAME: &str = "Tag checker (MapCSS based)";

pub fn run(ds: &DataSet) -> Vec<TestError> {
    run_sheets(ds, all_rules())
}

fn run_sheets(ds: &DataSet, sheets: Vec<&[Rule]>) -> Vec<TestError> {
    run_sheets_with(ds, sheets, true)
}

/// Runs the stylesheets over the data set. `indexed` switches between the rule index and
/// the plain per-rule scan; the equality test drives both over the same input.
fn run_sheets_with(ds: &DataSet, sheets: Vec<&[Rule]>, indexed: bool) -> Vec<TestError> {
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
    let mut chosen: Vec<usize> = Vec::new();
    // JOSM visits one stylesheet at a time (`MapCSSTagChecker.visit` loops the sources
    // outside the primitives), so classes set by one stylesheet never leak into another.
    for rules in sheets {
        let started = std::time::Instant::now();
        let traced = std::env::var_os("ROSM_VALIDATE_TRACE").is_some();
        let mut rule_times = vec![std::time::Duration::ZERO; rules.len()];
        crate::validate::trace(&format!(
            "mapcss_tag_checker stylesheet start: {} rules, {} primitives",
            rules.len(),
            primitives.len()
        ));
        let index = indexed.then(|| RuleIndex::build(rules));
        // The mask bits belong to this stylesheet's parent keys, so the cache cannot be
        // shared across stylesheets.
        let mut parent_masks: HashMap<(u8, i64), u64> = HashMap::new();
        for prim in &primitives {
            let mut classes = HashSet::new();
            if let Some(index) = &index {
                index.candidates(ds, *prim, &mut chosen, &mut parent_masks);
                // Evaluate in stylesheet order so `set` classes reach later rules and the
                // messages keep JOSM's order.
                chosen.sort_unstable();
                chosen.dedup();
            } else {
                chosen.clear();
                chosen.extend(0..rules.len());
            }
            for &rule_index in &chosen {
                let rule = &rules[rule_index];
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

// ---------------------------------------------------------------------------------------
// Rule index
// ---------------------------------------------------------------------------------------

/// The first tag key a selector's conditions require, in the form the rule index
/// understands.
#[derive(Clone, Copy, Debug)]
enum RequiredKey<'a> {
    Literal(&'a str),
    Regex(&'a str),
}

/// The first tag key a selector's conditions require. `None` means the rule has to be
/// tried for every primitive of the selector's kinds.
fn selector_required_key(selector: &Selector) -> Option<RequiredKey<'_>> {
    match selector {
        Selector::General(general) => general.conditions.iter().find_map(condition_required_key),
        // The right-hand selector is the one matched against the primitive under test;
        // the left side applies to its parent or child.
        Selector::Link(link) => selector_required_key(&link.right),
    }
}

fn condition_required_key(condition: &Cond) -> Option<RequiredKey<'_>> {
    let (key, required) = match condition {
        Cond::Tag(TagCond::Key { key, negated, .. }) => (key, !negated),
        Cond::Tag(TagCond::Compare { key, op, .. }) => (key, !matches!(op, Op::Ne | Op::NRegex)),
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

/// A cheap necessary condition for a regex tag-key pattern: every key the pattern matches
/// must contain the literal prefix, suffix and/or substring extracted here. `None` when
/// the pattern yields nothing useful (for example `^..$`, which matches almost any
/// two-character key).
///
/// This is deliberately conservative: anything after a top-level `|`, inside a group or a
/// character class, or followed by an optional quantifier is not treated as required.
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
                runs.push((
                    std::mem::take(literal),
                    literal_start,
                    literal_end,
                    optional,
                ));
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
                    if index + 1 < end {
                        let escaped = bytes[index + 1];
                        // Escapes that swallow more than the next character (hex,
                        // unicode, named properties/groups, quoted literals,
                        // backreferences) would make what follows look literal.
                        // Give up instead of guessing.
                        if escaped.is_ascii_digit()
                            || matches!(
                                escaped,
                                b'x' | b'u' | b'p' | b'P' | b'Q' | b'E' | b'k' | b'c'
                            )
                        {
                            return None;
                        }
                        if !escaped.is_ascii_alphanumeric() {
                            if literal.is_empty() {
                                literal_start = index;
                            }
                            literal.push(escaped as char);
                        } else {
                            flush(&mut literal, literal_start, index, &mut runs, false);
                        }
                    } else {
                        flush(&mut literal, literal_start, index, &mut runs, false);
                    }
                    index += 2;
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
        self.prefix
            .as_deref()
            .is_none_or(|prefix| key.starts_with(prefix))
            && self
                .suffix
                .as_deref()
                .is_none_or(|suffix| key.ends_with(suffix))
            && self
                .contains
                .as_deref()
                .is_none_or(|part| key.contains(part))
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

fn prim_kind_index(prim: Prim) -> usize {
    match prim {
        Prim::Node(_) => 0,
        Prim::Way(_) => 1,
        Prim::Relation(_) => 2,
    }
}

fn prim_kind_id(prim: Prim) -> (u8, i64) {
    match prim {
        Prim::Node(id) => (0, id),
        Prim::Way(id) => (1, id),
        Prim::Relation(id) => (2, id),
    }
}

/// For a child link selector whose right-hand side requires no key, the literal key the
/// left-hand (parent) selector requires. A primitive can only match the selector when one
/// of its parents has that key, so the checker indexes the rule by parent key instead of
/// trying it for every primitive.
fn selector_parent_key(selector: &Selector) -> Option<&str> {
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

/// Calls `visit` with each primitive that references `prim` (a node's ways and relations,
/// a way's or relation's parent relations) and its tags.
fn for_each_parent_tags(ds: &DataSet, prim: Prim, mut visit: impl FnMut(Prim, &Tags)) {
    let referrers = ds.referrers();
    let (kind, id) = prim_kind_id(prim);
    if kind == 0
        && let Some(ways) = referrers.node_ways.get(&id)
    {
        for way in ways {
            if let Some(way) = ds.way(*way) {
                visit(Prim::Way(way.id), &way.tags);
            }
        }
    }
    let relations = match kind {
        0 => referrers.node_relations.get(&id),
        1 => referrers.way_relations.get(&id),
        _ => referrers.relation_relations.get(&id),
    };
    if let Some(relations) = relations {
        for relation in relations {
            if let Some(relation) = ds.relation(*relation) {
                visit(Prim::Relation(relation.id), &relation.tags);
            }
        }
    }
}

/// Rule lookup by required tag key, the same shape as JOSM's
/// `MapCSSTagChecker.createMapCSSTagCheckerIndex`: a rule is only tried for a primitive
/// that carries a key one of its selectors requires (or whose parent does, for child
/// selectors), so a stylesheet with 346 rules no longer evaluates all 346 for every one of
/// 400k primitives.
struct RuleIndex {
    /// Rules with no indexable guard, per primitive kind (node, way, relation).
    generic: [Vec<usize>; 3],
    /// Rules without a required key on the primitive itself, indexed by a key one of
    /// their parents must carry. Split by the child primitive kind.
    link_by_parent_key: HashMap<String, [Vec<usize>; 3]>,
    /// Which child kinds have parent-keyed rules, so the checker only walks parents when
    /// it can help.
    link_parent_kinds: [bool; 3],
    /// `link_by_parent_key`'s keys with a stable bit each, for the per-parent key mask.
    parent_keys: Vec<String>,
    parent_key_bits: HashMap<String, usize>,
    by_key: HashMap<String, Vec<usize>>,
    /// Rules whose required key is a regex, with a cheap necessary filter on the
    /// primitive's tag keys.
    by_key_regex: Vec<(KeyFilter, Vec<usize>)>,
    /// Selector kinds a rule can match, so a key hit on the wrong kind is skipped.
    masks: Vec<u8>,
}

impl RuleIndex {
    fn build(rules: &[Rule]) -> RuleIndex {
        let mut index = RuleIndex {
            generic: std::array::from_fn(|_| Vec::new()),
            link_by_parent_key: HashMap::new(),
            link_parent_kinds: [false; 3],
            parent_keys: Vec::new(),
            parent_key_bits: HashMap::new(),
            by_key: HashMap::new(),
            by_key_regex: Vec::new(),
            masks: Vec::with_capacity(rules.len()),
        };
        for (rule_index, rule) in rules.iter().enumerate() {
            // `validator.other` is off in the CLI, so an Other rule without a `set` can
            // neither report nor change the classes later rules see. Skipping it also
            // skips the expensive spatial Other rules.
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
                        index
                            .by_key
                            .entry(key.to_string())
                            .or_default()
                            .push(rule_index);
                    }
                    Some(RequiredKey::Regex(pattern)) => {
                        // The primitive must carry a key the pattern can match.
                        if let Some(filter) = KeyFilter::from_regex(pattern) {
                            index.by_key_regex.push((filter, vec![rule_index]));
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
                            let lists = index
                                .link_by_parent_key
                                .entry(parent_key.to_string())
                                .or_default();
                            for (kind, list) in lists.iter_mut().enumerate() {
                                if kinds & (1 << kind) != 0 {
                                    list.push(rule_index);
                                    index.link_parent_kinds[kind] = true;
                                }
                            }
                        } else {
                            // No key on either side: the rule has to see every primitive
                            // of the kinds its selectors accept.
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
        index.parent_keys = index.link_by_parent_key.keys().cloned().collect();
        index.parent_key_bits = index
            .parent_keys
            .iter()
            .enumerate()
            .map(|(bit, key)| (key.clone(), bit))
            .collect();
        index
    }

    /// Fills `chosen` with the rules that can possibly match `prim`, in no particular
    /// order (the caller sorts and deduplicates to restore stylesheet order).
    fn candidates(
        &self,
        ds: &DataSet,
        prim: Prim,
        chosen: &mut Vec<usize>,
        parent_masks: &mut HashMap<(u8, i64), u64>,
    ) {
        let kind = prim_kind_index(prim);
        chosen.clear();
        chosen.extend_from_slice(&self.generic[kind]);
        if let Some(tags) = mapcss::expr::tags_of(ds, prim) {
            let bit = 1 << kind;
            for (key, _) in tags.iter() {
                if let Some(list) = self.by_key.get(key) {
                    chosen.extend(
                        list.iter()
                            .copied()
                            .filter(|&rule| self.masks[rule] & bit != 0),
                    );
                }
            }
            if !self.by_key_regex.is_empty() {
                for (key, _) in tags.iter() {
                    for (filter, list) in &self.by_key_regex {
                        if filter.allows(key) {
                            chosen.extend(
                                list.iter()
                                    .copied()
                                    .filter(|&rule| self.masks[rule] & bit != 0),
                            );
                        }
                    }
                }
            }
        }
        if self.link_parent_kinds[kind] {
            for_each_parent_tags(ds, prim, |parent, tags| {
                let key = prim_kind_id(parent);
                let mask = match parent_masks.get(&key) {
                    Some(&mask) => mask,
                    None => {
                        let mut mask = 0u64;
                        for (key, _) in tags.iter() {
                            if let Some(bit) = self.parent_key_bits.get(key) {
                                mask |= 1 << bit;
                            }
                        }
                        parent_masks.insert(key, mask);
                        mask
                    }
                };
                for (bit, key) in self.parent_keys.iter().enumerate() {
                    if mask & (1 << bit) != 0 {
                        chosen.extend_from_slice(&self.link_by_parent_key[key][kind]);
                    }
                }
            });
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::{Node, Way};

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        let mut tags = Tags::new();
        for (key, value) in pairs {
            tags.put(*key, *value);
        }
        tags
    }

    fn dataset() -> DataSet {
        let mut ds = DataSet::default();
        ds.nodes.push(Node {
            id: 1,
            lon: 0.0,
            lat: 0.0,
            tags: tags(&[("height", "2")]),
        });
        ds.nodes.push(Node {
            id: 2,
            lon: 0.1,
            lat: 0.0,
            tags: tags(&[("building", "yes")]),
        });
        ds.nodes.push(Node {
            id: 3,
            lon: 0.2,
            lat: 0.0,
            tags: tags(&[("name", "x")]),
        });
        ds.nodes.push(Node {
            id: 4,
            lon: 0.3,
            lat: 0.0,
            tags: Tags::new(),
        });
        ds.ways.push(Way {
            id: 10,
            nodes: vec![1, 2],
            tags: tags(&[("height", "3"), ("building", "yes")]),
        });
        ds.ways.push(Way {
            id: 11,
            nodes: vec![2, 3],
            tags: tags(&[("addr:street", "Main")]),
        });
        ds.ways.push(Way {
            id: 12,
            nodes: vec![3, 4],
            tags: Tags::new(),
        });
        ds.ways.push(Way {
            id: 13,
            nodes: vec![4, 1],
            tags: tags(&[("height", "5")]),
        });
        ds.rebuild_indexes();
        ds
    }

    fn findings(ds: &DataSet, rules: &[Rule], indexed: bool) -> Vec<TestError> {
        run_sheets_with(ds, vec![rules], indexed)
    }

    fn summary(errors: &[TestError]) -> Vec<(String, Option<String>, Vec<Prim>, Vec<Prim>)> {
        errors
            .iter()
            .map(|error| {
                (
                    error.message.clone(),
                    error.description.clone(),
                    error.primitives.clone(),
                    error.highlighted.clone(),
                )
            })
            .collect()
    }

    #[test]
    fn index_matches_the_per_rule_scan_with_overlapping_selectors() {
        // Overlapping selectors (`height` and `building` can both match way 10), a
        // negation, a regex key, a `!=` that must stay unindexed (it matches when the key
        // is absent), a class set by an earlier rule, and a child selector indexed by its
        // parent's key.
        let rules = mapcss::parse_stylesheet(
            r#"
            way[height] { set tall; throwWarning: "height"; }
            way[building] { throwWarning: "building"; }
            way[!name] { throwWarning: "no name"; }
            way[/^addr:/] { throwWarning: "addr key"; }
            way[height!=5] { throwWarning: "height not 5"; }
            way.tall { throwWarning: "tall"; }
            way[height] > node { throwWarning: "node of tall way"; }
            "#,
        );
        assert_eq!(rules.len(), 7);
        let ds = dataset();
        let scanned = findings(&ds, &rules, false);
        let indexed = findings(&ds, &rules, true);
        assert!(!scanned.is_empty());
        assert_eq!(summary(&scanned), summary(&indexed));
    }

    #[test]
    fn index_matches_the_per_rule_scan_across_stylesheets() {
        // Different stylesheets have different parent-key bit assignments; a mask cached
        // from one must not hide a rule in the next.
        let first =
            mapcss::parse_stylesheet(r#"way[height] > node { throwWarning: "height node"; }"#);
        let second =
            mapcss::parse_stylesheet(r#"way[building] > node { throwWarning: "building node"; }"#);
        let ds = dataset();
        let scanned = run_sheets_with(&ds, vec![&first, &second], false);
        let indexed = run_sheets_with(&ds, vec![&first, &second], true);
        assert!(!scanned.is_empty());
        assert_eq!(summary(&scanned), summary(&indexed));
    }

    #[test]
    fn key_filter_keeps_a_necessary_literal_part_of_a_regex() {
        let filter = KeyFilter::from_regex("^addr:").unwrap();
        assert!(filter.allows("addr:street"));
        assert!(!filter.allows("name"));
        let filter = KeyFilter::from_regex("^[^t][^i][^g].+_[0-9]$").unwrap();
        assert!(filter.allows("foo_1"));
        assert!(!filter.allows("foo"));
        // An alternation has no required literal.
        assert!(KeyFilter::from_regex("^(a|b)$").is_none());
        // Multi-character escapes make the remaining text look literal; give up.
        assert!(KeyFilter::from_regex(r"^x\p{L}$").is_none());
        assert!(KeyFilter::from_regex(r"^\x41$").is_none());
    }
}
