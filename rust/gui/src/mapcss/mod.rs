//! A MapCSS parser and evaluator for the JOSM validator rule subset.
//!
//! This follows JOSM's `MapCSSParser` grammar for the constructs the validator stylesheets
//! use: base selectors (`*`, `node`, `way`, `relation`, `area`), tag conditions (key,
//! key/value with the string, numeric, one-of and regex operators), class and pseudo-class
//! conditions, expression conditions (`eval(...)`, comparisons, function calls), and child
//! (`>`) / parent (`<`) selectors with link conditions (`[index=1]`, `[index=-1]`,
//! `[role=...]`, `:sameTags`).
//!
//! A rule is evaluated against one primitive at a time. A child selector matches when the
//! right-hand selector matches the primitive and one of its referrers matches the left-hand
//! selector (and the link conditions at the position of the primitive); a parent selector
//! matches when the right-hand selector matches the primitive and one of its children
//! matches the left-hand selector. Matching fills a [`MatchState`] the error builder uses
//! for the extra primitive and index information, as `Environment` does in JOSM.
//!
//! Expressions live in [`expr`]; unsupported constructs make a selector not match rather
//! than being misinterpreted.

pub mod checker;
pub mod data;
pub mod expr;
mod spatial;

use std::collections::HashSet;

use crate::mapcss::data::{DataSet, Tags};
use crate::mapcss::data::{is_tagged, Prim, Severity};

use self::expr::{EvalEnv, Expr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    Any,
    Node,
    Way,
    Relation,
    Area,
}

#[derive(Clone, Debug)]
pub enum KeyPattern {
    Literal(String),
    Regex(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyMatch {
    Eq,
    True,
    False,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Eq,
    Ne,
    Greater,
    GreaterEq,
    Less,
    LessEq,
    Regex,
    NRegex,
    OneOf,
    BeginsWith,
    EndsWith,
    Contains,
}

/// Compiled regular expressions keyed by pattern.
///
/// The validator stylesheets are matched against every primitive, and the map
/// paint style against every drawn primitive; compiling the same pattern per
/// match dominates those runs. The cache turns it into a hash lookup. Invalid
/// patterns are cached as `None` too.
pub(crate) fn regex(pattern: &str) -> Option<fancy_regex::Regex> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<String, Option<fancy_regex::Regex>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    guard
        .entry(pattern.to_owned())
        .or_insert_with(|| fancy_regex::Regex::new(pattern).ok())
        .clone()
}

impl Op {
    fn eval(self, test: Option<&str>, prototype: &str) -> bool {
        match test {
            None => matches!(self, Op::Ne | Op::NRegex),
            Some(test) => match self {
                Op::Eq => test == prototype,
                Op::Ne => test != prototype,
                Op::Greater | Op::GreaterEq | Op::Less | Op::LessEq => {
                    let (Ok(test), Ok(prototype)) =
                        (test.parse::<f64>(), prototype.parse::<f64>())
                    else {
                        return false;
                    };
                    match self {
                        Op::Greater => test > prototype,
                        Op::GreaterEq => test >= prototype,
                        Op::Less => test < prototype,
                        _ => test <= prototype,
                    }
                }
                Op::Regex | Op::NRegex => {
                    let matches = regex(prototype)
                        .map(|regex| regex.is_match(test).unwrap_or(false))
                        .unwrap_or(false);
                    if self == Op::Regex {
                        matches
                    } else {
                        !matches
                    }
                }
                Op::OneOf => test
                    .split(';')
                    .map(str::trim)
                    .any(|part| part == prototype),
                Op::BeginsWith => test.starts_with(prototype),
                Op::EndsWith => test.ends_with(prototype),
                Op::Contains => test.contains(prototype),
            },
        }
    }
}

/// A tag condition (`[k]`, `[!k]`, `[k=v]`, `[k!=v]`, `[k=~/re/]`, …).
#[derive(Clone, Debug)]
pub enum TagCond {
    Key {
        key: KeyPattern,
        negated: bool,
        match_type: KeyMatch,
        /// The compiled key regex, so a match does not hash the pattern and
        /// lock the global cache for every primitive.
        key_regex: Option<fancy_regex::Regex>,
    },
    Compare {
        key: KeyPattern,
        op: Op,
        value: String,
        consider_val_as_key: bool,
        key_regex: Option<fancy_regex::Regex>,
        value_regex: Option<fancy_regex::Regex>,
    },
}

impl TagCond {
    fn key_pattern(&self) -> &KeyPattern {
        match self {
            TagCond::Key { key, .. } | TagCond::Compare { key, .. } => key,
        }
    }

    /// The matched tag, for `{n.key}`/`{n.value}`/`{n.tag}` placeholders.
    pub fn as_tag(&self, tags: &Tags) -> (String, Option<String>) {
        let key = match self.key_pattern() {
            KeyPattern::Literal(key) => key.clone(),
            KeyPattern::Regex(pattern) => tags
                .iter()
                .map(|(key, _)| key)
                .find(|key| {
                    regex(pattern)
                        .map(|regex| regex.is_match(key).unwrap_or(false))
                        .unwrap_or(false)
                })
                .unwrap_or(pattern.as_str())
                .to_string(),
        };
        let value = match self {
            TagCond::Key { .. } => tags.get(&key).map(str::to_string),
            TagCond::Compare { value, .. } => Some(value.clone()),
        };
        (key, value)
    }

    pub(crate) fn matches(&self, tags: &Tags) -> bool {
        match self {
            TagCond::Key {
                key,
                negated,
                match_type,
                key_regex,
            } => {
                let result = match key {
                    KeyPattern::Literal(key) => match match_type {
                        KeyMatch::Eq => tags.contains_key(key),
                        KeyMatch::True => tags.get(key).is_some_and(is_true),
                        KeyMatch::False => tags.get(key).is_some_and(is_false),
                    },
                    KeyPattern::Regex(pattern) => {
                        let found = tags.iter().any(|(key, _)| {
                            regex_matches(key_regex.as_ref(), pattern, key)
                        });
                        match match_type {
                            KeyMatch::Eq => found,
                            _ => false,
                        }
                    }
                };
                result != *negated
            }
            TagCond::Compare {
                key,
                op,
                value,
                consider_val_as_key,
                key_regex,
                value_regex,
            } => match key {
                KeyPattern::Literal(key) => {
                    let test = tags.get(key);
                    let prototype = if *consider_val_as_key {
                        tags.get(value).unwrap_or(value)
                    } else {
                        value.as_str()
                    };
                    if !consider_val_as_key
                        && matches!(op, Op::Regex | Op::NRegex)
                        && value_regex.is_some()
                    {
                        // The pattern is fixed (`value`), so use the compiled
                        // regex instead of the prototype lookup.
                        let matched = test.is_some_and(|test| {
                            regex_matches(value_regex.as_ref(), value, test)
                        });
                        return if *op == Op::Regex { matched } else { !matched };
                    }
                    op.eval(test, prototype)
                }
                KeyPattern::Regex(pattern) => tags.iter().any(|(key, tag_value)| {
                    regex_matches(key_regex.as_ref(), pattern, key)
                        && if !consider_val_as_key
                            && matches!(op, Op::Regex | Op::NRegex)
                            && value_regex.is_some()
                        {
                            let matched =
                                regex_matches(value_regex.as_ref(), value, tag_value);
                            if *op == Op::Regex { matched } else { !matched }
                        } else {
                            op.eval(Some(tag_value), value)
                        }
                }),
            },
        }
    }
}

/// Match `text` against a compiled regex, falling back to the global cache
/// when the condition was built without one (an invalid pattern stays
/// non-matching, as before).
fn regex_matches(
    compiled: Option<&fancy_regex::Regex>,
    pattern: &str,
    text: &str,
) -> bool {
    match compiled {
        Some(regex) => regex.is_match(text).unwrap_or(false),
        None => regex(pattern)
            .map(|regex| regex.is_match(text).unwrap_or(false))
            .unwrap_or(false),
    }
}

/// One condition of a selector.
#[derive(Clone, Debug)]
pub enum Cond {
    Tag(TagCond),
    Class { name: String, negated: bool },
    Pseudo { name: String, negated: bool },
    Expr(Expr),
}

impl Cond {
    fn applies(&self, env: &Env, osm: Prim, state: &MatchState) -> bool {
        match self {
            Cond::Tag(condition) => expr::tags_of(env.ds, osm)
                .map(|tags| condition.matches(tags))
                .unwrap_or(false),
            Cond::Class { name, negated } => {
                env.classes.contains(name) != *negated
            }
            Cond::Pseudo { name, negated } => {
                pseudo_applies(env, osm, state, name) != *negated
            }
            Cond::Expr(expression) => {
                expr::eval(expression, &eval_env(env, osm, state)).truthy()
            }
        }
    }

