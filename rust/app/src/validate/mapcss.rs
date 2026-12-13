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

pub mod expr;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use crate::osm::{DataSet, Tags};
use crate::validate::{Prim, Severity, is_tagged};

use self::expr::{EvalEnv, Expr};

/// Compiles a MapCSS regex once and reuses it. Selectors are evaluated once per primitive
/// and rule, so compiling the same pattern on every evaluation dominated validation: the
/// unnecessary stylesheet alone took 46 s on an 8k-node extract. The patterns come from the
/// bundled stylesheets (and user MapCSS), so the cache is bounded in practice.
fn regex(pattern: &str) -> Option<Arc<fancy_regex::Regex>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<fancy_regex::Regex>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(entry) = cache.get(pattern) {
        return entry.clone();
    }
    let compiled = fancy_regex::Regex::new(pattern).ok().map(Arc::new);
    cache.insert(pattern.to_string(), compiled.clone());
    compiled
}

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

impl Op {
    fn eval(self, test: Option<&str>, prototype: &str) -> bool {
        match test {
            None => matches!(self, Op::Ne | Op::NRegex),
            Some(test) => match self {
                Op::Eq => test == prototype,
                Op::Ne => test != prototype,
                Op::Greater | Op::GreaterEq | Op::Less | Op::LessEq => {
                    let (Ok(test), Ok(prototype)) = (test.parse::<f64>(), prototype.parse::<f64>())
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
                    if self == Op::Regex { matches } else { !matches }
                }
                Op::OneOf => test.split(';').map(str::trim).any(|part| part == prototype),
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
    },
    Compare {
        key: KeyPattern,
        op: Op,
        value: String,
        consider_val_as_key: bool,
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

    fn matches(&self, tags: &Tags) -> bool {
        match self {
            TagCond::Key {
                key,
                negated,
                match_type,
            } => {
                let result = match key {
                    KeyPattern::Literal(key) => match match_type {
                        KeyMatch::Eq => tags.contains_key(key),
                        KeyMatch::True => tags.get(key).is_some_and(is_true),
                        KeyMatch::False => tags.get(key).is_some_and(is_false),
                    },
                    KeyPattern::Regex(pattern) => {
                        let regex = regex(pattern);
                        let found = regex.is_some_and(|regex| {
                            tags.iter()
                                .any(|(key, _)| regex.is_match(key).unwrap_or(false))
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
            } => match key {
                KeyPattern::Literal(key) => {
                    let test = tags.get(key);
                    let prototype = if *consider_val_as_key {
                        tags.get(value).unwrap_or(value)
                    } else {
                        value.as_str()
                    };
                    op.eval(test, prototype)
                }
                KeyPattern::Regex(pattern) => {
                    let regex = regex(pattern);
                    regex.is_some_and(|regex| {
                        tags.iter().any(|(key, tag_value)| {
                            regex.is_match(key).unwrap_or(false) && op.eval(Some(tag_value), value)
                        })
                    })
                }
            },
        }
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
            Cond::Class { name, negated } => env.classes.contains(name) != *negated,
            Cond::Pseudo { name, negated } => pseudo_applies(env, osm, state, name) != *negated,
            Cond::Expr(expression) => expr::eval(expression, &eval_env(env, osm, state)).truthy(),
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
            match (
                expr::tags_of(ds, osm),
                other.and_then(|other| expr::tags_of(ds, other)),
            ) {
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
            Prim::Node(id) => ds
                .referrers()
                .node_ways
                .get(&id)
                .is_none_or(|ways| ways.is_empty()),
            _ => false,
        },
        "connection" => match osm {
            Prim::Node(id) => {
                ds.referrers()
                    .node_ways
                    .get(&id)
                    .map_or(0, Vec::len)
                    >= 2
            }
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

fn is_multipolygon(relation: &crate::osm::Relation) -> bool {
    matches!(
        relation.tags.get("type"),
        Some("multipolygon") | Some("boundary")
    )
}

fn completely_downloaded(ds: &DataSet, prim: Prim) -> bool {
    match prim {
        Prim::Node(id) => ds.node(id).is_some(),
        Prim::Way(id) => ds
            .way(id)
            .is_some_and(|way| way.nodes.iter().all(|node| ds.node(*node).is_some())),
        Prim::Relation(id) => ds.relation(id).is_some_and(|relation| {
            relation
                .members
                .iter()
                .all(|(kind, member, _)| match kind.as_str() {
                    "node" => ds.node(*member).is_some(),
                    "way" => ds.way(*member).is_some(),
                    "relation" => ds.relation(*member).is_some(),
                    _ => false,
                })
        }),
    }
}

/// `ConditionFactory.inDownloadedArea`: `InDataSourceArea(false)`, i.e. a node is in the
/// area when one of its points is; a way when one node is; a relation when one member is.
fn in_downloaded_area(ds: &DataSet, prim: Prim) -> bool {
    let Some(bounds) = ds.bounds else {
        return false;
    };
    fn in_area(
        ds: &DataSet,
        bounds: crate::osm::Bounds,
        prim: Prim,
        seen: &mut HashSet<i64>,
    ) -> bool {
        match prim {
            Prim::Node(id) => ds
                .node(id)
                .is_some_and(|node| bounds.contains(node.lon, node.lat)),
            Prim::Way(id) => ds.way(id).is_some_and(|way| {
                way.nodes
                    .iter()
                    .any(|node| in_area(ds, bounds, Prim::Node(*node), seen))
            }),
            Prim::Relation(id) => {
                if !seen.insert(id) {
                    return false;
                }
                ds.relation(id).is_some_and(|relation| {
                    relation.members.iter().any(|(kind, member, _)| {
                        let prim = match kind.as_str() {
                            "node" => Prim::Node(*member),
                            "way" => Prim::Way(*member),
                            "relation" => Prim::Relation(*member),
                            _ => return false,
                        };
                        in_area(ds, bounds, prim, seen)
                    })
                })
            }
        }
    }
    in_area(ds, bounds, prim, &mut HashSet::new())
}

/// `OsmPrimitive.hasSameInterestingTags`: every interesting key of either object has the
/// same value in both.
fn same_interesting_tags(tags: &Tags, other: &Tags) -> bool {
    for (key, value) in tags.iter().chain(other.iter()) {
        if crate::validate::is_uninteresting_key(key) {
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
    Index { op: Op, expected: String },
    Role { op: Op, role: String },
    Pseudo { name: String, negated: bool },
}

impl LinkCond {
    fn applies(&self, env: &Env, osm: Prim, state: &MatchState) -> bool {
        match self {
            LinkCond::Index { op, expected } => {
                let (Some(index), Some(count)) = (state.index, state.count) else {
                    return false;
                };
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
            LinkCond::Pseudo { name, negated } => pseudo_applies(env, osm, state, name) != *negated,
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
    if state.child.is_some()
        && let Prim::Relation(id) = osm
    {
        let relation = ds.relation(id)?;
        return relation.members.get(index).map(|(_, _, role)| role.clone());
    }
    None
}

#[derive(Clone, Debug)]
pub struct GeneralSelector {
    pub base: Base,
    pub conditions: Vec<Cond>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Child,
    Parent,
    Sibling,
    SubsetOrEqual,
    NotSubsetOrEqual,
    SupersetOrEqual,
    NotSupersetOrEqual,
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

/// The primitive a matching selector found next to the one under test.
#[derive(Clone, Debug, Default)]
pub struct MatchState {
    pub parent: Option<Prim>,
    pub child: Option<Prim>,
    /// Children found by the subset/superset/crossing selectors.
    pub children: Vec<Prim>,
    pub index: Option<usize>,
    pub count: Option<usize>,
}

/// The data a selector is matched against: the dataset and the MapCSS classes set so far
/// for the primitive under test.
pub struct Env<'a> {
    pub ds: &'a DataSet,
    pub classes: &'a HashSet<String>,
    pub rings: &'a MatchCache,
}

/// One area's rings and their bounds, computed once and reused.
pub struct AreaGeometry {
    pub rings: Vec<Vec<(f64, f64)>>,
    pub bounds: Option<RingBounds>,
}

impl AreaGeometry {
    fn new(rings: Vec<Vec<(f64, f64)>>) -> AreaGeometry {
        let bounds = rings_bounds(&rings);
        AreaGeometry { rings, bounds }
    }
}

/// `area_rings` memoized for one validator run: the spatial link selectors ask for the
/// same candidate's rings once per primitive on the other side, which is quadratic.
#[derive(Default)]
pub struct MatchCache {
    areas: std::cell::RefCell<std::collections::HashMap<Prim, std::rc::Rc<AreaGeometry>>>,
    spatial: OnceLock<SpatialIndex>,
}

impl MatchCache {
    fn area(&self, ds: &DataSet, prim: Prim) -> std::rc::Rc<AreaGeometry> {
        if let Some(area) = self.areas.borrow().get(&prim) {
            return area.clone();
        }
        let area = std::rc::Rc::new(AreaGeometry::new(area_rings(ds, prim)));
        self.areas.borrow_mut().insert(prim, area.clone());
        area
    }

    fn spatial(&self, ds: &DataSet) -> &SpatialIndex {
        self.spatial.get_or_init(|| SpatialIndex::build(ds))
    }
}

// ---------------------------------------------------------------------------------------
// Spatial index
// ---------------------------------------------------------------------------------------

/// A uniform lon/lat grid over the primitives' bounding boxes: the spatial selectors
/// (`∈`, `⧉`, `⊆`, `⊇`) used to walk every primitive of the data set for every area they
/// matched, which is quadratic on a country extract.
const FINE_CELL: f64 = 0.001;
const COARSE_CELL: f64 = 0.01;
/// Objects touching at most this many fine cells go in the fine grid.
const MAX_FINE_INSERT_CELLS: i64 = 64;
/// Otherwise at most this many coarse cells; larger objects are global.
const MAX_COARSE_INSERT_CELLS: i64 = 64;
/// A query covering more fine cells than this falls back to a linear scan, which is
/// cheaper than enumerating a country-sized cell rectangle.
const MAX_QUERY_FINE_CELLS: i64 = 1024;

fn cell_key(lon: f64, lat: f64, cell: f64) -> (i64, i64) {
    ((lon / cell).floor() as i64, (lat / cell).floor() as i64)
}

fn bounds_overlap(a: RingBounds, b: RingBounds) -> bool {
    a.0 <= b.2 && a.2 >= b.0 && a.1 <= b.3 && a.3 >= b.1
}

fn bounds_contain(outer: RingBounds, inner: RingBounds) -> bool {
    outer.0 <= inner.0 && outer.1 <= inner.1 && outer.2 >= inner.2 && outer.3 >= inner.3
}

fn bounds_union(bounds: Option<RingBounds>, other: Option<RingBounds>) -> Option<RingBounds> {
    match (bounds, other) {
        (None, other) => other,
        (bounds, None) => bounds,
        (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))),
    }
}

fn cell_span(bounds: RingBounds, cell: f64) -> i64 {
    let (min_col, min_row) = cell_key(bounds.0, bounds.1, cell);
    let (max_col, max_row) = cell_key(bounds.2, bounds.3, cell);
    (max_col - min_col + 1).max(1) * (max_row - min_row + 1).max(1)
}

fn insert_into_cells(
    cells: &mut HashMap<(i64, i64), Vec<u32>>,
    index: u32,
    bounds: RingBounds,
    cell: f64,
) {
    let (min_col, min_row) = cell_key(bounds.0, bounds.1, cell);
    let (max_col, max_row) = cell_key(bounds.2, bounds.3, cell);
    for row in min_row..=max_row {
        for col in min_col..=max_col {
            cells.entry((col, row)).or_default().push(index);
        }
    }
}

#[derive(Default)]
struct Grid {
    fine: HashMap<(i64, i64), Vec<u32>>,
    coarse: HashMap<(i64, i64), Vec<u32>>,
    /// Very large objects (a country boundary, say), always tested.
    huge: Vec<u32>,
}

impl Grid {
    fn insert(&mut self, index: u32, bounds: RingBounds) {
        if cell_span(bounds, FINE_CELL) <= MAX_FINE_INSERT_CELLS {
            insert_into_cells(&mut self.fine, index, bounds, FINE_CELL);
        } else if cell_span(bounds, COARSE_CELL) <= MAX_COARSE_INSERT_CELLS {
            insert_into_cells(&mut self.coarse, index, bounds, COARSE_CELL);
        } else {
            self.huge.push(index);
        }
    }

    /// Collects the object indices in the cells the query touches. An object spans
    /// several cells, so the caller de-duplicates.
    fn gather(&self, query: RingBounds, found: &mut Vec<u32>) {
        let (min_col, min_row) = cell_key(query.0, query.1, FINE_CELL);
        let (max_col, max_row) = cell_key(query.2, query.3, FINE_CELL);
        for row in min_row..=max_row {
            for col in min_col..=max_col {
                if let Some(list) = self.fine.get(&(col, row)) {
                    found.extend_from_slice(list);
                }
            }
        }
        let (min_col, min_row) = cell_key(query.0, query.1, COARSE_CELL);
        let (max_col, max_row) = cell_key(query.2, query.3, COARSE_CELL);
        for row in min_row..=max_row {
            for col in min_col..=max_col {
                if let Some(list) = self.coarse.get(&(col, row)) {
                    found.extend_from_slice(list);
                }
            }
        }
        found.extend_from_slice(&self.huge);
    }
}

/// Every primitive's bounding box, in dataset order, with a grid per primitive kind.
#[derive(Default)]
struct SpatialIndex {
    /// Every object once, in insertion order (nodes, ways, relations).
    objects: Vec<(Prim, RingBounds)>,
    bounds: HashMap<Prim, RingBounds>,
    /// Slots of each kind, in the same order as `objects`.
    node_slots: Vec<u32>,
    way_slots: Vec<u32>,
    relation_slots: Vec<u32>,
    nodes: Grid,
    ways: Grid,
    relations: Grid,
}

/// The bounding box of all coordinates [`primitive_coords`] visits for `prim`.
fn primitive_bounds(ds: &DataSet, prim: Prim) -> Option<RingBounds> {
    match prim {
        Prim::Node(id) => ds
            .node(id)
            .map(|node| (node.lon, node.lat, node.lon, node.lat)),
        Prim::Way(id) => way_bounds(ds, id),
        Prim::Relation(id) => ds.relation(id).and_then(|relation| {
            let mut bounds = None;
            for (kind, member, _) in &relation.members {
                let member_bounds = match kind.as_str() {
                    "node" => ds
                        .node(*member)
                        .map(|node| (node.lon, node.lat, node.lon, node.lat)),
                    "way" => way_bounds(ds, *member),
                    _ => None,
                };
                bounds = bounds_union(bounds, member_bounds);
            }
            bounds
        }),
    }
}

fn way_bounds(ds: &DataSet, id: i64) -> Option<RingBounds> {
    let way = ds.way(id)?;
    let mut bounds = None;
    for member in &way.nodes {
        let node_bounds = ds
            .node(*member)
            .map(|node| (node.lon, node.lat, node.lon, node.lat));
        bounds = bounds_union(bounds, node_bounds);
    }
    bounds
}

impl SpatialIndex {
    fn build(ds: &DataSet) -> SpatialIndex {
        let mut index = SpatialIndex::default();
        for node in &ds.nodes {
            let bounds = (node.lon, node.lat, node.lon, node.lat);
            let slot = index.push(Prim::Node(node.id), bounds);
            index.node_slots.push(slot);
            index.nodes.insert(slot, bounds);
        }
        for way in &ds.ways {
            if let Some(bounds) = primitive_bounds(ds, Prim::Way(way.id)) {
                let slot = index.push(Prim::Way(way.id), bounds);
                index.way_slots.push(slot);
                index.ways.insert(slot, bounds);
            }
        }
        for relation in &ds.relations {
            if let Some(bounds) = primitive_bounds(ds, Prim::Relation(relation.id)) {
                let slot = index.push(Prim::Relation(relation.id), bounds);
                index.relation_slots.push(slot);
                index.relations.insert(slot, bounds);
            }
        }
        index
    }

    fn push(&mut self, prim: Prim, bounds: RingBounds) -> u32 {
        let slot = self.objects.len() as u32;
        self.objects.push((prim, bounds));
        self.bounds.insert(prim, bounds);
        slot
    }

    fn bounds(&self, prim: Prim) -> Option<RingBounds> {
        self.bounds.get(&prim).copied()
    }

    fn scan(
        slots: &[u32],
        objects: &[(Prim, RingBounds)],
        query: RingBounds,
        found: &mut Vec<Prim>,
    ) {
        for &slot in slots {
            let (prim, bounds) = objects[slot as usize];
            if bounds_overlap(bounds, query) {
                found.push(prim);
            }
        }
    }

    /// Every primitive of the requested kinds whose bounding box overlaps `query`, in
    /// dataset order (nodes, ways, relations).
    fn query(&self, query: RingBounds, nodes: bool, ways: bool, relations: bool) -> Vec<Prim> {
        let mut found = Vec::new();
        if cell_span(query, FINE_CELL) > MAX_QUERY_FINE_CELLS {
            if nodes {
                Self::scan(&self.node_slots, &self.objects, query, &mut found);
            }
            if ways {
                Self::scan(&self.way_slots, &self.objects, query, &mut found);
            }
            if relations {
                Self::scan(&self.relation_slots, &self.objects, query, &mut found);
            }
            return found;
        }
        let mut raw = Vec::new();
        if nodes {
            self.nodes.gather(query, &mut raw);
        }
        if ways {
            self.ways.gather(query, &mut raw);
        }
        if relations {
            self.relations.gather(query, &mut raw);
        }
        raw.sort_unstable();
        raw.dedup();
        found.extend(
            raw.into_iter()
                .filter(|slot| bounds_overlap(self.objects[*slot as usize].1, query))
                .map(|slot| self.objects[slot as usize].0),
        );
        found
    }
}

impl Selector {
    pub fn matches(&self, env: &Env, osm: Prim, state: &mut MatchState) -> bool {
        match self {
            Selector::General(general) => general.matches(env, osm, state),
            Selector::Link(link) => link.matches(env, osm, state),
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
        base_matches(self.base, env.ds, osm)
            && self
                .conditions
                .iter()
                .all(|condition| condition.applies(env, osm, state))
    }
}

fn base_matches(base: Base, ds: &DataSet, osm: Prim) -> bool {
    match (base, osm) {
        (Base::Any, _) => true,
        (Base::Node, Prim::Node(_)) => true,
        (Base::Way, Prim::Way(_)) => true,
        (Base::Area, Prim::Way(_)) => true,
        (Base::Relation, Prim::Relation(_)) => true,
        (Base::Area, Prim::Relation(id)) => ds.relation(id).is_some_and(is_multipolygon),
        _ => false,
    }
}

/// The primitive kinds a selector's right-hand side can match, as bit flags.
pub(crate) const KIND_NODE: u8 = 1;
pub(crate) const KIND_WAY: u8 = 2;
pub(crate) const KIND_RELATION: u8 = 4;

pub(crate) fn base_kind_mask(base: Base) -> u8 {
    match base {
        Base::Any => KIND_NODE | KIND_WAY | KIND_RELATION,
        Base::Node => KIND_NODE,
        // `area` selectors match closed ways and multipolygon relations.
        Base::Way => KIND_WAY,
        Base::Area => KIND_WAY | KIND_RELATION,
        Base::Relation => KIND_RELATION,
    }
}

pub(crate) fn selector_kind_mask(selector: &Selector) -> u8 {
    match selector {
        Selector::General(general) => base_kind_mask(general.base),
        // The right-hand selector is matched against the primitive under test.
        Selector::Link(link) => selector_kind_mask(&link.right),
    }
}

fn way_coords(ds: &DataSet, id: i64) -> Vec<(f64, f64)> {
    ds.way(id)
        .map(|way| {
            way.nodes
                .iter()
                .filter_map(|node| ds.node(*node))
                .map(|node| (node.lon, node.lat))
                .collect()
        })
        .unwrap_or_default()
}

/// Every coordinate of a primitive (a node, a way's nodes, a relation's member nodes
/// and way nodes).
fn primitive_coords(ds: &DataSet, prim: Prim) -> Vec<(f64, f64)> {
    match prim {
        Prim::Node(id) => ds
            .node(id)
            .map(|node| vec![(node.lon, node.lat)])
            .unwrap_or_default(),
        Prim::Way(id) => way_coords(ds, id),
        Prim::Relation(id) => match ds.relation(id) {
            Some(relation) => {
                let mut coords = Vec::new();
                for (kind, member, _) in &relation.members {
                    match kind.as_str() {
                        "node" => {
                            if let Some(node) = ds.node(*member) {
                                coords.push((node.lon, node.lat));
                            }
                        }
                        "way" => coords.extend(way_coords(ds, *member)),
                        _ => {}
                    }
                }
                coords
            }
            None => Vec::new(),
        },
    }
}

fn relation_incomplete(ds: &DataSet, relation: &crate::osm::Relation) -> bool {
    relation
        .members
        .iter()
        .any(|(kind, id, _)| match kind.as_str() {
            "node" => ds.node(*id).is_none(),
            "way" => ds.way(*id).is_none(),
            "relation" => ds.relation(*id).is_none(),
            _ => true,
        })
}

/// `Selector.isArea`: a closed way with at least four nodes, or a complete multipolygon
/// relation.
fn is_area_prim(ds: &DataSet, prim: Prim) -> bool {
    match prim {
        Prim::Way(id) => ds
            .way(id)
            .is_some_and(|way| way.is_closed() && way.nodes.len() >= 4),
        Prim::Relation(id) => ds.relation(id).is_some_and(|relation| {
            is_multipolygon(relation) && !relation_incomplete(ds, relation)
        }),
        Prim::Node(_) => false,
    }
}

/// The rings of an area primitive (a way's closed ring, or the member ways of a
/// multipolygon). Even-odd containment over all rings matches JOSM's multipolygon area.
fn area_rings(ds: &DataSet, prim: Prim) -> Vec<Vec<(f64, f64)>> {
    match prim {
        Prim::Way(id) => {
            let ring = way_coords(ds, id);
            if ring.len() >= 3 {
                vec![ring]
            } else {
                Vec::new()
            }
        }
        Prim::Relation(id) => ds
            .relation(id)
            .map(|relation| {
                relation
                    .members
                    .iter()
                    .filter(|(kind, _, _)| kind == "way")
                    .map(|(_, member, _)| way_coords(ds, *member))
                    .filter(|ring| ring.len() >= 3)
                    .collect()
            })
            .unwrap_or_default(),
        Prim::Node(_) => Vec::new(),
    }
}

/// Even-odd point-in-polygon (`java.awt.geom.Area.contains` uses a winding rule; for
/// well-formed multipolygons even-odd gives the same inside/outside).
fn point_in_rings(rings: &[Vec<(f64, f64)>], x: f64, y: f64) -> bool {
    let mut inside = false;
    for ring in rings {
        for pair in ring.windows(2) {
            let (x1, y1) = pair[0];
            let (x2, y2) = pair[1];
            if (y1 > y) != (y2 > y) && x < (x2 - x1) * (y - y1) / (y2 - y1) + x1 {
                inside = !inside;
            }
        }
    }
    inside
}

/// All coordinates of `prim` lie inside the area.
/// Axis-aligned bounds `(min_x, min_y, max_x, max_y)` of a set of rings.
type RingBounds = (f64, f64, f64, f64);

fn rings_bounds(rings: &[Vec<(f64, f64)>]) -> Option<RingBounds> {
    let mut bounds: Option<RingBounds> = None;
    for ring in rings {
        for &(x, y) in ring {
            bounds = Some(match bounds {
                None => (x, y, x, y),
                Some((min_x, min_y, max_x, max_y)) => {
                    (min_x.min(x), min_y.min(y), max_x.max(x), max_y.max(y))
                }
            });
        }
    }
    bounds
}

fn inside_bounds(bounds: RingBounds, x: f64, y: f64) -> bool {
    let (min_x, min_y, max_x, max_y) = bounds;
    x >= min_x && x <= max_x && y >= min_y && y <= max_y
}

fn primitive_inside_rings(ds: &DataSet, prim: Prim, area: &AreaGeometry) -> bool {
    let Some(bounds) = area.bounds else {
        return false;
    };
    let coords = primitive_coords(ds, prim);
    // The cheap bounds check rejects almost every candidate before the O(ring) test.
    !coords.is_empty()
        && coords.iter().all(|(x, y)| {
            inside_bounds(bounds, *x, *y) && point_in_rings(&area.rings, *x, *y)
        })
}

fn cross(p: (f64, f64), q: (f64, f64), r: (f64, f64)) -> f64 {
    (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
}

/// Segments properly cross (shared endpoints and collinear overlaps do not count).
fn segments_cross(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> bool {
    let d1 = cross(c, d, a);
    let d2 = cross(c, d, b);
    let d3 = cross(a, b, c);
    let d4 = cross(a, b, d);
    ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
}

/// Two areas cross when their outlines properly intersect. Identical areas and one
/// contained in the other have no crossing edge, matching JOSM's `PolygonIntersection`
/// classification (which only reports `CROSSING` when neither area contains the other).
fn areas_cross(a: &AreaGeometry, b: &AreaGeometry) -> bool {
    let (Some(a_bounds), Some(b_bounds)) = (a.bounds, b.bounds) else {
        return false;
    };
    if a_bounds.2 < b_bounds.0
        || b_bounds.2 < a_bounds.0
        || a_bounds.3 < b_bounds.1
        || b_bounds.3 < a_bounds.1
    {
        return false;
    }
    for ring_a in &a.rings {
        for pair_a in ring_a.windows(2) {
            for ring_b in &b.rings {
                for pair_b in ring_b.windows(2) {
                    if segments_cross(pair_a[0], pair_a[1], pair_b[0], pair_b[1]) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn child_count(ds: &DataSet, prim: Prim) -> usize {
    match prim {
        Prim::Way(id) => ds.way(id).map(|way| way.nodes.len()).unwrap_or(0),
        Prim::Relation(id) => ds
            .relation(id)
            .map(|relation| relation.members.len())
            .unwrap_or(0),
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

impl LinkSelector {
    fn matches(&self, env: &Env, osm: Prim, state: &mut MatchState) -> bool {
        let mut right_state = MatchState::default();
        if !self.right.matches(env, osm, &mut right_state) {
            return false;
        }
        match self.kind {
            LinkKind::Child => {
                for parent in expr::referrers(env.ds, osm) {
                    let mut left_state = MatchState::default();
                    if !self.left.matches(env, parent, &mut left_state) {
                        continue;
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
                        // check those directly instead of walking every index.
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
                            let link_state = MatchState {
                                parent: Some(parent),
                                index: Some(index),
                                count: Some(count),
                                ..MatchState::default()
                            };
                            if self
                                .link
                                .iter()
                                .all(|condition| condition.applies(env, osm, &link_state))
                            {
                                state.parent = Some(parent);
                                state.index = Some(index);
                                state.count = Some(count);
                                return true;
                            }
                        }
                        continue;
                    }
                    for index in 0..count {
                        if child_at(env.ds, parent, index) != Some(osm) {
                            continue;
                        }
                        let link_state = MatchState {
                            parent: Some(parent),
                            index: Some(index),
                            count: Some(count),
                            ..MatchState::default()
                        };
                        if self
                            .link
                            .iter()
                            .all(|condition| condition.applies(env, osm, &link_state))
                        {
                            state.parent = Some(parent);
                            state.index = Some(index);
                            state.count = Some(count);
                            return true;
                        }
                    }
                }
                false
            }
            LinkKind::Sibling => {
                let Prim::Node(node_id) = osm else {
                    return false;
                };
                for way in &env.ds.ways {
                    let Some(position) = way.nodes.iter().position(|id| *id == node_id) else {
                        continue;
                    };
                    if position == 0 {
                        continue;
                    }
                    let previous = Prim::Node(way.nodes[position - 1]);
                    let link_state = MatchState {
                        parent: Some(Prim::Way(way.id)),
                        child: Some(osm),
                        index: Some(position),
                        count: Some(way.nodes.len()),
                        ..MatchState::default()
                    };
                    let mut left_state = MatchState::default();
                    if self.left.matches(env, previous, &mut left_state)
                        && self
                            .link
                            .iter()
                            .all(|condition| condition.applies(env, previous, &link_state))
                    {
                        state.child = Some(previous);
                        state.parent = Some(Prim::Way(way.id));
                        state.index = Some(position);
                        state.count = Some(way.nodes.len());
                        return true;
                    }
                }
                false
            }
            kind @ (LinkKind::SubsetOrEqual | LinkKind::NotSubsetOrEqual) => {
                let subset = kind == LinkKind::SubsetOrEqual;
                if !is_area_prim(env.ds, osm) {
                    // Only areas can contain elements.
                    return !subset;
                }
                let area = env.rings.area(env.ds, osm);
                let mut children = Vec::new();
                if let Some(area_bounds) = area.bounds {
                    let mask = selector_kind_mask(&self.left);
                    let spatial = env.rings.spatial(env.ds);
                    for candidate in spatial.query(
                        area_bounds,
                        mask & KIND_NODE != 0,
                        mask & KIND_WAY != 0,
                        mask & KIND_RELATION != 0,
                    ) {
                        if candidate == osm {
                            continue;
                        }
                        // A contained primitive must lie inside the area's bounds.
                        // Reject before evaluating the left selector's tags.
                        if !spatial.bounds(candidate).is_some_and(|candidate_bounds| {
                            bounds_contain(area_bounds, candidate_bounds)
                        }) {
                            continue;
                        }
                        let mut left_state = MatchState {
                            parent: Some(osm),
                            ..MatchState::default()
                        };
                        if !self.left.matches(env, candidate, &mut left_state) {
                            continue;
                        }
                        if primitive_inside_rings(env.ds, candidate, &area) {
                            children.push(candidate);
                        }
                    }
                }
                state.parent = Some(osm);
                state.children = children;
                subset == !state.children.is_empty()
            }
            kind @ (LinkKind::SupersetOrEqual | LinkKind::NotSupersetOrEqual) => {
                let superset = kind == LinkKind::SupersetOrEqual;
                let valid = match osm {
                    Prim::Node(id) => env.ds.node(id).is_some(),
                    _ => is_area_prim(env.ds, osm),
                };
                if !valid {
                    return !superset;
                }
                let mut children = Vec::new();
                let spatial = env.rings.spatial(env.ds);
                if let Some(osm_bounds) = spatial.bounds(osm) {
                    let mask = selector_kind_mask(&self.left);
                    for candidate in spatial.query(
                        osm_bounds,
                        false,
                        mask & KIND_WAY != 0,
                        mask & KIND_RELATION != 0,
                    ) {
                        if candidate == osm
                            || !matches!(candidate, Prim::Way(_) | Prim::Relation(_))
                        {
                            continue;
                        }
                        if !is_area_prim(env.ds, candidate) {
                            continue;
                        }
                        // The containing area's bounds must cover the primitive's
                        // bounds; reject before evaluating the left selector's tags.
                        if !spatial.bounds(candidate).is_some_and(|candidate_bounds| {
                            bounds_contain(candidate_bounds, osm_bounds)
                        }) {
                            continue;
                        }
                        let mut left_state = MatchState {
                            parent: Some(osm),
                            ..MatchState::default()
                        };
                        if !self.left.matches(env, candidate, &mut left_state) {
                            continue;
                        }
                        let area = env.rings.area(env.ds, candidate);
                        if primitive_inside_rings(env.ds, osm, &area) {
                            children.push(candidate);
                        }
                    }
                }
                state.parent = Some(osm);
                state.children = children;
                superset == !state.children.is_empty()
            }
            LinkKind::Crossing => {
                state.parent = Some(osm);
                if is_area_prim(env.ds, osm) {
                    let area = env.rings.area(env.ds, osm);
                    let mut children = Vec::new();
                    if let Some(area_bounds) = area.bounds {
                        let mask = selector_kind_mask(&self.left);
                        let spatial = env.rings.spatial(env.ds);
                        for candidate in spatial.query(
                            area_bounds,
                            false,
                            mask & KIND_WAY != 0,
                            mask & KIND_RELATION != 0,
                        ) {
                            if candidate == osm || !is_area_prim(env.ds, candidate) {
                                continue;
                            }
                            let mut left_state = MatchState {
                                parent: Some(osm),
                                ..MatchState::default()
                            };
                            if !self.left.matches(env, candidate, &mut left_state) {
                                continue;
                            }
                            let other = env.rings.area(env.ds, candidate);
                            if areas_cross(&area, &other) {
                                children.push(candidate);
                            }
                        }
                    }
                    state.children = children;
                }
                !state.children.is_empty()
            }
            LinkKind::Parent => {
                let count = child_count(env.ds, osm);
                for index in 0..count {
                    let Some(child) = child_at(env.ds, osm, index) else {
                        continue;
                    };
                    let mut left_state = MatchState::default();
                    if !self.left.matches(env, child, &mut left_state) {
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
        }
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
    /// MapCSS classes set by `set` instructions.
    pub sets: Vec<String>,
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
        self.evaluate_all_with(ds, osm, classes, &MatchCache::default())
    }

    /// [`Rule::evaluate_all`] with an area cache shared across primitives and rules.
    pub fn evaluate_all_with(
        &self,
        ds: &DataSet,
        osm: Prim,
        classes: &mut HashSet<String>,
        rings: &MatchCache,
    ) -> Vec<Match> {
        let mut matches = Vec::new();
        for selector in &self.selectors {
            let state = {
                let env = Env {
                    ds,
                    classes: &*classes,
                    rings,
                };
                let mut state = MatchState::default();
                if !selector.matches(&env, osm, &mut state) {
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
                rings,
            };
            let resolved =
                message_format_quotes(&resolve_placeholders(selector, template, &env, osm));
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
            if !state.children.is_empty() {
                // `Environment.children`: one error per found child, no highlight.
                for child in &state.children {
                    matches.push(Match {
                        message: message.clone(),
                        description: description.clone(),
                        severity: *severity,
                        fixable: self.declaration.fixable,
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
                primitives.push(parent);
                highlighted.push(osm);
            }
            matches.push(Match {
                message,
                description,
                severity: *severity,
                fixable: self.declaration.fixable,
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

/// Finds the next rule-opening `{`, skipping braces inside strings and regex literals
/// (some validator regexes contain `{n,m}` repetition).
fn find_open_brace(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        match bytes[index] {
            b'{' => return Some(index),
            b'[' => {
                // Skip a whole condition with the same regex/quote-aware scanner the
                // selector parser uses; validator regexes contain both `]` and `{`.
                let end = condition_end(&text[index..])?;
                index += end + 1;
                continue;
            }
            _ => {}
        }
        index += 1;
    }
    None
}

fn strip_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut chars = text.char_indices().peekable();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut in_regex = false;
    let mut escaped = false;
    while let Some((index, c)) = chars.next() {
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
        } else if c == '/' && chars.peek().is_some_and(|(_, next)| *next == '*') {
            chars.next();
            let mut previous = '\0';
            for (_, next) in chars.by_ref() {
                if previous == '*' && next == '/' {
                    break;
                }
                previous = next;
            }
        } else {
            match c {
                '"' | '\'' => quote = Some(c),
                '[' => depth += 1,
                ']' => depth = depth.saturating_sub(1),
                '/' if depth > 0 && regex_can_start(bytes, index) => in_regex = true,
                _ => {}
            }
            out.push(c);
        }
    }
    out
}

fn matching_brace(text: &str, open: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0;
    let mut index = open;
    while index < bytes.len() {
        match bytes[index] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}

/// Splits a selector list on top-level commas.
fn split_selectors(text: &str) -> Vec<&str> {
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
    previous > 0
        && matches!(
            bytes[previous - 1],
            b'[' | b'=' | b'~' | b'!' | b'^' | b'$' | b'*'
        )
}

fn parse_selector(text: &str) -> Option<Selector> {
    let text = text.trim();
    match split_chain(text) {
        Some(Chain::Single(text)) => parse_general(text).map(Selector::General),
        Some(Chain::Link { left, kind, right }) => {
            let left = parse_general(left)?;
            let (link, right_text) = parse_link_prefix(right)?;
            let right = parse_general(right_text)?;
            Some(Selector::Link(LinkSelector {
                left: Box::new(Selector::General(left)),
                link,
                right: Box::new(Selector::General(right)),
                kind,
            }))
        }
        None => None,
    }
}

enum Chain<'a> {
    Single(&'a str),
    Link {
        left: &'a str,
        kind: LinkKind,
        right: &'a str,
    },
}

/// Splits `a >[index] b` (or a sibling/subset/superset/crossing chain) at the top-level
/// operator.
fn split_chain(text: &str) -> Option<Chain<'_>> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut in_regex = false;
    let mut escaped = false;
    for (index, c) in text.char_indices() {
        let byte = bytes[index];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == q {
                quote = None;
            }
        } else if in_regex {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'/' {
                in_regex = false;
            }
        } else {
            let kind = match c {
                '"' | '\'' => {
                    quote = Some(byte);
                    None
                }
                '[' => {
                    depth += 1;
                    None
                }
                ']' => {
                    depth = depth.saturating_sub(1);
                    None
                }
                '/' if depth > 0 && regex_can_start(bytes, index) => {
                    in_regex = true;
                    None
                }
                '>' if depth == 0 => Some(LinkKind::Child),
                '<' if depth == 0 => Some(LinkKind::Parent),
                '+' if depth == 0 => Some(LinkKind::Sibling),
                '\u{2208}' | '\u{2286}' if depth == 0 => Some(LinkKind::SubsetOrEqual),
                '\u{2288}' if depth == 0 => Some(LinkKind::NotSubsetOrEqual),
                '\u{2287}' if depth == 0 => Some(LinkKind::SupersetOrEqual),
                '\u{2289}' if depth == 0 => Some(LinkKind::NotSupersetOrEqual),
                '\u{29c9}' if depth == 0 => Some(LinkKind::Crossing),
                '~' if depth == 0 => return None,
                _ => None,
            };
            if let Some(kind) = kind {
                return Some(Chain::Link {
                    left: text[..index].trim(),
                    kind,
                    right: &text[index + c.len_utf8()..],
                });
            }
        }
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
            let name_end = ident_end(&body[1..])?;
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
    if end == 0 { None } else { Some(end) }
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
    let mut conditions = Vec::new();
    while pos < text.len() {
        let rest = &text[pos..];
        if rest.starts_with(char::is_whitespace) {
            pos += rest.chars().next()?.len_utf8();
            continue;
        }
        if let Some(after) = rest.strip_prefix('|') {
            // Zoom range (`|z13`, `|z17-`) is irrelevant for validation.
            let end = after
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '.'))
                .map(|index| index + 1)
                .unwrap_or(rest.len());
            pos += end;
            continue;
        }
        if let Some(after) = rest.strip_prefix("::") {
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
                Cond::Pseudo { name, negated }
            } else {
                Cond::Class { name, negated }
            });
            pos += (rest.len() - body.len()) + 1 + name_end;
        } else {
            return None;
        }
    }
    Some(GeneralSelector { base, conditions })
}

fn matching_paren(text: &str) -> Option<usize> {
    let mut depth = 0;
    for (index, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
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
    if parser.at_end() {
        return Some(TagCond::Key {
            key,
            negated,
            match_type,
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
    Some(TagCond::Compare {
        key,
        op,
        value,
        consider_val_as_key,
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
        while self
            .peek()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'))
        {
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
            Some(crate::proj::java_double_to_string(number))
        } else {
            Some(text)
        }
    }
}

fn parse_declaration(block: &str) -> Option<Declaration> {
    let mut error = None;
    let mut group = None;
    let mut suggestions = Vec::new();
    let mut fixable = false;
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
        } else if statement.starts_with("fixAdd:")
            || statement.starts_with("fixRemove:")
            || statement.starts_with("fixChangeKey:")
            || statement.starts_with("fixDeleteObject:")
        {
            fixable = true;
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
        fixable,
        sets,
    })
}

fn split_args(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut depth = 0;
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
                    depth -= 1;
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

fn split_statements(block: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut depth = 0;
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
                    depth -= 1;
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
    } else {
        let rest = text.strip_prefix('"')?;
        rest.strip_suffix('"')?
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
    use crate::osm::{Bounds, Node, Relation, Way};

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
            max_lon: 1.5,
        });
        assert_eq!(matches(&node_rule, &ds, Prim::Node(1)).len(), 1);
        assert!(matches(&node_rule, &ds, Prim::Node(3)).is_empty());
        // A way is in the area when one of its nodes is.
        assert_eq!(matches(&way_rule, &ds, Prim::Way(10)).len(), 1);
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
        assert!(
            rules[0]
                .evaluate_all(&ds, Prim::Way(10), &mut classes)
                .is_empty()
        );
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
        let rule =
            parse_one(r#"way[lanes][mod(tag("lanes"), 2) = 1] { throwWarning: "odd lanes"; }"#);
        let mut ds = dataset();
        ds.ways[0].tags.put("lanes", "3");
        assert_eq!(matches(&rule, &ds, Prim::Way(10)).len(), 1);
        ds.ways[0].tags.put("lanes", "2");
        assert!(matches(&rule, &ds, Prim::Way(10)).is_empty());
    }

    #[test]
    fn eval_expression_counts_tags() {
        let rule = parse_one(r#"node[eval(number_of_tags()) = 1] { throwWarning: "one tag"; }"#);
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
            Some(
                "barrier=wire_fence is deprecated, use barrier=fence + fence_type=chain_link instead"
            )
        );
        assert!(found[0].fixable);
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
    fn sibling_selector_is_supported() {
        let rules = parse_stylesheet(
            r#"way[highway] + node { throwWarning: "sibling"; }
               way[highway] { throwWarning: "plain"; }"#,
        );
        assert_eq!(rules.len(), 2);
        assert!(matches!(
            rules[0].selectors[0],
            Selector::Link(LinkSelector {
                kind: LinkKind::Sibling,
                ..
            })
        ));
    }

    #[test]
    fn unsupported_selector_is_skipped() {
        // `~` between selectors is not part of the engine.
        let rules = parse_stylesheet(
            r#"way[highway] ~ node { throwWarning: "tilde"; }
               way[highway] { throwWarning: "plain"; }"#,
        );
        assert_eq!(rules.len(), 1);
    }

    #[test]
    fn parses_validator_stylesheets() {
        let deprecated = parse_stylesheet(include_str!(
            "../../resources/data/validator/deprecated.mapcss"
        ));
        assert!(
            deprecated.len() > 150,
            "parsed {} deprecated rules",
            deprecated.len()
        );
        for (name, source) in [
            (
                "unnecessary",
                include_str!("../../resources/data/validator/unnecessary.mapcss"),
            ),
            (
                "numeric",
                include_str!("../../resources/data/validator/numeric.mapcss"),
            ),
            (
                "combinations",
                include_str!("../../resources/data/validator/combinations.mapcss"),
            ),
            (
                "addresses",
                include_str!("../../resources/data/validator/addresses.mapcss"),
            ),
            (
                "geometry",
                include_str!("../../resources/data/validator/geometry.mapcss"),
            ),
            (
                "highway",
                include_str!("../../resources/data/validator/highway.mapcss"),
            ),
            (
                "multiple",
                include_str!("../../resources/data/validator/multiple.mapcss"),
            ),
            (
                "relation",
                include_str!("../../resources/data/validator/relation.mapcss"),
            ),
            (
                "religion",
                include_str!("../../resources/data/validator/religion.mapcss"),
            ),
            (
                "wikipedia",
                include_str!("../../resources/data/validator/wikipedia.mapcss"),
            ),
        ] {
            assert!(
                !parse_stylesheet(source).is_empty(),
                "{name} parsed no rules"
            );
        }
    }

    fn spatial_dataset() -> DataSet {
        let mut ds = DataSet::default();
        // Square building A: (0,0)-(0,2)-(2,2)-(2,0), closed.
        for (id, lon, lat) in [(1, 0.0, 0.0), (2, 0.0, 2.0), (3, 2.0, 2.0), (4, 2.0, 0.0)] {
            ds.nodes.push(Node {
                id,
                lon,
                lat,
                tags: Tags::new(),
            });
        }
        // Square building B overlaps A: (1,1)-(1,3)-(3,3)-(3,1), closed.
        for (id, lon, lat) in [(5, 1.0, 1.0), (6, 1.0, 3.0), (7, 3.0, 3.0), (8, 3.0, 1.0)] {
            ds.nodes.push(Node {
                id,
                lon,
                lat,
                tags: Tags::new(),
            });
        }
        let mut building = Tags::new();
        building.put("building", "yes");
        ds.ways.push(Way {
            id: 10,
            nodes: vec![1, 2, 3, 4, 1],
            tags: building.clone(),
        });
        ds.ways.push(Way {
            id: 11,
            nodes: vec![5, 6, 7, 8, 5],
            tags: building,
        });
        let mut bench = Tags::new();
        bench.put("amenity", "bench");
        ds.nodes.push(Node {
            id: 20,
            lon: 1.0,
            lat: 1.0,
            tags: bench.clone(),
        });
        ds.nodes.push(Node {
            id: 21,
            lon: 5.0,
            lat: 5.0,
            tags: bench,
        });
        ds
    }

    #[test]
    fn sibling_selector_finds_the_previous_node() {
        let mut ds = dataset();
        let mut tagged = Tags::new();
        tagged.put("foo", "bar");
        ds.nodes[1].tags = tagged;
        let rule =
            parse_one(r#"node[foo=bar] + node[barrier=bollard] { throwWarning: "previous"; }"#);
        // Node 3 (barrier=bollard) follows node 2 (foo=bar) in way 10.
        let found = matches(&rule, &ds, Prim::Node(3));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].primitives, vec![Prim::Node(3), Prim::Node(2)]);
    }

    #[test]
    fn subset_selector_finds_contained_primitives() {
        let ds = spatial_dataset();
        let rule = parse_one(r#"node[amenity=bench] ∈ area[building] { throwWarning: "inside"; }"#);
        let found = matches(&rule, &ds, Prim::Way(10));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].primitives, vec![Prim::Way(10), Prim::Node(20)]);
        // Node 21 is outside both buildings.
        assert!(matches(&rule, &ds, Prim::Node(21)).is_empty());
    }

    #[test]
    fn superset_selector_finds_containing_areas() {
        let ds = spatial_dataset();
        let rule =
            parse_one(r#"area[building] ⊇ node[amenity=bench] { throwWarning: "contains"; }"#);
        let found = matches(&rule, &ds, Prim::Node(20));
        let mut parents: Vec<Prim> = found.iter().map(|m| m.primitives[1]).collect();
        parents.sort_by_key(|p| match p {
            Prim::Way(id) => *id,
            _ => 0,
        });
        assert_eq!(parents, vec![Prim::Way(10), Prim::Way(11)]);
    }

    #[test]
    fn crossing_selector_finds_overlapping_areas() {
        let ds = spatial_dataset();
        let rule = parse_one(r#"area[building] ⧉ area[building] { throwWarning: "overlap"; }"#);
        let found = matches(&rule, &ds, Prim::Way(10));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].primitives, vec![Prim::Way(10), Prim::Way(11)]);
    }

    #[test]
    fn spatial_query_matches_a_brute_force_scan() {
        let ds = spatial_dataset();
        let index = SpatialIndex::build(&ds);
        let brute_force = |query: RingBounds| {
            let mut found = Vec::new();
            for node in &ds.nodes {
                let prim = Prim::Node(node.id);
                if primitive_bounds(&ds, prim).is_some_and(|b| bounds_overlap(b, query)) {
                    found.push(prim);
                }
            }
            for way in &ds.ways {
                let prim = Prim::Way(way.id);
                if primitive_bounds(&ds, prim).is_some_and(|b| bounds_overlap(b, query)) {
                    found.push(prim);
                }
            }
            for relation in &ds.relations {
                let prim = Prim::Relation(relation.id);
                if primitive_bounds(&ds, prim).is_some_and(|b| bounds_overlap(b, query)) {
                    found.push(prim);
                }
            }
            found
        };
        // A small query uses the grid, a huge one the linear fallback.
        for query in [(-0.5, -0.5, 2.5, 2.5), (-1000.0, -1000.0, 1000.0, 1000.0)] {
            let found = index.query(query, true, true, true);
            assert_eq!(found, brute_force(query), "{query:?}");
        }
        // Kind filters and dataset order.
        let found = index.query((-0.5, -0.5, 2.5, 2.5), false, true, false);
        let expected: Vec<Prim> = brute_force((-0.5, -0.5, 2.5, 2.5))
            .into_iter()
            .filter(|prim| matches!(prim, Prim::Way(_)))
            .collect();
        assert_eq!(found, expected);
        assert!(!found.is_empty());
    }

    #[test]
    fn parses_every_validator_stylesheet_rule() {
        // Rule counts per stylesheet; a drop means a selector or declaration stopped parsing.
        let expected = [
            (
                "addresses",
                include_str!("../../resources/data/validator/addresses.mapcss"),
                8,
            ),
            (
                "combinations",
                include_str!("../../resources/data/validator/combinations.mapcss"),
                129,
            ),
            (
                "deprecated",
                include_str!("../../resources/data/validator/deprecated.mapcss"),
                346,
            ),
            (
                "geometry",
                include_str!("../../resources/data/validator/geometry.mapcss"),
                56,
            ),
            (
                "highway",
                include_str!("../../resources/data/validator/highway.mapcss"),
                27,
            ),
            (
                "multiple",
                include_str!("../../resources/data/validator/multiple.mapcss"),
                2,
            ),
            (
                "numeric",
                include_str!("../../resources/data/validator/numeric.mapcss"),
                42,
            ),
            (
                "relation",
                include_str!("../../resources/data/validator/relation.mapcss"),
                6,
            ),
            (
                "religion",
                include_str!("../../resources/data/validator/religion.mapcss"),
                5,
            ),
            (
                "territories",
                include_str!("../../resources/data/validator/territories.mapcss"),
                5,
            ),
            (
                "unnecessary",
                include_str!("../../resources/data/validator/unnecessary.mapcss"),
                12,
            ),
            (
                "wikipedia",
                include_str!("../../resources/data/validator/wikipedia.mapcss"),
                17,
            ),
        ];
        for (name, source, count) in expected {
            assert_eq!(parse_stylesheet(source).len(), count, "{name}");
        }
    }
}