    /// The tag this condition matched, for placeholder substitution.
    fn as_tag(&self, env: &Env, osm: Prim) -> Option<(String, Option<String>)> {
        match self {
            Cond::Tag(condition) => expr::tags_of(env.ds, osm).map(|tags| condition.as_tag(tags)),
            _ => None,
        }
    }
}

fn eval_env<'a>(env: &'a Env<'a>, osm: Prim, state: &MatchState) -> EvalEnv<'a> {
    let mut eval_env = EvalEnv::new(env.ds, osm);
    eval_env.parent = state.parent;
    eval_env.child = state.child;
    eval_env.index = state.index;
    eval_env.count = state.count;
    eval_env
}

fn is_true(value: &str) -> bool {
    matches!(value, "true" | "yes" | "1" | "on")
}

fn is_false(value: &str) -> bool {
    matches!(value, "false" | "no" | "0" | "off")
}

/// Normalizes a pseudo-class name like JOSM (`:sameTags` == `:same-tags` == `:same_tags`).
fn clean_pseudo(name: &str) -> String {
    name.to_lowercase().replace(['-', '_'], "")
}

fn pseudo_applies(env: &Env, osm: Prim, state: &MatchState, name: &str) -> bool {
    let ds = env.ds;
    match clean_pseudo(name).as_str() {
        "closed" => match osm {
            Prim::Way(id) => ds.way(id).is_some_and(|way| way.is_closed()),
            Prim::Relation(id) => ds.relation(id).is_some_and(is_multipolygon),
            Prim::Node(_) => false,
        },
        "closed2" => match osm {
            Prim::Way(id) => ds.way(id).is_some_and(|way| way.is_closed()),
            Prim::Relation(id) => ds.relation(id).is_some_and(is_multipolygon),
            Prim::Node(_) => false,
        },
        "new" => prim_id(osm) < 0,
        "modified" => prim_id(osm) < 0,
        "tagged" => expr::tags_of(ds, osm).is_some_and(is_tagged),
        "sametags" => {
            let other = state.child.or(state.parent);
            match (expr::tags_of(ds, osm), other.and_then(|other| expr::tags_of(ds, other))) {
                (Some(tags), Some(other)) => same_interesting_tags(tags, other),
                _ => false,
            }
        }
        "areastyle" => match osm {
            Prim::Way(id) => ds.way(id).is_some_and(|way| way.has_area_style()),
            Prim::Relation(id) => ds.relation(id).is_some_and(is_multipolygon),
            Prim::Node(_) => false,
        },
        "unconnected" => match osm {
            Prim::Node(id) => !ds.node_ways().contains_key(&id),
            _ => false,
        },
        "connection" => match osm {
            Prim::Node(id) => ds.node_ways().get(&id).is_some_and(|ways| ways.len() >= 2),
            _ => false,
        },
        "completelydownloaded" => completely_downloaded(ds, osm),
        "indownloadedarea" => in_downloaded_area(ds, osm),
        "righthandtraffic" => expr::is_right_hand_traffic(ds, osm),
        "clockwise" | "anticlockwise" => {
            let clockwise = expr::way_is_clockwise(ds, osm).unwrap_or(false);
            clockwise == (clean_pseudo(name) == "clockwise")
        }
        _ => false,
    }
}

fn prim_id(prim: Prim) -> i64 {
    match prim {
        Prim::Node(id) | Prim::Way(id) | Prim::Relation(id) => id,
    }
}

fn is_multipolygon(relation: &crate::mapcss::data::Relation) -> bool {
    matches!(
        relation.tags.get("type"),
        Some("multipolygon") | Some("boundary")
    )
}

fn completely_downloaded(ds: &DataSet, prim: Prim) -> bool {
    match prim {
        Prim::Node(id) => ds.node(id).is_some(),
        Prim::Way(id) => ds.way(id).is_some_and(|way| {
            way.nodes.iter().all(|node| ds.node(*node).is_some())
        }),
        Prim::Relation(id) => ds.relation(id).is_some_and(|relation| {
            relation.members.iter().all(|(kind, member, _)| {
                match kind.as_str() {
                    "node" => ds.node(*member).is_some(),
                    "way" => ds.way(*member).is_some(),
                    "relation" => ds.relation(*member).is_some(),
                    _ => false,
                }
            })
        }),
    }
}

/// `ConditionFactory.inDownloadedArea`: `InDataSourceArea(false)`. A node is in
/// the area when it lies inside the bounds, a way when every node does
/// (`Way.isOutsideDownloadArea`), and a relation always (JOSM returns false
/// from `Relation.isOutsideDownloadArea`).
fn in_downloaded_area(ds: &DataSet, prim: Prim) -> bool {
    let Some(bounds) = ds.bounds else {
        return false;
    };
    fn in_area(ds: &DataSet, bounds: crate::mapcss::data::Bounds, prim: Prim) -> bool {
        match prim {
            Prim::Node(id) => ds
                .node(id)
                .is_some_and(|node| bounds.contains(node.lon, node.lat)),
            Prim::Way(id) => ds.way(id).is_some_and(|way| {
                // `Way.isOutsideDownloadArea`: any node outside makes the whole
                // way outside, so every node must be inside.
                !way.nodes.is_empty()
                    && way
                        .nodes
                        .iter()
                        .all(|node| in_area(ds, bounds, Prim::Node(*node)))
            }),
            Prim::Relation(_) => {
                // `Relation.isOutsideDownloadArea` is always false.
                true
            }
        }
    }
    in_area(ds, bounds, prim)
}

/// `OsmPrimitive.hasSameInterestingTags`: every interesting key of either object has the
/// same value in both.
fn same_interesting_tags(tags: &Tags, other: &Tags) -> bool {
    for (key, value) in tags.iter().chain(other.iter()) {
        if crate::mapcss::data::is_uninteresting_key(key) {
            continue;
        }
        if tags.get(key) != other.get(key) {
            return false;
        }
        let _ = value;
    }
    true
}

/// Link conditions inside a child/parent selector (`[index=1]`, `[role=inner]`, `:sameTags`).
#[derive(Clone, Debug)]
pub enum LinkCond {
    Index {
        op: Op,
        expected: String,
    },
    Role {
        op: Op,
        role: String,
    },
    Pseudo {
        name: String,
        negated: bool,
    },
}

impl LinkCond {
    fn applies(&self, env: &Env, osm: Prim, state: &MatchState) -> bool {
        match self {
            LinkCond::Index { op, expected } => {
                let (Some(index), Some(count)) = (state.index, state.count) else {
                    return false;
                };
                // Equality with a numeric index is the common case; compare
                // numbers instead of allocating a string per check.
                if *op == Op::Eq
                    && let Ok(want) = expected.parse::<i64>()
                {
                    let got = if want < 0 {
                        index as i64 - count as i64
                    } else {
                        index as i64 + 1
                    };
                    return got == want;
                }
                if let Some(rest) = expected.strip_prefix('-') {
                    let relative = index as i64 - count as i64;
                    op.eval(Some(&relative.to_string()), &format!("-{rest}"))
                } else {
                    op.eval(Some(&(index + 1).to_string()), expected)
                }
            }
            LinkCond::Role { op, role } => {
                let test = role_of(env.ds, osm, state);
                match test {
                    None => false,
                    Some(test) => op.eval(Some(&test), role),
                }
            }
            LinkCond::Pseudo { name, negated } => {
                pseudo_applies(env, osm, state, name) != *negated
            }
        }
    }
}

/// `Environment.getRole()` in link context.
fn role_of(ds: &DataSet, osm: Prim, state: &MatchState) -> Option<String> {
    let index = state.index?;
    if let Some(Prim::Relation(id)) = state.parent {
        let relation = ds.relation(id)?;
        return relation.members.get(index).map(|(_, _, role)| role.clone());
    }
    if state.child.is_some() {
        if let Prim::Relation(id) = osm {
            let relation = ds.relation(id)?;
            return relation.members.get(index).map(|(_, _, role)| role.clone());
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomRange {
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl ZoomRange {
    fn matches(self, zoom: f64) -> bool {
        self.min.is_none_or(|min| zoom >= min) && self.max.is_none_or(|max| zoom <= max)
    }
}

#[derive(Clone, Debug)]
pub struct GeneralSelector {
    pub base: Base,
    pub zoom: Option<ZoomRange>,
    pub conditions: Vec<Cond>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Child,
    Parent,
    /// `∈` / `⊆`: elements inside the primitive under test.
    SubsetOrEqual,
    /// `⊇`: areas that contain the primitive under test.
    SupersetOrEqual,
    /// `⧉`: areas that cross the primitive under test.
    Crossing,
}

#[derive(Clone, Debug)]
pub struct LinkSelector {
    pub left: Box<Selector>,
    pub link: Vec<LinkCond>,
    pub right: Box<Selector>,
    pub kind: LinkKind,
}

#[derive(Clone, Debug)]
pub enum Selector {
    General(GeneralSelector),
    Link(LinkSelector),
}

/// The primitive(s) a matching selector found next to the one under test.
#[derive(Clone, Debug, Default)]
pub struct MatchState {
    pub parent: Option<Prim>,
    pub child: Option<Prim>,
    /// All children of a spatial selector (`∈`, `⊇`, `⧉`).
    pub children: Vec<Prim>,
    pub index: Option<usize>,
    pub count: Option<usize>,
}

/// The data a selector is matched against: the dataset and the MapCSS classes set so far
/// for the primitive under test.
pub struct Env<'a> {
    pub ds: &'a DataSet,
    pub classes: &'a HashSet<String>,
    /// The current map zoom level when evaluating a map paint style. `None`
    /// for validation, where `|z…` ranges are deliberately ignored.
    pub zoom: Option<f64>,
}

impl Selector {
    pub fn matches(
        &self,
        env: &Env,
        osm: Prim,
        state: &mut MatchState,
        cache: &mut LinkMatchCache,
    ) -> bool {
        match self {
            Selector::General(general) => general.matches(env, osm, state),
            Selector::Link(link) => link.matches(env, osm, state, cache),
        }
    }

    /// The conditions `{n.key}` placeholders index into: for a child/parent selector,
    /// JOSM uses the right-hand selector only.
    pub fn placeholder_conditions(&self) -> &[Cond] {
        match self {
            Selector::General(general) => &general.conditions,
            Selector::Link(link) => link.right.placeholder_conditions(),
        }
    }
}

impl GeneralSelector {
    pub fn matches(&self, env: &Env, osm: Prim, state: &MatchState) -> bool {
        if let (Some(range), Some(zoom)) = (self.zoom, env.zoom)
            && !range.matches(zoom)
        {
            return false;
        }
        base_matches(self.base, env.ds, osm)
            && self
                .conditions
                .iter()
                .all(|condition| condition.applies(env, osm, state))
    }
}

/// `Selector.ChildOrParentSelector.right` carrying a `ClassCondition`: JOSM
/// cannot name the parent that triggered the match, so it reports the child
/// primitive alone (see #23397).
fn right_has_class_condition(selector: &Selector) -> bool {
    match selector {
        Selector::General(general) => general
            .conditions
            .iter()
            .any(|condition| matches!(condition, Cond::Class { .. })),
        Selector::Link(link) => right_has_class_condition(&link.right),
    }
}

fn base_matches(base: Base, ds: &DataSet, osm: Prim) -> bool {    match (base, osm) {
        (Base::Any, _) => true,
        (Base::Node, Prim::Node(_)) => true,
        (Base::Way, Prim::Way(_)) => true,
        (Base::Area, Prim::Way(_)) => true,
        (Base::Relation, Prim::Relation(_)) => true,
        (Base::Area, Prim::Relation(id)) => {
            ds.relation(id).is_some_and(is_multipolygon)
        }
        _ => false,
    }
}

fn child_count(ds: &DataSet, prim: Prim) -> usize {
    match prim {
        Prim::Way(id) => ds.way(id).map(|way| way.nodes.len()).unwrap_or(0),
        Prim::Relation(id) => ds.relation(id).map(|relation| relation.members.len()).unwrap_or(0),
        Prim::Node(_) => 0,
    }
}

fn child_at(ds: &DataSet, prim: Prim, index: usize) -> Option<Prim> {
    match prim {
        Prim::Way(id) => ds
            .way(id)
            .and_then(|way| way.nodes.get(index).copied())
            .map(Prim::Node),
        Prim::Relation(id) => {
            let relation = ds.relation(id)?;
            let (kind, member, _) = relation.members.get(index)?;
            match kind.as_str() {
                "node" => Some(Prim::Node(*member)),
                "way" => Some(Prim::Way(*member)),
                "relation" => Some(Prim::Relation(*member)),
                _ => None,
            }
        }
        Prim::Node(_) => None,
    }
}

const KIND_NODE: u8 = 1;
const KIND_WAY: u8 = 2;
const KIND_RELATION: u8 = 4;

fn selector_kind_mask(selector: &Selector) -> u8 {
    match selector {
        Selector::General(general) => match general.base {
            Base::Any => KIND_NODE | KIND_WAY | KIND_RELATION,
            Base::Node => KIND_NODE,
            Base::Way => KIND_WAY,
            Base::Area => KIND_WAY | KIND_RELATION,
            Base::Relation => KIND_RELATION,
        },
        Selector::Link(link) => selector_kind_mask(&link.right),
    }
}

/// `OsmUtils.getLayer`: the `layer` tag, defaulting to `0`. Borrowed from the
/// data set so the crossing loop does not allocate a string per candidate.
fn osm_layer<'a>(ds: &'a DataSet, prim: Prim) -> &'a str {
    crate::mapcss::expr::tags_of(ds, prim)
        .and_then(|tags| tags.get("layer"))
        .unwrap_or("0")
}

/// Cached left-hand match results for link selectors, keyed by selector
/// identity, zoom and the parent/child primitive. Only selectors whose result
/// cannot depend on the primitive's classes are cached.
pub type LinkMatchCache = std::collections::HashMap<(usize, u64, u8, i64), bool>;

fn prim_cache_key(prim: Prim) -> (u8, i64) {
    match prim {
        Prim::Node(id) => (0, id),
        Prim::Way(id) => (1, id),
        Prim::Relation(id) => (2, id),
    }
}

fn selector_depends_on_classes(selector: &Selector) -> bool {
    match selector {
        Selector::General(general) => general
            .conditions
            .iter()
            .any(|condition| matches!(condition, Cond::Class { .. })),
        Selector::Link(link) => {
            selector_depends_on_classes(&link.left) || selector_depends_on_classes(&link.right)
        }
    }
}

impl LinkSelector {
    fn matches(
        &self,
        env: &Env,
        osm: Prim,
        state: &mut MatchState,
        cache: &mut LinkMatchCache,
    ) -> bool {
        let mut right_state = MatchState::default();
        if !self.right.matches(env, osm, &mut right_state, cache) {
            return false;
        }
        match self.kind {
            LinkKind::Child => {
                // Walk the parent index directly instead of materialising a
                // referrer vector for every member.
                let (kind, id) = prim_cache_key(osm);
                if kind == 0
                    && let Some(ways) = env.ds.node_ways().get(&id)
                {
                    for way in ways {
                        if self.match_child(env, osm, Prim::Way(*way), cache, state) {
                            return true;
                        }
                    }
                }
                if let Some(relations) = env.ds.member_relations().get(&(kind, id)) {
                    for relation in relations {
                        if self.match_child(env, osm, Prim::Relation(*relation), cache, state) {
                            return true;
                        }
                    }
                }
                false
            }
            LinkKind::Parent => {
                let count = child_count(env.ds, osm);
                for index in 0..count {
                    let Some(child) = child_at(env.ds, osm, index) else {
                        continue;
                    };
                    if !self.match_left(env, child, cache) {
                        continue;
                    }
                    let link_state = MatchState {
                        child: Some(child),
                        index: Some(index),
                        count: Some(count),
                        ..MatchState::default()
                    };
                    if self
                        .link
                        .iter()
                        .all(|condition| condition.applies(env, osm, &link_state))
                    {
                        state.child = Some(child);
                        state.index = Some(index);
                        state.count = Some(count);
                        return true;
                    }
                }
                false
            }
            LinkKind::SubsetOrEqual => {
                if !spatial::is_area(env.ds, osm) {
                    return false;
                }
                let Some(bounds) = spatial::bounds(env.ds, osm) else {
                    return false;
                };
                let mask = selector_kind_mask(&self.left);
                let candidates = env.ds.primitives_in_bounds(
                    bounds.0,
                    bounds.1,
                    bounds.2,
                    bounds.3,
                    mask & KIND_NODE != 0,
                    mask & KIND_WAY != 0,
                    mask & KIND_RELATION != 0,
                );
                for candidate in candidates {
                    if candidate == osm || spatial::is_member(env.ds, osm, candidate) {
                        continue;
                    }
                    // A contained primitive must lie inside the area's bounds.
                    // Reject before evaluating the left selector's tags.
                    if !spatial::bounds(env.ds, candidate)
                        .is_some_and(|candidate_bounds| spatial::bounds_contain(bounds, candidate_bounds))
                    {
                        continue;
                    }
                    let mut left_state = MatchState {
                        parent: Some(osm),
                        ..MatchState::default()
                    };
                    if !self.left.matches(env, candidate, &mut left_state, cache) {
                        continue;
                    }
                    if spatial::primitive_inside(env.ds, candidate, osm) {
                        state.children.push(candidate);
                    }
                }
                !state.children.is_empty()
            }
            LinkKind::SupersetOrEqual => {
                let allowed = spatial::is_area(env.ds, osm)
                    || matches!(osm, Prim::Node(_));
                if !allowed {
                    return false;
                }
                let Some(bounds) = spatial::bounds(env.ds, osm) else {
                    return false;
                };
                let mask = selector_kind_mask(&self.left);
                let candidates = env.ds.primitives_in_bounds(
                    bounds.0,
                    bounds.1,
                    bounds.2,
                    bounds.3,
                    false,
                    mask & KIND_WAY != 0,
                    mask & KIND_RELATION != 0,
                );
                for candidate in candidates {
                    if candidate == osm
                        || !spatial::is_area(env.ds, candidate)
                        || spatial::is_member(env.ds, candidate, osm)
                    {
                        continue;
                    }
                    // The containing area's bounds must cover the primitive's
                    // bounds; reject before evaluating the left selector.
                    if !spatial::bounds(env.ds, candidate)
                        .is_some_and(|candidate_bounds| spatial::bounds_contain(candidate_bounds, bounds))
                    {
                        continue;
                    }
                    let mut left_state = MatchState {
                        parent: Some(osm),
                        ..MatchState::default()
                    };
                    if !self.left.matches(env, candidate, &mut left_state, cache) {
                        continue;
                    }
                    if spatial::primitive_inside(env.ds, osm, candidate) {
                        state.children.push(candidate);
                    }
                }
                !state.children.is_empty()
            }
            LinkKind::Crossing => {
                if !spatial::is_area(env.ds, osm) {
                    return false;
                }
                let Some(bounds) = spatial::bounds(env.ds, osm) else {
                    return false;
                };
                let mask = selector_kind_mask(&self.left);
                let candidates = env.ds.primitives_in_bounds(
                    bounds.0,
                    bounds.1,
                    bounds.2,
                    bounds.3,
                    false,
                    mask & KIND_WAY != 0,
                    mask & KIND_RELATION != 0,
                );
                let layer = osm_layer(env.ds, osm);
                for candidate in candidates {
                    if candidate == osm {
                        continue;
                    }
                    // The tag conditions are the most selective filter, so
                    // they run before the per-candidate area/layer/member
                    // lookups (the resulting set is the same either way).
                    let mut left_state = MatchState {
                        parent: Some(osm),
                        ..MatchState::default()
                    };
                    if !self.left.matches(env, candidate, &mut left_state, cache) {
                        continue;
                    }
                    if !spatial::is_area(env.ds, candidate)
                        || osm_layer(env.ds, candidate) != layer
                    {
                        continue;
                    }
                    // A relation is skipped for its own members (JOSM builds
                    // the member list; the member -> relations index answers
                    // the same question without walking it).
                    if spatial::is_member(env.ds, osm, candidate) {
                        continue;
                    }
                    // JOSM skips a relation that has the way as a member: a way
                    // never crosses its own parent relation's area.
                    if matches!(osm, Prim::Way(_))
                        && spatial::is_member(env.ds, candidate, osm)
                    {
                        continue;
                    }
                    if spatial::areas_cross(env.ds, osm, candidate) {
                        state.children.push(candidate);
                    }
                }
                !state.children.is_empty()
            }
        }
    }

    fn match_child(
        &self,
        env: &Env,
        osm: Prim,
        parent: Prim,
        cache: &mut LinkMatchCache,
        state: &mut MatchState,
    ) -> bool {
        if !self.match_left(env, parent, cache) {
            return false;
        }
        let count = child_count(env.ds, parent);
        if self.link.is_empty() {
            state.parent = Some(parent);
            state.count = Some(count);
            return true;
        }
        let exact = self.link.iter().all(|condition| {
            matches!(
                condition,
                LinkCond::Index { op: Op::Eq, expected }
                    if expected == "1" || expected == "-1"
            )
        });
        if exact {
            // `[index=1]`/`[index=-1]` only ever allow the first/last child;
            // check those directly instead of allocating an index list.
            for condition in &self.link {
                let LinkCond::Index { expected, .. } = condition else {
                    continue;
                };
                let index = if expected == "1" {
                    0
                } else {
                    count.saturating_sub(1)
                };
                if index >= count || child_at(env.ds, parent, index) != Some(osm) {
                    continue;
                }
                if self.link_applies(env, osm, parent, index, count) {
                    state.parent = Some(parent);
                    state.index = Some(index);
                    state.count = Some(count);
                    return true;
                }
            }
            return false;
        }
        for index in 0..count {
            if child_at(env.ds, parent, index) != Some(osm) {
                continue;
            }
            if self.link_applies(env, osm, parent, index, count) {
                state.parent = Some(parent);
                state.index = Some(index);
                state.count = Some(count);
                return true;
            }
        }
        false
    }

    fn link_applies(
        &self,
        env: &Env,
        osm: Prim,
        parent: Prim,
        index: usize,
        count: usize,
    ) -> bool {
        let link_state = MatchState {
            parent: Some(parent),
            index: Some(index),
            count: Some(count),
            ..MatchState::default()
        };
        self.link
            .iter()
            .all(|condition| condition.applies(env, osm, &link_state))
    }

    /// Matches the left selector once per parent/child. The same way is the
    /// parent of all its nodes, so without this every member re-evaluated the
    /// parent's tag conditions (including regexes).
    fn match_left(&self, env: &Env, prim: Prim, cache: &mut LinkMatchCache) -> bool {
        let mut left_state = MatchState::default();
        if let Selector::General(general) = &*self.left
            && general.conditions.is_empty()
        {
            // Nothing to cache: the selector is a bare type test.
            return general.matches(env, prim, &mut left_state);
        }
        if selector_depends_on_classes(&self.left) {
            return self.left.matches(env, prim, &mut left_state, cache);
        }
        let (kind, id) = prim_cache_key(prim);
        let zoom = env.zoom.map(f64::to_bits).unwrap_or(u64::MAX);
        let key = (self as *const LinkSelector as usize, zoom, kind, id);
        if let Some(&cached) = cache.get(&key) {
            return cached;
        }
        let matches = self.left.matches(env, prim, &mut left_state, cache);
        cache.insert(key, matches);
        matches
    }
}

/// A parsed rule: selectors and the declaration they share.
#[derive(Clone, Debug)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub declaration: Declaration,
}

#[derive(Clone, Debug)]
pub struct Declaration {
    /// `throwWarning`/`throwError`/`throwOther` with its severity.
    pub error: Option<(Severity, String)>,
    pub group: Option<String>,
    pub suggestions: Vec<String>,
    pub fixable: bool,
    /// `fixAdd`/`fixRemove`/`fixChangeKey`/`fixDeleteObject` instructions.
    pub fixes: Vec<FixSpec>,
    /// MapCSS classes set by `set` instructions.
    pub sets: Vec<String>,
}

/// A fix instruction before placeholder substitution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FixSpec {
    /// `fixAdd: "key=value"`.
    Add(String),
    /// `fixRemove: "key"`.
    Remove(String),
    /// `fixChangeKey: "old=>new"`.
    ChangeKey(String, String),
    /// `fixDeleteObject: this`.
    DeleteObject,
}

/// A fix instruction with its placeholders resolved for the matched primitive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedFix {
    Add { key: String, value: String },
    Remove { key: String },
    ChangeKey { old_key: String, new_key: String },
    DeleteObject,
}

/// One error a rule produced for a primitive.
#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    /// `TestError` message: the group when the rule has one, else the resolved text.
    pub message: String,
    /// `TestError` description: the resolved text when the rule has a group, else none.
    pub description: Option<String>,
    pub severity: Severity,
    pub fixable: bool,
    /// Fix instructions resolved for the matched primitive.
    pub fixes: Vec<ResolvedFix>,
    pub primitives: Vec<Prim>,
    pub highlighted: Vec<Prim>,
}

impl Rule {
    /// All matches of this rule for `osm`, evaluating selectors in order. Classes set by
    /// matching declarations are added to `classes` (they are visible to later rules).
    pub fn evaluate_all(
        &self,
        ds: &DataSet,
        osm: Prim,
        classes: &mut HashSet<String>,
    ) -> Vec<Match> {
        let mut cache = LinkMatchCache::new();
        self.evaluate_all_cached(ds, osm, classes, &mut cache)
    }

    /// Like [`Self::evaluate_all`], but reuses parent-match results across
    /// primitives within one stylesheet pass.
    pub fn evaluate_all_cached(
        &self,
        ds: &DataSet,
        osm: Prim,
        classes: &mut HashSet<String>,
        cache: &mut LinkMatchCache,
    ) -> Vec<Match> {
        let mut matches = Vec::new();
        for selector in &self.selectors {
            let state = {
                let env = Env {
                    ds,
                    classes: &*classes,
                    zoom: None,
                };
                let mut state = MatchState::default();
                if !selector.matches(&env, osm, &mut state, cache) {
                    continue;
                }
                state
            };
            for name in &self.declaration.sets {
                classes.insert(name.clone());
            }
            let Some((severity, template)) = &self.declaration.error else {
                continue;
            };
            let env = Env {
                ds,
                classes: &*classes,
                zoom: None,
            };
            let resolved = message_format_quotes(&resolve_placeholders(selector, template, &env, osm));
            let mut text = resolved.clone();
            if !self.declaration.suggestions.is_empty() {
                text.push_str(", use ");
                let suggestions: Vec<String> = self
                    .declaration
                    .suggestions
                    .iter()
                    .map(|suggestion| {
                        message_format_quotes(&resolve_placeholders(
                            selector, suggestion, &env, osm,
                        ))
                    })
                    .collect();
                text.push_str(&suggestions.join(" or "));
                text.push_str(" instead");
            }
            let (message, description) = match &self.declaration.group {
                Some(group) => (group.clone(), Some(text)),
                None => (text, None),
            };
            let fixes: Vec<ResolvedFix> = self
                .declaration
                .fixes
                .iter()
                .filter_map(|fix| resolve_fix(selector, fix, &env, osm))
                .collect();
            if !state.children.is_empty() {
                // Spatial selectors report one error per found child, like
                // `Environment.children`.
                for child in &state.children {
                    matches.push(Match {
                        message: message.clone(),
                        description: description.clone(),
                        severity: *severity,
                        fixable: self.declaration.fixable,
                        fixes: fixes.clone(),
                        primitives: vec![osm, *child],
                        highlighted: Vec::new(),
                    });
                }
                continue;
            }
            let mut primitives = vec![osm];
            let mut highlighted = Vec::new();
            if let Some(child) = state.child {
                primitives.push(child);
            } else if let Some(parent) = state.parent {
                // see #23397: when the right-hand selector has a class
                // condition, the parent that triggered the match is not known
                // exactly, so JOSM reports the primitive alone.
                if !right_has_class_condition(selector) {
                    primitives.push(parent);
                }
                highlighted.push(osm);
            }
            matches.push(Match {
                message,
                description,
                severity: *severity,
                fixable: self.declaration.fixable,
                fixes,
                primitives,
                highlighted,
            });
        }
        matches
    }
}

/// Replaces `{i.key}`, `{i.value}`, `{i.tag}` like `PlaceholderExpression.insertArguments`.
fn resolve_placeholders(selector: &Selector, template: &str, env: &Env, osm: Prim) -> String {
    let conditions = selector.placeholder_conditions();
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let placeholder = &rest[start + 1..start + end];
        let replacement = placeholder
            .split_once('.')
            .and_then(|(index, form)| {
                let index = index.parse::<usize>().ok()?;
                if !matches!(form, "key" | "value" | "tag") {
                    return None;
                }
                let condition = conditions.get(index);
                let tag = condition.and_then(|condition| condition.as_tag(env, osm));
                Some(match (tag, form) {
                    (Some((key, _)), "key") => key,
                    (Some((_, Some(value))), "value") => value,
                    (Some((key, value)), "tag") => {
                        format!("{key}={}", value.unwrap_or_else(|| "null".to_string()))
                    }
                    _ => "null".to_string(),
                })
            })
            .unwrap_or_else(|| format!("{{{placeholder}}}"));
        out.push_str(&replacement);
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    out
}

/// Resolves the placeholders of one fix instruction for the matched primitive.
fn resolve_fix(selector: &Selector, fix: &FixSpec, env: &Env, osm: Prim) -> Option<ResolvedFix> {
    match fix {
        FixSpec::Add(text) => {
            let text = resolve_placeholders(selector, text, env, osm);
            let (key, value) = text.split_once('=')?;
            let (key, value) = (key.trim(), value.trim());
            (!key.is_empty()).then(|| ResolvedFix::Add {
                key: key.to_owned(),
                value: value.to_owned(),
            })
        }
        FixSpec::Remove(text) => {
            let key = resolve_placeholders(selector, text, env, osm);
            let key = key.trim();
            (!key.is_empty()).then(|| ResolvedFix::Remove {
                key: key.to_owned(),
            })
        }
        FixSpec::ChangeKey(old, new) => {
            let old_key = resolve_placeholders(selector, old, env, osm);
            let new_key = resolve_placeholders(selector, new, env, osm);
            let (old_key, new_key) = (old_key.trim(), new_key.trim());
            (!old_key.is_empty() && !new_key.is_empty()).then(|| ResolvedFix::ChangeKey {
                old_key: old_key.to_owned(),
                new_key: new_key.to_owned(),
            })
        }
        FixSpec::DeleteObject => Some(ResolvedFix::DeleteObject),
    }
}

// ---------------------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------------------

/// Parses a stylesheet, skipping rules whose selectors or declarations are unsupported.
pub fn parse_stylesheet(text: &str) -> Vec<Rule> {
    let text = strip_comments(text);
    let mut rules = Vec::new();
    let mut position = 0;
    while let Some(open) = find_open_brace(&text, position) {
        let selector_text = text[position..open].trim();
        let Some(close) = matching_brace(&text, open) else {
            break;
        };
        let block = &text[open + 1..close];
        position = close + 1;
        let Some(declaration) = parse_declaration(block) else {
            continue;
        };
        let selectors: Vec<Selector> = split_selectors(selector_text)
            .into_iter()
            .filter_map(parse_selector)
            .collect();
        if selectors.is_empty() {
            continue;
        }
        rules.push(Rule {
            selectors,
            declaration,
        });
    }
    rules
}

pub(crate) fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut quote: Option<char> = None;
    let mut in_regex = false;
    let mut escaped = false;
    let mut previous = '\0';
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
        } else if in_regex {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '/' {
                in_regex = false;
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
            out.push(c);
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(inner) = chars.next() {
                if inner == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
            previous = ' ';
        } else if c == '/' && matches!(previous, '[' | '=' | '~' | '!' | '^' | '$' | '*') {
            // A regex literal: `'` inside it is not a string quote.
            in_regex = true;
            out.push(c);
        } else {
            // Push whole chars, never UTF-8 bytes cast to char: validator
            // stylesheets contain non-ASCII tag values such as "Straße".
            out.push(c);
        }
        if !c.is_whitespace() {
            previous = c;
        }
    }
    out
}

/// Finds the next rule-opening `{`, skipping quoted strings and regexes
/// (validator selectors contain regex quantifiers such as `{2,3}`).
fn find_open_brace(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut index = from;
    let mut quote: Option<u8> = None;
    let mut in_regex = false;
    let mut escaped = false;
    while index < bytes.len() {
        let c = bytes[index];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
        } else if in_regex {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'/' {
                in_regex = false;
            }
        } else {
            match c {
                b'"' | b'\'' => quote = Some(c),
                b'/' if regex_can_start(bytes, index) => in_regex = true,
                b'{' => return Some(index),
                _ => {}
            }
        }
        index += 1;
    }
    None
}

pub(crate) fn matching_brace(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut index = open;
    let mut quote: Option<u8> = None;
    let mut in_regex = false;
    let mut escaped = false;
    while index < bytes.len() {
        let c = bytes[index];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
        } else if in_regex {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'/' {
                in_regex = false;
            }
        } else {
            match c {
                b'"' | b'\'' => quote = Some(c),
                b'/' if regex_can_start(bytes, index) => in_regex = true,
                b'{' => depth += 1,
                b'}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Some(index);
                    }
                }
                _ => {}
            }
        }
        index += 1;
    }
    None
}

/// Splits a selector list on top-level commas.
pub(crate) fn split_selectors(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut in_regex = false;
    let mut escaped = false;
    while index < bytes.len() {
        let c = bytes[index];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
        } else if in_regex {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'/' {
                in_regex = false;
            }
        } else {
            match c {
                b'"' | b'\'' => quote = Some(c),
                b'[' => depth += 1,
                b']' => depth = depth.saturating_sub(1),
                b'/' if depth > 0 && regex_can_start(bytes, index) => in_regex = true,
                b',' if depth == 0 => {
                    parts.push(text[start..index].trim());
                    start = index + 1;
                }
                _ => {}
            }
        }
        index += 1;
    }
    parts.push(text[start..].trim());
    parts.retain(|part| !part.is_empty());
    parts
}

/// Whether the `/` at `index` opens a regex (it follows `[`, `=`, `~`, `!`, `^`, `$` or `*`).
fn regex_can_start(bytes: &[u8], index: usize) -> bool {
    let mut previous = index;
    while previous > 0 && bytes[previous - 1].is_ascii_whitespace() {
        previous -= 1;
    }
    previous > 0 && matches!(bytes[previous - 1], b'[' | b'=' | b'~' | b'!' | b'^' | b'$' | b'*')
}

pub(crate) fn parse_selector(text: &str) -> Option<Selector> {
    parse_selector_depth(text, 0)
}

/// How deeply child/parent links may nest. Each `>` recurses into the left
/// selector, so a hostile chain must be cut off before it overflows the stack.
const MAX_SELECTOR_DEPTH: usize = 64;

fn parse_selector_depth(text: &str, depth: usize) -> Option<Selector> {
    if depth >= MAX_SELECTOR_DEPTH {
        return None;
    }
    let text = text.trim();
    match split_chain(text) {
        Some(Chain::Single(text)) => parse_general(text).map(Selector::General),
        Some(Chain::Link { left, op, right }) => {
            // Split at the last top-level operator so chains are left
            // associative: `A > B > C` matches C whose parent matches `A > B`.
            let left = parse_selector_depth(left, depth + 1)?;
            let (link, right_text) = parse_link_prefix(right)?;
            let right = parse_selector_depth(right_text, depth + 1)?;
            Some(Selector::Link(LinkSelector {
                left: Box::new(left),
                link,
                right: Box::new(right),
                kind: match op {
                    '>' => LinkKind::Child,
                    '<' => LinkKind::Parent,
                    '∈' | '⊆' => LinkKind::SubsetOrEqual,
                    '⊇' => LinkKind::SupersetOrEqual,
                    '⧉' => LinkKind::Crossing,
                    _ => return None,
                },
            }))
        }
        None => None,
    }
}

enum Chain<'a> {
    Single(&'a str),
    Link { left: &'a str, op: char, right: &'a str },
}

/// Splits `a >[index] b` at the top-level child/parent operator.
fn split_chain(text: &str) -> Option<Chain<'_>> {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut in_regex = false;
    let mut escaped = false;
    let mut link: Option<(usize, char)> = None;
    while index < bytes.len() {
        let c = bytes[index];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
        } else if in_regex {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'/' {
                in_regex = false;
            }
        } else {
            // Only a boundary can be turned into a char; a byte inside a
            // multi-byte character is skipped like any other ordinary byte.
            if let Some(rest) = text.get(index..) {
                let ch = rest.chars().next().expect("a non-empty rest has a char");
                if depth == 0 && matches!(ch, '∈' | '⊆' | '⊇' | '⧉') {
                    link = Some((index, ch));
                    index += ch.len_utf8();
                    continue;
                }
            }
            match c {
                b'"' | b'\'' => quote = Some(c),
                b'[' => depth += 1,
                b']' => depth = depth.saturating_sub(1),
                b'/' if depth > 0 && regex_can_start(bytes, index) => in_regex = true,
                b'>' | b'<' if depth == 0 => link = Some((index, c as char)),
                b'+' | b'~' if depth == 0 => return None,
                _ => {}
            }
        }
        index += 1;
    }
    if let Some((index, op)) = link {
        let op_len = op.len_utf8();
        return Some(Chain::Link {
            left: text[..index].trim(),
            op,
            right: &text[index + op_len..],
        });
    }
    if text.is_empty() {
        None
    } else {
        Some(Chain::Single(text))
    }
}

/// Parses the link conditions between the operator and the right-hand selector.
fn parse_link_prefix(text: &str) -> Option<(Vec<LinkCond>, &str)> {
    let mut conditions = Vec::new();
    let mut pos = 0;
    loop {
        let rest = text[pos..].trim_start();
        pos = text.len() - rest.len();
        if rest.starts_with('[') {
            let end = condition_end(rest)?;
            conditions.push(parse_link_condition(&rest[1..end])?);
            pos += end + 1;
        } else if rest.starts_with(':') || rest.starts_with("!:") {
            let (negated, body) = match rest.strip_prefix('!') {
                Some(body) => (true, body),
                None => (false, rest),
            };
            let Some(name_end) = ident_end(&body[1..]) else {
                return None;
            };
            conditions.push(LinkCond::Pseudo {
                name: body[1..1 + name_end].to_string(),
                negated,
            });
            pos += (rest.len() - body.len()) + 1 + name_end;
        } else if rest.starts_with('.') || rest.starts_with("!.") {
            // Classes in link context check the cascade; the validator stylesheets don't use
            // them. Skip the token so the selector still parses.
            let (_, body) = match rest.strip_prefix('!') {
                Some(body) => (true, body),
                None => (false, rest),
            };
            let name_end = ident_end(&body[1..])?;
            pos += (rest.len() - body.len()) + 1 + name_end;
        } else {
            break;
        }
    }
    Some((conditions, &text[pos..]))
}

fn ident_end(text: &str) -> Option<usize> {
    let mut end = 0;
    for (index, c) in text.char_indices() {
        if c.is_alphanumeric() || c == '_' || c == '-' {
            end = index + c.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        None
    } else {
        Some(end)
    }
}

fn parse_link_condition(content: &str) -> Option<LinkCond> {
    let content = content.trim();
    // `index` / `role` key-value conditions, or a bare role key.
    let mut parser = TagConditionParser::new(content);
    let key = parser.key()?;
    parser.skip_ws();
    let (op, value) = match parser.operator() {
        Some(op) => {
            parser.skip_ws();
            let value = parser.value(op)?;
            (Some(op), Some(value))
        }
        None => (None, None),
    };
    parser.skip_ws();
    if !parser.at_end() {
        return None;
    }
    let KeyPattern::Literal(key) = key else {
        return None;
    };
    match (op, value) {
        (Some(op), Some(value)) => match key.as_str() {
            "index" => Some(LinkCond::Index {
                op,
                expected: value,
            }),
            "role" => Some(LinkCond::Role { op, role: value }),
            _ => None,
        },
        (None, None) => Some(LinkCond::Role {
            op: Op::Eq,
            role: key,
        }),
        _ => None,
    }
}

fn parse_general(text: &str) -> Option<GeneralSelector> {
    let text = text.trim();
    let (base, mut pos) = parse_base(text)?;
    let mut zoom = None;
    let mut conditions = Vec::new();
    while pos < text.len() {
        let rest = &text[pos..];
        if rest.starts_with(char::is_whitespace) {
            pos += rest.chars().next()?.len_utf8();
            continue;
        }
        if let Some(rest) = rest.strip_prefix('|') {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '.'))
                .unwrap_or(rest.len());
            let spec = &rest[..end];
            if let Some(range) = parse_zoom_range(spec) {
                // Validation ignores zoom; map paint uses it.
                zoom = Some(range);
            }
            pos += 1 + end;
            continue;
        }
        if rest.starts_with("::") {
            let after = &rest[2..];
            if after.starts_with('*') {
                pos += 3;
            } else if after.starts_with('(') {
                let end = matching_paren(after)?;
                pos += 2 + end + 1;
            } else {
                let end = ident_end(after).unwrap_or(0);
                pos += 2 + end;
            }
            continue;
        }
        let (negated, body) = match rest.strip_prefix('!') {
            Some(body) => (true, body),
            None => (false, rest),
        };
        if body.starts_with('[') {
            if negated {
                return None;
            }
            let end = condition_end(body)?;
            conditions.push(parse_primitive_condition(&body[1..end])?);
            pos += end + 1;
        } else if body.starts_with('.') || body.starts_with(':') {
            let is_pseudo = body.starts_with(':');
            let name_end = ident_end(&body[1..])?;
            let name = body[1..1 + name_end].to_string();
            conditions.push(if is_pseudo {
                Cond::Pseudo {
                    name,
                    negated,
                }
            } else {
                Cond::Class {
                    name,
                    negated,
                }
            });
            pos += (rest.len() - body.len()) + 1 + name_end;
        } else {
            return None;
        }
    }
    Some(GeneralSelector {
        base,
        zoom,
        conditions,
    })
}

/// Parses the zoom spec after `|`: `z13`, `z17-`, `z-16`, `z16-17`, `z19-`.
fn parse_zoom_range(spec: &str) -> Option<ZoomRange> {
    let spec = spec.strip_prefix('z')?;
    if spec.is_empty() {
        return None;
    }
    let parse = |text: &str| -> Option<Option<f64>> {
        if text.is_empty() {
            Some(None)
        } else {
            text.parse::<f64>().ok().map(Some)
        }
    };
    if let Some((min, max)) = spec.split_once('-') {
        Some(ZoomRange {
            min: parse(min)?,
            max: parse(max)?,
        })
    } else {
        let zoom = spec.parse::<f64>().ok()?;
        Some(ZoomRange {
            min: Some(zoom),
            max: Some(zoom),
        })
    }
}

fn matching_paren(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (index, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_base(text: &str) -> Option<(Base, usize)> {
    if text.starts_with('*') {
        return Some((Base::Any, 1));
    }
    let end = ident_end(text)?;
    let base = match &text[..end] {
        "node" => Base::Node,
        "way" => Base::Way,
        "relation" => Base::Relation,
        "area" => Base::Area,
        _ => return None,
    };
    Some((base, end))
}

/// Finds the closing `]` of a condition, honoring quotes and regex literals.
fn condition_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut in_regex = false;
    let mut escaped = false;
    let mut quote: Option<u8> = None;
    let mut index = 1;
    while index < bytes.len() {
        let c = bytes[index];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
        } else if in_regex {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'/' {
                in_regex = false;
            }
        } else {
            match c {
                b'"' | b'\'' => quote = Some(c),
                b']' => return Some(index),
                b'/' if regex_can_start(bytes, index) => in_regex = true,
                _ => {}
            }
        }
        index += 1;
    }
    None
}

fn parse_primitive_condition(content: &str) -> Option<Cond> {
    if let Some(condition) = parse_tag_condition(content) {
        return Some(Cond::Tag(condition));
    }
    expr::parse(content).map(Cond::Expr)
}

/// Parses JOSM's `simple_key_condition` / `simple_key_value_condition`, or returns `None`
/// when the text is an expression instead.
fn parse_tag_condition(content: &str) -> Option<TagCond> {
    let mut parser = TagConditionParser::new(content);
    parser.skip_ws();
    let negated = parser.eat('!');
    let key = parser.key()?;
    parser.skip_ws();
    let match_type = if parser.eat('?') {
        if parser.eat('!') {
            KeyMatch::False
        } else {
            KeyMatch::True
        }
    } else {
        KeyMatch::Eq
    };
    parser.skip_ws();
    let key_regex = match &key {
        KeyPattern::Regex(pattern) => regex(pattern),
        KeyPattern::Literal(_) => None,
    };
    if parser.at_end() {
        return Some(TagCond::Key {
            key,
            negated,
            match_type,
            key_regex,
        });
    }
    if negated || match_type != KeyMatch::Eq {
        return None;
    }
    let op = parser.operator()?;
    parser.skip_ws();
    let consider_val_as_key = parser.eat('*');
    let value = parser.value(op)?;
    parser.skip_ws();
    if !parser.at_end() {
        return None;
    }
    let value_regex = if matches!(op, Op::Regex | Op::NRegex) && !consider_val_as_key {
        regex(&value)
    } else {
        None
    };
    Some(TagCond::Compare {
        key,
        op,
        value,
        consider_val_as_key,
        key_regex,
        value_regex,
    })
}

struct TagConditionParser {
    chars: Vec<char>,
    pos: usize,
}

impl TagConditionParser {
    fn new(text: &str) -> Self {
        TagConditionParser {
            chars: text.chars().collect(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.pos += 1;
        }
    }

    fn at_end(&self) -> bool {
        self.pos >= self.chars.len()
    }

    fn key(&mut self) -> Option<KeyPattern> {
        if self.peek() == Some('/') {
            return self.regex().map(KeyPattern::Regex);
        }
        if matches!(self.peek(), Some('"') | Some('\'')) {
            return self.quoted().map(KeyPattern::Literal);
        }
        let start = self.pos;
        while self.peek().is_some_and(|c| {
            c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.')
        }) {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }
        Some(KeyPattern::Literal(
            self.chars[start..self.pos].iter().collect(),
        ))
    }

    fn quoted(&mut self) -> Option<String> {
        let quote = self.peek()?;
        self.pos += 1;
        let mut value = String::new();
        loop {
            let c = self.peek()?;
            self.pos += 1;
            if c == quote {
                return Some(value);
            }
            if c == '\\' {
                let escaped = self.peek()?;
                self.pos += 1;
                value.push(escaped);
            } else {
                value.push(c);
            }
        }
    }

    fn regex(&mut self) -> Option<String> {
        if !self.eat('/') {
            return None;
        }
        let mut value = String::new();
        loop {
            let c = self.peek()?;
            self.pos += 1;
            match c {
                '/' => return Some(value),
                '\\' => {
                    let escaped = self.peek()?;
                    self.pos += 1;
                    if escaped != '/' {
                        value.push('\\');
                    }
                    value.push(escaped);
                }
                other => value.push(other),
            }
        }
    }

    fn operator(&mut self) -> Option<Op> {
        let rest: String = self.chars[self.pos..].iter().collect();
        for (text, op) in [
            ("=~", Op::Regex),
            ("!~", Op::NRegex),
            ("!=", Op::Ne),
            ("~=", Op::OneOf),
            ("^=", Op::BeginsWith),
            ("$=", Op::EndsWith),
            ("*=", Op::Contains),
            (">=", Op::GreaterEq),
            ("<=", Op::LessEq),
            ("=", Op::Eq),
            (">", Op::Greater),
            ("<", Op::Less),
        ] {
            if rest.starts_with(text) {
                self.pos += text.chars().count();
                return Some(op);
            }
        }
        None
    }

    fn value(&mut self, op: Op) -> Option<String> {
        if self.peek() == Some('/') {
            return self.regex();
        }
        if matches!(self.peek(), Some('"') | Some('\'')) {
            return self.quoted();
        }
        let start = self.pos;
        if self.peek() == Some('-') {
            self.pos += 1;
        }
        while self
            .peek()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
        {
            self.pos += 1;
        }
        if self.pos == start {
            return None;
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        if matches!(op, Op::Greater | Op::GreaterEq | Op::Less | Op::LessEq) {
            // JOSM stores the value as Float.toString.
            let number: f64 = text.parse().ok()?;
            Some(crate::mapcss::data::java_double_to_string(number))
        } else {
            Some(text)
        }
    }
}

fn parse_declaration(block: &str) -> Option<Declaration> {
    let mut error = None;
    let mut group = None;
    let mut suggestions = Vec::new();
    let mut fixes = Vec::new();
    let mut sets = Vec::new();
    for statement in split_statements(block) {
        let statement = statement.trim();
        if let Some(rest) = statement.strip_prefix("throwWarning:") {
            error = Some((Severity::Warning, parse_tr(rest)?));
        } else if let Some(rest) = statement.strip_prefix("throwError:") {
            error = Some((Severity::Error, parse_tr(rest)?));
        } else if let Some(rest) = statement.strip_prefix("throwOther:") {
            error = Some((Severity::Other, parse_tr(rest)?));
        } else if let Some(rest) = statement.strip_prefix("group:") {
            group = parse_tr(rest);
        } else if let Some(rest) = statement.strip_prefix("suggestAlternative:") {
            if let Some(value) = parse_tr(rest) {
                suggestions.push(value);
            }
        } else if let Some(rest) = statement.strip_prefix("fixAdd:") {
            if let Some(value) = parse_tr(rest) {
                fixes.push(FixSpec::Add(value));
            }
        } else if let Some(rest) = statement.strip_prefix("fixRemove:") {
            if let Some(value) = parse_tr(rest) {
                fixes.push(FixSpec::Remove(value));
            }
        } else if let Some(rest) = statement.strip_prefix("fixChangeKey:") {
            if let Some(value) = parse_tr(rest)
                && let Some((old, new)) = value.split_once("=>")
            {
                fixes.push(FixSpec::ChangeKey(
                    old.trim().to_owned(),
                    new.trim().to_owned(),
                ));
            }
        } else if statement.starts_with("fixDeleteObject:") {
            fixes.push(FixSpec::DeleteObject);
        } else if let Some(rest) = statement.strip_prefix("set ") {
            let rest = rest.trim();
            let name = rest
                .trim_start_matches('.')
                .split(['=', ';'])
                .next()
                .unwrap_or("")
                .trim();
            if !name.is_empty() {
                sets.push(name.to_string());
            }
        }
    }
    if error.is_none() && sets.is_empty() {
        return None;
    }
    Some(Declaration {
        error,
        group,
        suggestions,
        fixable: !fixes.is_empty(),
        fixes,
        sets,
    })
}

fn split_args(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut depth = 0usize;
    for c in text.chars() {
        match quote {
            Some(q) => {
                current.push(c);
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => {
                    quote = Some(c);
                    current.push(c);
                }
                '(' => {
                    depth += 1;
                    current.push(c);
                }
                ')' => {
                    depth = depth.saturating_sub(1);
                    current.push(c);
                }
                ',' if depth == 0 => result.push(std::mem::take(&mut current)),
                _ => current.push(c),
            },
        }
    }
    result.push(current);
    result
}

pub(crate) fn split_statements(block: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut depth = 0usize;
    for c in block.chars() {
        match quote {
            Some(q) => {
                current.push(c);
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => {
                    quote = Some(c);
                    current.push(c);
                }
                '(' => {
                    depth += 1;
                    current.push(c);
                }
                ')' => {
                    depth = depth.saturating_sub(1);
                    current.push(c);
                }
                ';' if depth == 0 => {
                    result.push(std::mem::take(&mut current));
                }
                _ => current.push(c),
            },
        }
    }
    if !current.trim().is_empty() {
        result.push(current);
    }
    result
}

/// Java `MessageFormat` quoting: `''` is one literal quote, a lone `'` starts a quoted
/// section that ends at the next lone `'` (an unterminated one quotes to the end).
fn message_format_quotes(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\'' {
            if i + 1 < chars.len() && chars[i + 1] == '\'' {
                out.push('\'');
                i += 2;
            } else {
                i += 1;
                while i < chars.len() {
                    if chars[i] == '\'' {
                        if i + 1 < chars.len() && chars[i + 1] == '\'' {
                            out.push('\'');
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        out.push(chars[i]);
                        i += 1;
                    }
                }
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Parses `tr("...", "...")` / `"..."` into the formatted text (Java MessageFormat applied).
fn parse_tr(text: &str) -> Option<String> {
    let text = text.trim().trim_end_matches(';').trim();
    let inner = if let Some(rest) = text.strip_prefix("tr(") {
        rest.strip_suffix(')')?
    } else if let Some(rest) = text.strip_prefix('"') {
        rest.strip_suffix('"')?
    } else {
        return None;
    };
    let args = split_args(inner)
        .into_iter()
        .map(|arg| arg.trim().trim_matches('"').to_string())
        .collect::<Vec<_>>();
    let template = args.first()?.clone();
    let mut out = template;
    for (index, arg) in args.iter().skip(1).enumerate() {
        out = out.replace(&format!("{{{index}}}"), arg);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapcss::data::{Bounds, Node, Relation, Way};

    fn dataset() -> DataSet {
        let mut ds = DataSet::default();
        for (id, lon) in [(1, 0.0), (2, 1.0), (3, 2.0), (4, 3.0)] {
            ds.nodes.push(Node {
                id,
                lon,
                lat: 0.0,
                tags: Tags::new(),
            });
        }
        let mut highway = Tags::new();
        highway.put("highway", "residential");
        ds.ways.push(Way {
            id: 10,
            nodes: vec![1, 2, 3],
            tags: highway,
        });
        let mut footway = Tags::new();
        footway.put("highway", "footway");
        ds.ways.push(Way {
            id: 11,
            nodes: vec![3, 4],
            tags: footway,
        });
        let mut relation_tags = Tags::new();
        relation_tags.put("type", "multipolygon");
        ds.relations.push(Relation {
            id: 20,
            members: vec![("way".to_string(), 10, "outer".to_string())],
            tags: relation_tags,
        });
        let mut node_tags = Tags::new();
        node_tags.put("barrier", "bollard");
        ds.nodes[2].tags = node_tags;
        ds
    }

    fn parse_one(text: &str) -> Rule {
        let rules = parse_stylesheet(text);
        assert_eq!(rules.len(), 1, "{text}");
        rules.into_iter().next().unwrap()
    }

    fn matches(rule: &Rule, ds: &DataSet, osm: Prim) -> Vec<Match> {
        let mut classes = HashSet::new();
        rule.evaluate_all(ds, osm, &mut classes)
    }

    #[test]
    fn parses_child_selector_and_link_index() {
        let rule = parse_one(
            r#"way[highway] >[index=1] node {
                throwWarning: tr("first node {0}", "{0.key}");
            }"#,
        );
        let ds = dataset();
        // Node 2 is the second node of way 10 (index 1), so index=1 does not match.
        assert!(matches(&rule, &ds, Prim::Node(2)).is_empty());
        // Node 1 is the first node (index 0).
        assert_eq!(matches(&rule, &ds, Prim::Node(1)).len(), 1);
    }

    #[test]
    fn child_selector_last_index() {
        let rule = parse_one(
            r#"way[highway] >[index=-1] node {
                throwWarning: "last";
            }"#,
        );
        let ds = dataset();
        assert!(matches(&rule, &ds, Prim::Node(1)).is_empty());
        assert_eq!(matches(&rule, &ds, Prim::Node(3)).len(), 1);
    }

    #[test]
    fn child_selector_matches_and_reports_parent() {
        let rule = parse_one(
            r#"way[highway=residential] > node[barrier] {
                throwWarning: "barrier on residential";
            }"#,
        );
        let ds = dataset();
        let found = matches(&rule, &ds, Prim::Node(3));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].primitives, vec![Prim::Node(3), Prim::Way(10)]);
        assert_eq!(found[0].highlighted, vec![Prim::Node(3)]);
        // Node 1 is on the residential way but has no barrier tag.
        assert!(matches(&rule, &ds, Prim::Node(1)).is_empty());
    }

    #[test]
    fn parent_selector_matches_child() {
        let rule = parse_one(
            r#"node[barrier] < way[highway] {
                throwWarning: "way with barrier";
            }"#,
        );
        let ds = dataset();
        let found = matches(&rule, &ds, Prim::Way(10));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].primitives, vec![Prim::Way(10), Prim::Node(3)]);
        // Node 3 is also the first node of way 11.
        let found = matches(&rule, &ds, Prim::Way(11));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].primitives, vec![Prim::Way(11), Prim::Node(3)]);
    }

    #[test]
    fn link_role_condition() {
        let rule = parse_one(
            r#"relation[type=multipolygon] >[role="outer"] way {
                throwWarning: "outer member";
            }"#,
        );
        let ds = dataset();
        assert_eq!(matches(&rule, &ds, Prim::Way(10)).len(), 1);
        assert!(matches(&rule, &ds, Prim::Way(11)).is_empty());
    }

    #[test]
    fn a_class_condition_on_the_child_keeps_the_parent_out_of_the_primitives() {
        let rules = parse_stylesheet(
            r#"way[highway] > node!.not_set { throwWarning: "child class"; }"#,
        );
        let mut ds = dataset();
        let mut classes = HashSet::new();
        let matches = rules[0].evaluate_all(&ds, Prim::Node(1), &mut classes);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].primitives, vec![Prim::Node(1)]);
        // Without the class condition the parent way is included, like JOSM.
        let rules = parse_stylesheet(r#"way[highway] > node[barrier] { throwWarning: "x"; }"#);
        let matches = rules[0].evaluate_all(&ds, Prim::Node(3), &mut classes);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].primitives, vec![Prim::Node(3), Prim::Way(10)]);
    }

    #[test]
    fn non_ascii_regex_values_survive_comment_stripping() {        // `strip_comments` used to cast UTF-8 bytes to chars, turning "Straße"
        // into "StraÃ\u{9f}e" and silently disabling every rule that mentions it.
        let rules = parse_stylesheet(
            r#"/* comment with Straße */
               *[name =~ /.*Straße.*/] { throwError: "street name contains ß"; }"#,
        );
        let mut ds = dataset();
        ds.ways[0].tags.put("name", "Test Straße");
        let mut classes = HashSet::new();
        let matches = rules[0].evaluate_all(&ds, Prim::Way(10), &mut classes);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].message, "street name contains ß");
    }

    #[test]
    fn in_downloaded_area_uses_bounds() {
        let node_rule = parse_one(r#"node:in-downloaded-area { throwWarning: "inside"; }"#);
        let way_rule = parse_one(r#"way:in-downloaded-area { throwWarning: "inside"; }"#);
        let mut ds = dataset();
        // No bounds: the source area is empty, so nothing matches.
        assert!(matches(&node_rule, &ds, Prim::Node(1)).is_empty());
        assert!(matches(&way_rule, &ds, Prim::Way(10)).is_empty());
        ds.bounds = Some(Bounds {
            min_lat: -1.0,
            min_lon: -1.0,
            max_lat: 1.0,
            max_lon: 2.5,
        });
        assert_eq!(matches(&node_rule, &ds, Prim::Node(1)).len(), 1);
        assert!(matches(&node_rule, &ds, Prim::Node(4)).is_empty());
        // A way is in the area only when every node is; way 11 has nodes outside.
        assert_eq!(matches(&way_rule, &ds, Prim::Way(10)).len(), 1);
        assert!(matches(&way_rule, &ds, Prim::Way(11)).is_empty());
        // Relations are never "outside the download area".
        let relation_rule =
            parse_one(r#"relation:in-downloaded-area { throwWarning: "inside"; }"#);
        assert_eq!(matches(&relation_rule, &ds, Prim::Relation(20)).len(), 1);
    }

    #[test]
    fn class_condition_and_set_class() {
        let rules = parse_stylesheet(
            r#"way[highway=residential] { set major_road; }
               way.major_road[highway] { throwWarning: "major road"; }
               way!.major_road[highway] { throwWarning: "minor road"; }"#,
        );
        assert_eq!(rules.len(), 3);
        let ds = dataset();
        let mut classes = HashSet::new();
        assert!(rules[0].evaluate_all(&ds, Prim::Way(10), &mut classes).is_empty());
        assert!(classes.contains("major_road"));
        let found = rules[1].evaluate_all(&ds, Prim::Way(10), &mut classes);
        assert_eq!(found.len(), 1);
        let found = rules[2].evaluate_all(&ds, Prim::Way(10), &mut classes);
        assert!(found.is_empty());
    }

    #[test]
    fn pseudoclasses_closed_tagged_and_connection() {
        let closed = parse_one(r#"*:closed { throwWarning: "closed"; }"#);
        let tagged = parse_one(r#"node:tagged { throwWarning: "tagged"; }"#);
        let connection = parse_one(r#"node:connection { throwWarning: "connection"; }"#);
        let ds = dataset();
        assert!(matches(&closed, &ds, Prim::Way(10)).is_empty());
        assert_eq!(matches(&closed, &ds, Prim::Relation(20)).len(), 1);
        assert_eq!(matches(&tagged, &ds, Prim::Node(3)).len(), 1);
        assert!(matches(&tagged, &ds, Prim::Node(1)).is_empty());
        // Node 3 is shared by ways 10 and 11.
        assert_eq!(matches(&connection, &ds, Prim::Node(3)).len(), 1);
        assert!(matches(&connection, &ds, Prim::Node(1)).is_empty());
    }

    #[test]
    fn expression_condition_with_tag_and_parent_tag() {
        let rule = parse_one(
            r#"way[lanes][mod(tag("lanes"), 2) = 1] { throwWarning: "odd lanes"; }"#,
        );
        let mut ds = dataset();
        ds.ways[0].tags.put("lanes", "3");
        assert_eq!(matches(&rule, &ds, Prim::Way(10)).len(), 1);
        ds.ways[0].tags.put("lanes", "2");
        assert!(matches(&rule, &ds, Prim::Way(10)).is_empty());
    }

    #[test]
    fn eval_expression_counts_tags() {
        let rule = parse_one(
            r#"node[eval(number_of_tags()) = 1] { throwWarning: "one tag"; }"#,
        );
        let ds = dataset();
        assert_eq!(matches(&rule, &ds, Prim::Node(3)).len(), 1);
        assert!(matches(&rule, &ds, Prim::Node(1)).is_empty());
    }

    #[test]
    fn placeholder_on_child_selector_uses_right_conditions() {
        let rule = parse_one(
            r#"way > node[barrier=bollard] {
                throwWarning: tr("{0} is {1}", "{0.key}", "{0.value}");
            }"#,
        );
        let ds = dataset();
        let found = matches(&rule, &ds, Prim::Node(3));
        assert_eq!(found[0].message, "barrier is bollard");
    }

    #[test]
    fn parses_multi_selector_rule() {
        let rule = parse_one(
            r#"node[amenity=bench],
               way[highway=footway] {
                throwWarning: "either";
            }"#,
        );
        assert_eq!(rule.selectors.len(), 2);
    }

    #[test]
    fn parses_and_evaluates_deprecated_rule() {
        let rules = parse_stylesheet(
            r#"*[barrier=wire_fence] {
                throwWarning: tr("{0} is deprecated", "{0.tag}");
                group: tr("deprecated tagging");
                suggestAlternative: "barrier=fence + fence_type=chain_link";
                fixAdd: "barrier=fence";
            }"#,
        );
        assert_eq!(rules.len(), 1);
        let mut tags = Tags::new();
        tags.put("barrier", "wire_fence");
        let mut ds = DataSet::default();
        ds.nodes.push(Node {
            id: 1,
            lon: 0.0,
            lat: 0.0,
            tags,
        });
        let found = matches(&rules[0], &ds, Prim::Node(1));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].message, "deprecated tagging");
        assert_eq!(
            found[0].description.as_deref(),
            Some("barrier=wire_fence is deprecated, use barrier=fence + fence_type=chain_link instead")
        );
        assert!(found[0].fixable);
        assert_eq!(
            found[0].fixes,
            vec![ResolvedFix::Add {
                key: "barrier".to_owned(),
                value: "fence".to_owned(),
            }]
        );
    }

    #[test]
    fn fix_instructions_resolve_placeholders() {
        let rules = parse_stylesheet(
            r#"way[foo=bar] {
                throwWarning: "x";
                fixRemove: "{0.key}";
                fixChangeKey: "{0.key}=>baz";
                fixDeleteObject: this;
            }"#,
        );
        let mut tags = Tags::new();
        tags.put("foo", "bar");
        let mut ds = DataSet::default();
        ds.ways.push(crate::mapcss::data::Way {
            id: 7,
            nodes: vec![],
            tags,
        });
        let found = matches(&rules[0], &ds, Prim::Way(7));
        assert_eq!(
            found[0].fixes,
            vec![
                ResolvedFix::Remove {
                    key: "foo".to_owned()
                },
                ResolvedFix::ChangeKey {
                    old_key: "foo".to_owned(),
                    new_key: "baz".to_owned()
                },
                ResolvedFix::DeleteObject,
            ]
        );
    }

    #[test]
    fn resolves_value_placeholder_and_message_format_quotes() {
        let rules = parse_stylesheet(
            r#"*[shop=yes] {
                throwWarning: tr("{0}={1} is unspecific. Please replace ''{1}'' by a specific value.", "{0.key}", "{0.value}");
            }"#,
        );
        let mut tags = Tags::new();
        tags.put("shop", "yes");
        let mut ds = DataSet::default();
        ds.nodes.push(Node {
            id: 1,
            lon: 0.0,
            lat: 0.0,
            tags,
        });
        let found = matches(&rules[0], &ds, Prim::Node(1));
        assert_eq!(
            found[0].message,
            "shop=yes is unspecific. Please replace 'yes' by a specific value."
        );
    }

    #[test]
    fn parses_multi_condition_and_key_form() {
        let rules = parse_stylesheet(
            r#"*[color][!colour] {
                throwWarning: tr("{0} is deprecated", "{0.key}");
                group: tr("deprecated tagging");
            }"#,
        );
        let mut tags = Tags::new();
        tags.put("color", "red");
        let mut ds = DataSet::default();
        ds.nodes.push(Node {
            id: 1,
            lon: 0.0,
            lat: 0.0,
            tags,
        });
        let found = matches(&rules[0], &ds, Prim::Node(1));
        assert_eq!(found[0].message, "deprecated tagging");
        assert_eq!(found[0].description.as_deref(), Some("color is deprecated"));
    }

    #[test]
    fn unsupported_selector_is_skipped() {
        let rules = parse_stylesheet(
            r#"way[highway] + node { throwWarning: "sibling"; }
               way[highway] { throwWarning: "plain"; }"#,
        );
        assert_eq!(rules.len(), 1);
    }

    #[test]
    fn parses_validator_stylesheets() {
        let deprecated = parse_stylesheet(include_str!(
            "../../../../resources/data/validator/deprecated.mapcss"
        ));
        assert!(
            deprecated.len() > 150,
            "parsed {} deprecated rules",
            deprecated.len()
        );
        for (name, source) in [
            (
                "unnecessary",
                include_str!("../../../../resources/data/validator/unnecessary.mapcss"),
            ),
            (
                "numeric",
                include_str!("../../../../resources/data/validator/numeric.mapcss"),
            ),
            (
                "combinations",
                include_str!("../../../../resources/data/validator/combinations.mapcss"),
            ),
            (
                "addresses",
                include_str!("../../../../resources/data/validator/addresses.mapcss"),
            ),
            (
                "geometry",
                include_str!("../../../../resources/data/validator/geometry.mapcss"),
            ),
            (
                "highway",
                include_str!("../../../../resources/data/validator/highway.mapcss"),
            ),
            (
                "multiple",
                include_str!("../../../../resources/data/validator/multiple.mapcss"),
            ),
            (
                "relation",
                include_str!("../../../../resources/data/validator/relation.mapcss"),
            ),
            (
                "religion",
                include_str!("../../../../resources/data/validator/religion.mapcss"),
            ),
            (
                "wikipedia",
                include_str!("../../../../resources/data/validator/wikipedia.mapcss"),
            ),
        ] {
            assert!(
                !parse_stylesheet(source).is_empty(),
                "{name} parsed no rules"
            );
        }
    }
}


#[cfg(test)]
mod spatial_selector_tests {
    use super::*;
    use crate::mapcss::data::{DataSet, Node, Prim, Tags, Way};

    fn square(ds: &mut DataSet, base: i64, way: i64, min: f64, max: f64, tags: &[(&str, &str)]) {
        for (i, (lon, lat)) in [
            (min, min),
            (max, min),
            (max, max),
            (min, max),
        ]
        .into_iter()
        .enumerate()
        {
            ds.nodes.push(Node {
                id: base + i as i64,
                lon,
                lat,
                tags: Tags::new(),
            });
        }
        let mut way_tags = Tags::new();
        for (key, value) in tags {
            way_tags.put(*key, *value);
        }
        ds.ways.push(Way {
            id: way,
            nodes: vec![base, base + 1, base + 2, base + 3, base],
            tags: way_tags,
        });
    }

    fn matches(selector: &Selector, ds: &DataSet, prim: Prim) -> MatchState {
        let classes = HashSet::new();
        let env = Env {
            ds,
            classes: &classes,
            zoom: None,
        };
        let mut state = MatchState::default();
        let mut cache = LinkMatchCache::new();
        assert!(selector.matches(&env, prim, &mut state, &mut cache));
        state
    }

    #[test]
    fn spatial_operators_parse() {
        assert!(matches!(
            parse_selector("node ∈ area[building]").map(|s| match s {
                Selector::Link(link) => link.kind,
                _ => panic!(),
            }),
            Some(LinkKind::SubsetOrEqual)
        ));
        assert!(matches!(
            parse_selector("area[power] ⊇ *[transformer]").map(|s| match s {
                Selector::Link(link) => link.kind,
                _ => panic!(),
            }),
            Some(LinkKind::SupersetOrEqual)
        ));
        assert!(matches!(
            parse_selector("area[building] ⧉ area[building]").map(|s| match s {
                Selector::Link(link) => link.kind,
                _ => panic!(),
            }),
            Some(LinkKind::Crossing)
        ));
    }

    #[test]
    fn inside_finds_contained_primitives() {
        let mut ds = DataSet::default();
        square(&mut ds, 1, 10, 0.0, 10.0, &[("building", "yes")]);
        ds.nodes.push(Node {
            id: 100,
            lon: 5.0,
            lat: 5.0,
            tags: Tags::new(),
        });
        square(&mut ds, 20, 11, 1.0, 2.0, &[("building", "yes")]);
        let selector = parse_selector("*[building] ∈ area[building]").unwrap();
        let state = matches(&selector, &ds, Prim::Way(10));
        // The outer way is its own area; the inner building way is the child.
        assert_eq!(state.children, vec![Prim::Way(11)]);
    }

    #[test]
    fn superset_finds_enclosing_areas_and_crossing_finds_overlaps() {
        let mut ds = DataSet::default();
        square(&mut ds, 1, 10, 0.0, 10.0, &[("power", "substation")]);
        square(&mut ds, 20, 11, 1.0, 2.0, &[("building", "yes")]);
        square(&mut ds, 40, 12, 1.5, 2.5, &[("building", "yes")]);
        ds.nodes.push(Node {
            id: 200,
            lon: 1.5,
            lat: 1.5,
            tags: Tags::new(),
        });
        let superset = parse_selector("area[power=substation] ⊇ *[building]").unwrap();
        let state = matches(&superset, &ds, Prim::Way(11));
        assert_eq!(state.children, vec![Prim::Way(10)]);

        let crossing = parse_selector("area[building] ⧉ area[building]").unwrap();
        let state = matches(&crossing, &ds, Prim::Way(11));
        assert!(state.children.contains(&Prim::Way(12)), "{state:?}");
    }

    #[test]
    fn non_ascii_selector_text_does_not_panic() {
        // Splitting a selector walks bytes; a multi-byte character must not
        // be sliced in the middle.
        for text in [
            "node[name=Straße]",
            "node[ä]",
            "node[ä] > way[ö]",
            "*[name=\"Straße\"]",
            "node[!name=日本]",
        ] {
            let _ = parse_selector(text);
            let _ = parse_stylesheet(&format!("{text} {{ throwWarning: tr(\"x\"); }}"));
        }
    }

    #[test]
    fn malformed_stylesheets_do_not_panic() {
        let documents = [
            "",
            "{",
            "}",
            "node {",
            "node { throwWarning: }",
            "node { throwWarning: \"unterminated; }",
            "node { throwWarning: tr(\"a\")); }",
            "node { throwWarning: \"x\"); }",
            "node[name=] { throwWarning: \"x\"; }",
            "node[ { throwWarning: \"x\"; }",
            "node] { throwWarning: \"x\"; }",
            ">[index] { throwWarning: \"x\"; }",
            "node > > way { throwWarning: \"x\"; }",
            "node { set .a=1 }",
            "node { set = }",
            "node { fixChangeKey: \"a\"; }",
            "node { throwWarning: tr(\"a\", \"b\", \"c\"); }",
        ];
        for document in documents {
            let _ = parse_stylesheet(document);
        }
    }

    #[test]
    fn deeply_nested_selectors_are_rejected_instead_of_overflowing() {
        let chain = format!("node{}", " > node".repeat(100_000));
        assert!(parse_selector(&chain).is_none());
        assert!(parse_selector("node[name='unterminated]").is_none());
        // A realistic chain still parses.
        assert!(parse_selector("node > way > relation").is_some());
    }
}
